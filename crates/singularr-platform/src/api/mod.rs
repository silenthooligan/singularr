//! The platform's routes under `/api/v1`: the health of the program, who is calling, the journal
//! (its history and its live stream) and the API keys.
//!
//! - [`public`] holds `/health`: it needs no sign-in. [`router`] holds the rest. It applies no
//!   guard itself: the app layers [`require_read`] over it. Every handler of it takes the caller
//!   ([`Caller`]): a router merged without the check answers 401 to everyone. The app merges both
//!   into its router and [`openapi`] into its document.
//! - Their state is [`PlatformState`]: the pool, the journal, the owners and the [`Report`] the
//!   health route shows. The app's state gives it (`FromRef`).
//! - [`require_read`] identifies the caller once for every protected route and leaves it in the
//!   request. [`require_admin`] is the keys' check: the owner, or a key that holds `admin`.

use crate::auth::{self, Caller};
use crate::error::AppError;
use crate::http::{ApiJson, ApiPath, ApiQuery, ProblemDoc};
use crate::identity::Allowlist;
use crate::journal::Journal;
use crate::model::{
    ApiKeyInfo, CreatedApiKey, Event, EventQuery, Health, Listing, NewApiKey, Page, Paging, Scope,
    Whoami,
};
use crate::store;
use async_trait::async_trait;
use axum::extract::{FromRef, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use futures::Stream;
use serde::Deserialize;
use sqlx::PgPool;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use utoipa::OpenApi;

type ApiResult<T> = Result<Json<T>, AppError>;

/// What the domain tells the platform's routes.
#[async_trait]
pub trait Report: Send + Sync + 'static {
    /// What `GET /api/v1/health` answers: the database, every integration's last call, the sync
    /// and the policy in force. The answer is public: anyone who reaches the route reads it. The
    /// route clears each integration's `last_error` before it answers.
    async fn health(&self) -> Health;
}

/// What the platform's routes reach: the pool, the journal, the owners and the domain's
/// [`Report`].
#[derive(Clone)]
pub struct PlatformState {
    pub pool: PgPool,
    pub journal: Journal,
    /// The addresses that are the owner (`SINGULARR_OWNER_EMAILS`).
    pub owners: Allowlist,
    pub report: Arc<dyn Report>,
}

/// Every route below this layer needs a caller with the `read` scope: the owner's browser
/// session through the edge, or an API key. The caller is left in the request for handlers
/// that need more than `read`.
pub async fn require_read(
    State(state): State<PlatformState>,
    mut req: Request,
    next: Next,
) -> Response {
    let caller = match auth::identify(req.headers(), &state.pool, &state.owners).await {
        Ok(caller) => caller,
        Err(e) => return e.into_response(),
    };
    if let Err(e) = caller.require(Scope::Read) {
        return e.into_response();
    }
    req.extensions_mut().insert(caller);
    next.run(req).await
}

/// Key management is for the owner, or a key that holds `admin`.
pub fn require_admin(caller: &Caller) -> Result<(), AppError> {
    match caller {
        Caller::Owner { .. } => Ok(()),
        key => key.require(Scope::Admin),
    }
}

/// One page of the journal, as `GET /api/v1/events` answers it.
pub async fn events_page(pool: &PgPool, q: &EventQuery) -> Result<Page<Event>, AppError> {
    let paging = Paging::new(q.page, q.per_page);
    let (items, total) = store::list_events(pool, q, paging).await?;
    Ok(Page::new(items, paging, total))
}

// Handlers ---------------------------------------------------------------------------------------

/// Liveness and engine reachability. No sign-in needed.
#[utoipa::path(get, path = "/api/v1/health", tag = "system", security(()),
    responses((status = 200, description = "The program is up. `status` says whether everything it depends on is.", body = Health)))]
async fn health(State(state): State<PlatformState>) -> Json<Health> {
    let mut health = state.report.health().await;
    // Why a call failed may name a host, a status or a path: never on the public route.
    for e in &mut health.engines {
        e.last_error = None;
    }
    Json(health)
}

/// Who the caller is and which scopes they hold.
#[utoipa::path(get, path = "/api/v1/whoami", tag = "system",
    responses((status = 200, body = Whoami), (status = 401, body = ProblemDoc)))]
async fn whoami(caller: Caller) -> Json<Whoami> {
    Json(caller.whoami())
}

/// The journal: every change, newest first, filterable.
#[utoipa::path(get, path = "/api/v1/events", tag = "journal", params(EventQuery),
    responses((status = 200, body = Page<Event>), (status = 401, body = ProblemDoc)))]
async fn events(
    _caller: Caller,
    State(state): State<PlatformState>,
    ApiQuery(q): ApiQuery<EventQuery>,
) -> ApiResult<Page<Event>> {
    Ok(Json(events_page(&state.pool, &q).await?))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct StreamQuery {
    /// Replay events after this id before going live. The `Last-Event-ID` header does the
    /// same and wins when both are sent.
    after: Option<i64>,
}

fn frame(e: &Event) -> SseEvent {
    SseEvent::default()
        .id(e.id.to_string())
        .event(e.kind.clone())
        .data(serde_json::to_string(e).unwrap_or_else(|_| "{}".to_string()))
}

/// The journal as it happens (Server-Sent Events). Each event carries its journal id as
/// the SSE id, its kind as the SSE event name and the journal entry as JSON data. A client
/// that reconnects with `Last-Event-ID` gets everything it missed first.
#[utoipa::path(get, path = "/api/v1/events/stream", tag = "journal", params(StreamQuery,
        ("Last-Event-ID" = Option<i64>, Header, description = "The id of the last event the client saw")),
    responses((status = 200, description = "An event stream", content_type = "text/event-stream", body = String), (status = 401, body = ProblemDoc)))]
async fn events_stream(
    _caller: Caller,
    State(state): State<PlatformState>,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<StreamQuery>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let resume = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i64>().ok())
        .or(q.after);
    // Subscribe before reading the table, so nothing committed in between is lost; events
    // that arrive both ways are dropped by id.
    let mut live = state.journal.subscribe();
    let pool = state.pool.clone();
    let stream = async_stream::stream! {
        let latest = store::latest_event_id(&pool).await.unwrap_or(0);
        let mut sent = resume.unwrap_or(latest);
        yield Ok(SseEvent::default()
            .event("connected")
            .data(serde_json::json!({ "latest": latest, "resume_from": resume }).to_string()));
        let mut catch_up = resume.is_some();
        loop {
            if catch_up {
                // Read what is in the table after the last event sent, page by page.
                loop {
                    match store::events_after(&pool, sent, 500).await {
                        Ok(batch) if batch.is_empty() => break,
                        Ok(batch) => {
                            for e in &batch {
                                sent = e.id;
                                yield Ok(frame(e));
                            }
                        }
                        Err(_) => {
                            yield Ok(SseEvent::default().event("error").data("{\"detail\":\"Couldn't load the journal\"}"));
                            break;
                        }
                    }
                }
                catch_up = false;
            }
            match live.recv().await {
                Ok(e) if e.id > sent => {
                    sent = e.id;
                    yield Ok(frame(&e));
                }
                Ok(_) => {}
                Err(RecvError::Lagged(missed)) => {
                    // The reader fell behind the live channel: say so, then read the gap.
                    yield Ok(SseEvent::default()
                        .event("lagged")
                        .data(serde_json::json!({ "missed": missed, "resync_from": sent }).to_string()));
                    catch_up = true;
                }
                Err(RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    )
}

/// API keys, newest first. Secrets are never listed.
#[utoipa::path(get, path = "/api/v1/keys", tag = "keys",
    responses((status = 200, body = Listing<ApiKeyInfo>), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn keys_list(
    caller: Caller,
    State(state): State<PlatformState>,
) -> ApiResult<Listing<ApiKeyInfo>> {
    require_admin(&caller)?;
    Ok(Json(Listing::new(auth::list_keys(&state.pool).await?)))
}

/// Create an API key. The secret is in this answer and nowhere else.
#[utoipa::path(post, path = "/api/v1/keys", tag = "keys", request_body = NewApiKey,
    responses((status = 201, body = CreatedApiKey), (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn keys_create(
    caller: Caller,
    State(state): State<PlatformState>,
    ApiJson(new): ApiJson<NewApiKey>,
) -> Result<(StatusCode, Json<CreatedApiKey>), AppError> {
    require_admin(&caller)?;
    let created = auth::create_key(&state.pool, &state.journal, &caller, &new).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Revoke an API key. It stops working at once.
#[utoipa::path(delete, path = "/api/v1/keys/{id}", tag = "keys", params(("id" = i64, Path, description = "The key's id")),
    responses((status = 200, body = ApiKeyInfo), (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn keys_revoke(
    caller: Caller,
    State(state): State<PlatformState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<ApiKeyInfo> {
    require_admin(&caller)?;
    Ok(Json(
        auth::revoke_key(&state.pool, &state.journal, &caller, id).await?,
    ))
}

/// The routes that need no sign-in, relative to `/api/v1`: `/health`.
pub fn public<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PlatformState: FromRef<S>,
{
    Router::new().route("/health", get(health))
}

/// The routes that need a caller, relative to `/api/v1`: the caller, the journal, the keys. It
/// applies no guard: the app layers [`require_read`] over it. Each handler takes the caller and
/// answers 401 without one.
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PlatformState: FromRef<S>,
{
    Router::new()
        .route("/whoami", get(whoami))
        .route("/events", get(events))
        .route("/events/stream", get(events_stream))
        .route("/keys", get(keys_list).post(keys_create))
        .route("/keys/{id}", delete(keys_revoke))
}

#[derive(OpenApi)]
#[openapi(paths(
    health,
    whoami,
    events,
    events_stream,
    keys_list,
    keys_create,
    keys_revoke
))]
struct PlatformDoc;

/// The platform's routes' part of the OpenAPI document. Their tags are the app's document's.
pub fn openapi() -> utoipa::openapi::OpenApi {
    PlatformDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EngineStatus;
    use axum::body::Body;
    use std::collections::BTreeSet;
    use tower::ServiceExt;

    /// A report with one integration whose last call failed, in words that name a host.
    struct Failing;

    #[async_trait]
    impl Report for Failing {
        async fn health(&self) -> Health {
            Health {
                status: "degraded".into(),
                version: "test".into(),
                database: false,
                sync_enabled: true,
                policy_hash: "h".into(),
                policy_source: "builtin".into(),
                engines: vec![EngineStatus {
                    engine: "radarr".into(),
                    kind: "radarr".into(),
                    library: None,
                    configured: true,
                    ok: false,
                    version: None,
                    last_sync_at: None,
                    last_ok_at: None,
                    last_error: Some("10.0.0.5 answered 500 for /api/v3/system/status".into()),
                    latency_ms: None,
                    latency_ms_history: Vec::new(),
                    counts: serde_json::json!({}),
                    failures: 3,
                }],
            }
        }
    }

    /// The platform's state over a database that is never reached: a request without a caller is
    /// refused before the pool is touched.
    fn state() -> PlatformState {
        PlatformState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .acquire_timeout(Duration::from_millis(200))
                .connect_lazy("postgres://x@127.0.0.1:1/x")
                .unwrap(),
            journal: Journal::new(),
            owners: Allowlist::parse("owner@example.com"),
            report: Arc::new(Failing),
        }
    }

    /// A path of the document with each parameter filled: `/api/v1/keys/{id}` is `/api/v1/keys/1`.
    fn filled(path: &str) -> String {
        let mut out = String::new();
        let mut inside = false;
        for c in path.chars() {
            match c {
                '{' => {
                    inside = true;
                    out.push('1');
                }
                '}' => inside = false,
                c if !inside => out.push(c),
                _ => {}
            }
        }
        out
    }

    async fn ask(app: &Router, method: &str, path: &str) -> (StatusCode, serde_json::Value) {
        let req = axum::http::Request::builder()
            .method(method.to_ascii_uppercase().as_str())
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    /// Every operation of the platform's document answers 401 without a caller, unless the
    /// document marks it without security. Only `GET /api/v1/health` is. It holds with the read
    /// check and without it: each protected handler takes the caller.
    #[tokio::test]
    async fn every_operation_but_the_health_refuses_a_request_without_a_caller() {
        let state = state();
        let guarded = Router::new()
            .nest(
                "/api/v1",
                public().merge(router().layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    require_read,
                ))),
            )
            .with_state(state.clone());
        let bare = Router::new()
            .nest("/api/v1", public().merge(router()))
            .with_state(state);
        let doc = serde_json::to_value(openapi()).unwrap();
        let mut open = BTreeSet::new();
        let mut asked = 0;
        for (path, item) in doc["paths"].as_object().unwrap() {
            for method in ["get", "post", "put", "patch", "delete"] {
                let Some(op) = item.get(method) else {
                    continue;
                };
                let unsecured = op["security"].as_array().is_some_and(|s| {
                    s.iter()
                        .any(|r| r.as_object().is_some_and(|o| o.is_empty()))
                });
                if unsecured {
                    open.insert(format!("{} {path}", method.to_ascii_uppercase()));
                    continue;
                }
                for (app, with) in [(&guarded, "the read check"), (&bare, "no read check")] {
                    let (status, problem) = ask(app, method, &filled(path)).await;
                    assert_eq!(
                        status,
                        StatusCode::UNAUTHORIZED,
                        "{method} {path} with {with}"
                    );
                    assert_eq!(problem["code"], "singularr.unauthorized", "{method} {path}");
                }
                asked += 1;
            }
        }
        assert_eq!(open, BTreeSet::from(["GET /api/v1/health".to_string()]));
        assert!(asked >= 6, "{asked} operations asked");
    }

    /// The public health answers without a caller and never says why a call failed.
    #[tokio::test]
    async fn the_public_health_names_no_failure_s_reason() {
        let app = Router::new().nest("/api/v1", public()).with_state(state());
        let (status, health) = ask(&app, "get", "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (
                &health["engines"][0]["engine"],
                &health["engines"][0]["failures"]
            ),
            (&serde_json::json!("radarr"), &serde_json::json!(3))
        );
        assert!(health["engines"][0]["last_error"].is_null(), "{health}");
    }

    #[test]
    fn key_management_needs_the_owner_or_admin() {
        let owner = Caller::Owner {
            email: "o@example.com".into(),
        };
        let admin = Caller::Key {
            id: 1,
            name: "a".into(),
            scopes: vec![Scope::Admin],
        };
        let reader = Caller::Key {
            id: 2,
            name: "r".into(),
            scopes: vec![Scope::Read, Scope::Settings],
        };
        assert!(require_admin(&owner).is_ok());
        assert!(require_admin(&admin).is_ok());
        assert!(matches!(
            require_admin(&reader),
            Err(AppError::Forbidden(_))
        ));
    }
}
