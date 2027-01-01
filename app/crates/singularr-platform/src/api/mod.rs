//! The platform's routes under `/api/v1`.
//!
//! [`public`] serves health. [`signin`] owns sign-in, including the pre-session routes.
//! [`router`] serves identity, events and keys. The host also mounts [`administration`]
//! for settings and jobs, [`acts`] for pending work and settlement, and [`integrations`]
//! for integration and system operations. The host merges their OpenAPI documents.
//!
//! The host applies [`require_read`] to the protected routers. Each protected handler
//! requires a [`Caller`] and returns 401 without one, even when mounted on its own.
//! The caller can be a key, an owner identified at the edge or a password session.
//! A session write requires its CSRF token. Only an owner can manage keys.
//!
//! The host supplies [`PlatformState`] through `FromRef`. It holds the pool, journal,
//! owners and the [`Report`] used by the health route.

pub mod acts;
pub mod administration;
pub mod integrations;
pub mod signin;

use crate::auth::{self, Caller};
use crate::error::AppError;
use crate::http::{ApiJson, ApiPath, ApiQuery, ProblemDoc};
use crate::identity::Allowlist;
use crate::journal::Journal;
use crate::model::{
    ApiKeyInfo, CreatedApiKey, Event, EventQuery, Grantable, GrantableArea, Health, Listing,
    NewApiKey, Page, Paging, Whoami,
};
use crate::store;
use async_trait::async_trait;
use axum::extract::{FromRef, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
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
    /// and the policy in force. The route is public: it clears each integration's `last_error`
    /// before it answers, and a caller that is not signed in reads the states and numbers alone
    /// ([`Health::states_and_numbers`]).
    async fn health(&self) -> Health;

    /// What a key can be granted, area by area, with what each grant can be narrowed to:
    /// Singularr's own changes and the actions of the configured integrations. A new key is held
    /// to it. None by default: a grant is then of whole areas only.
    fn grantable(&self) -> Vec<GrantableArea> {
        Vec::new()
    }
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
    /// The owner's built-in sign-in: its sessions are callers too.
    pub sign_in: crate::signin::SignIn,
}

/// The caller of a request: a key, the owner the edge names, or the owner's password session.
/// A key wins over a session, and so does the edge's identity: a session is asked for only when
/// the request presents neither (and sends no such header twice).
pub async fn identify_request(
    state: &PlatformState,
    headers: &HeaderMap,
) -> Result<(Caller, Option<crate::signin::OwnerSession>), AppError> {
    if auth::presents_nothing(headers)
        && let Some(session) = state.sign_in.session(headers).await?
    {
        return Ok((session.caller(), Some(session)));
    }
    auth::identify(headers, &state.pool, &state.owners)
        .await
        .map(|caller| (caller, None))
}

/// Every route below this layer needs a caller: the owner's browser session through the edge,
/// the owner's password session, or an API key that reads. The caller is left in the request
/// for the routes that need more than a read. A write of a password session carries the
/// session's CSRF token, else 403 `singularr.csrf` before anything is done.
pub async fn require_read(
    State(state): State<PlatformState>,
    mut req: Request,
    next: Next,
) -> Response {
    let (caller, session) = match identify_request(&state, req.headers()).await {
        Ok(found) => found,
        Err(e) => return e.into_response(),
    };
    if let Some(session) = session {
        let writes = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
        if writes && !session.csrf_ok(req.headers()) {
            let mut problem =
                crate::http::Problem::new(StatusCode::FORBIDDEN, "singularr.csrf", "Not permitted");
            problem.detail = Some("Reload the page and try again.".into());
            return problem.into_response();
        }
        req.extensions_mut().insert(session);
    }
    req.extensions_mut().insert(caller.clone());
    auth::RESPONSE_CALLER.scope(caller, next.run(req)).await
}

/// One page of the journal, as `GET /api/v1/events` answers it.
pub async fn events_page(pool: &PgPool, q: &EventQuery) -> Result<Page<Event>, AppError> {
    let paging = Paging::new(q.page, q.per_page);
    let (items, total) = store::list_events(pool, q, paging).await?;
    Ok(Page::new(items, paging, total))
}

/// The kinds of subject whose events a caller does not read: for a key without full control,
/// [`store::OWNER_ONLY_SUBJECTS`], the one list the list of events and the journal read too. The
/// keys and the sign-in are the owner's, their events too.
pub fn hidden_for(caller: &Caller) -> &'static [&'static str] {
    if caller.full() {
        &[]
    } else {
        store::OWNER_ONLY_SUBJECTS
    }
}

// Handlers ---------------------------------------------------------------------------------------

/// Liveness and engine reachability. No sign-in needed: without one the answer holds states and
/// numbers only (no version, policy, library or name).
#[utoipa::path(get, path = "/api/v1/health", tag = "system", security(()),
    responses((status = 200, description = "The program is up. `status` says whether everything it depends on is.", body = Health)))]
async fn health(State(state): State<PlatformState>, headers: HeaderMap) -> Json<Health> {
    let mut health = state.report.health().await;
    // Why a call failed may name a host, a status or a path: never on the public route.
    for e in &mut health.engines {
        e.last_error = None;
    }
    let signed_in = identify_request(&state, &headers).await.is_ok();
    Json(if signed_in {
        health
    } else {
        health.states_and_numbers()
    })
}

/// Who the caller is and what they may do beyond reading: a key's grants; the owner holds `all`.
#[utoipa::path(get, path = "/api/v1/whoami", tag = "system",
    responses((status = 200, body = Whoami), (status = 401, body = ProblemDoc)))]
async fn whoami(caller: Caller) -> Json<Whoami> {
    Json(caller.whoami())
}

/// The journal: every change, newest first, filterable. Only the owner can read API key
/// and owner sign-in events.
#[utoipa::path(get, path = "/api/v1/events", tag = "journal", params(EventQuery),
    responses((status = 200, body = Page<Event>), (status = 401, body = ProblemDoc)))]
async fn events(
    caller: Caller,
    State(state): State<PlatformState>,
    ApiQuery(q): ApiQuery<EventQuery>,
) -> ApiResult<Page<Event>> {
    let paging = Paging::new(q.page, q.per_page);
    let (items, total) = store::list_events_hiding(&state.pool, &q, paging, Some(&caller)).await?;
    Ok(Json(Page::new(
        items
            .into_iter()
            .map(|e| project_event(&caller, e))
            .collect(),
        paging,
        total,
    )))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct StreamQuery {
    /// Replay events after this id before going live. The `Last-Event-ID` header does the
    /// same and wins when both are sent.
    after: Option<i64>,
}

async fn stream_key_active(pool: &PgPool, key_id: Option<i64>) -> bool {
    match key_id {
        None => true,
        Some(id) => store::api_key(pool, id)
            .await
            .ok()
            .flatten()
            .is_some_and(|row| row.revoked_at.is_none() && row.reads() && row.grants().is_some()),
    }
}

pub fn project_event(caller: &Caller, mut e: Event) -> Event {
    e.actor = auth::visible_actor(caller, &e.actor).to_string();
    e
}

fn frame(e: &Event) -> SseEvent {
    SseEvent::default()
        .id(e.id.to_string())
        .event(e.kind.clone())
        .data(serde_json::to_string(e).unwrap_or_else(|_| "{}".to_string()))
}

/// The journal as it happens (Server-Sent Events). Each event carries its journal id as
/// the SSE id, its kind as the SSE event name and the journal entry as JSON data. A client
/// that reconnects with `Last-Event-ID` gets everything it missed first. Only the owner, or a key
/// with `full`, can read API key and owner sign-in events.
#[utoipa::path(get, path = "/api/v1/events/stream", tag = "journal", params(StreamQuery,
        ("Last-Event-ID" = Option<i64>, Header, description = "The id of the last event the client saw")),
    responses((status = 200, description = "An event stream", content_type = "text/event-stream", body = String), (status = 401, body = ProblemDoc)))]
async fn events_stream(
    caller: Caller,
    State(state): State<PlatformState>,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<StreamQuery>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let hidden = hidden_for(&caller);
    let key_id = match &caller {
        Caller::Key { id, .. } if !caller.full() => Some(*id),
        _ => None,
    };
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
                    if !stream_key_active(&pool, key_id).await { return; }
                    match store::events_after(&pool, sent, 500).await {
                        Ok(batch) if batch.is_empty() => break,
                        Ok(batch) => {
                            for e in batch {
                                sent = e.id;
                                if !hidden.contains(&e.subject_type.as_str()) {
                                    if !stream_key_active(&pool, key_id).await { return; }
                                    yield Ok(frame(&project_event(&caller, e)));
                                }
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
                    if !stream_key_active(&pool, key_id).await { return; }
                    sent = e.id;
                    if !hidden.contains(&e.subject_type.as_str()) {
                        yield Ok(frame(&project_event(&caller, (*e).clone())));
                    }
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

/// API keys with their grants and last use, newest first. Secrets are never listed.
#[utoipa::path(get, path = "/api/v1/keys", tag = "keys",
    responses((status = 200, body = Listing<ApiKeyInfo>), (status = 403, description = "A key: the keys are the owner's alone", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn keys_list(
    caller: Caller,
    State(state): State<PlatformState>,
) -> ApiResult<Listing<ApiKeyInfo>> {
    caller.owner_only("API keys")?;
    Ok(Json(Listing::new(auth::list_keys(&state.pool).await?)))
}

/// Create an API key with its grants: areas (`acquire`, `processing`, `library`, `files`, `requests`, `settings`,
/// `stats`), each whole or narrowed to listed actions of its integrations and of Singularr itself
/// (`GET /api/v1/keys/grants`); `all` for every area; or `full` for what the owner can do, except
/// keys, the sign-in and stored passwords. The key reads whatever its grants. The secret is in
/// this answer and nowhere else.
#[utoipa::path(post, path = "/api/v1/keys", tag = "keys", request_body = NewApiKey,
    responses((status = 201, body = CreatedApiKey), (status = 400, description = "A name or a grant is wrong: an area, an integration or an action it does not offer", body = ProblemDoc), (status = 403, description = "A key: the keys are the owner's alone", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn keys_create(
    caller: Caller,
    State(state): State<PlatformState>,
    ApiJson(new): ApiJson<NewApiKey>,
) -> Result<(StatusCode, Json<CreatedApiKey>), AppError> {
    caller.signed_in("API keys")?;
    let grantable = state.report.grantable();
    let created = auth::create_key(&state.pool, &state.journal, &caller, &new, &grantable).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// What a key can be granted: every area, with what a grant of it can be narrowed to (Singularr's
/// own changes and the actions of each configured integration in the area).
#[utoipa::path(get, path = "/api/v1/keys/grants", tag = "keys",
    responses((status = 200, body = Grantable), (status = 403, description = "A key: the keys are the owner's alone", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn keys_grants(caller: Caller, State(state): State<PlatformState>) -> ApiResult<Grantable> {
    caller.owner_only("API keys")?;
    Ok(Json(Grantable {
        areas: state.report.grantable(),
    }))
}

/// Revoke an API key. It stops working at once.
#[utoipa::path(delete, path = "/api/v1/keys/{id}", tag = "keys", params(("id" = i64, Path, description = "The key's id")),
    responses((status = 200, body = ApiKeyInfo), (status = 404, body = ProblemDoc), (status = 403, description = "A key: the keys are the owner's alone", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn keys_revoke(
    caller: Caller,
    State(state): State<PlatformState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<ApiKeyInfo> {
    caller.signed_in("API keys")?;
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
    Router::new()
        .route("/health", get(health))
        .merge(signin::public())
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
        .route("/keys/grants", get(keys_grants))
        .route("/keys/{id}", delete(keys_revoke))
        .merge(signin::router())
}

#[derive(OpenApi)]
#[openapi(paths(
    health,
    whoami,
    events,
    events_stream,
    keys_list,
    keys_create,
    keys_grants,
    keys_revoke
))]
struct PlatformDoc;

/// The platform's routes' part of the OpenAPI document. Their tags are the app's document's.
pub fn openapi() -> utoipa::openapi::OpenApi {
    PlatformDoc::openapi().merge_from(<signin::SignInDoc as OpenApi>::openapi())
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
                version: Some("test".into()),
                database: false,
                sync_enabled: true,
                policy_hash: Some("h".into()),
                policy_source: Some("builtin".into()),
                engines: vec![
                    EngineStatus {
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
                    },
                    EngineStatus {
                        engine: "plex".into(),
                        kind: "plex".into(),
                        library: Some("Films".into()),
                        configured: true,
                        ok: true,
                        version: Some("1.41.3.9314".into()),
                        last_sync_at: None,
                        last_ok_at: None,
                        last_error: None,
                        latency_ms: Some(12),
                        latency_ms_history: vec![10, 12],
                        counts: serde_json::json!({
                            "titles": 10,
                            "server": "Living Room",
                            "platform": "Linux",
                            "plex_pass": true
                        }),
                        failures: 0,
                    },
                ],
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
            sign_in: crate::signin::SignIn::disabled(),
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
        ask_with(app, method, path, &[]).await
    }

    async fn ask_with(
        app: &Router,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, serde_json::Value) {
        let mut req = axum::http::Request::builder()
            .method(method.to_ascii_uppercase().as_str())
            .uri(path);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let req = req.body(Body::empty()).unwrap();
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
    /// document marks it without security: `GET /api/v1/health` and the owner's sign-in steps
    /// before a session ([`signin::public`]). It holds with the read check and without it: each
    /// protected handler takes the caller.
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
        let before_a_caller = [
            "GET /api/v1/health",
            "GET /api/v1/signin",
            "POST /api/v1/signin",
            "POST /api/v1/signin/reset",
            "POST /api/v1/signin/setup",
        ];
        assert_eq!(open, BTreeSet::from(before_a_caller.map(String::from)));
        assert!(asked >= 6, "{asked} operations asked");
    }

    /// The public health answers without a caller in states and numbers: never why a call
    /// failed, and no version, policy, library or name an integration counted (the media
    /// server's name, its platform). A signed-in caller reads the rest but the reason.
    #[tokio::test]
    async fn the_public_health_answers_states_and_numbers() {
        use serde_json::json;
        let app = Router::new().nest("/api/v1", public()).with_state(state());
        let (status, health) = ask(&app, "get", "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (
                &health["status"],
                &health["database"],
                &health["sync_enabled"]
            ),
            (&json!("degraded"), &json!(false), &json!(true))
        );
        let (radarr, plex) = (&health["engines"][0], &health["engines"][1]);
        assert_eq!(
            (&radarr["engine"], &radarr["ok"], &radarr["failures"]),
            (&json!("radarr"), &json!(false), &json!(3))
        );
        assert_eq!(
            (
                &plex["engine"],
                &plex["ok"],
                &plex["latency_ms"],
                &plex["counts"]
            ),
            (
                &json!("plex"),
                &json!(true),
                &json!(12),
                &json!({"titles": 10})
            )
        );
        for field in ["version", "policy_hash", "policy_source"] {
            assert!(health.get(field).is_none(), "{field}: {health}");
        }
        for engine in [radarr, plex] {
            for field in ["version", "library", "last_error"] {
                assert!(engine[field].is_null(), "{field}: {health}");
            }
        }
        let text = health.to_string();
        for word in ["Living Room", "Linux", "Films", "1.41.3", "10.0.0.5"] {
            assert!(
                !text.contains(word),
                "the public health says {word}: {text}"
            );
        }

        let owner = [("x-auth-request-email", "owner@example.com")];
        let (status, full) = ask_with(&app, "get", "/api/v1/health", &owner).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (&full["version"], &full["policy_source"]),
            (&json!("test"), &json!("builtin"))
        );
        let plex = &full["engines"][1];
        assert_eq!(
            (
                &plex["version"],
                &plex["library"],
                &plex["counts"]["server"]
            ),
            (
                &json!("1.41.3.9314"),
                &json!("Films"),
                &json!("Living Room")
            )
        );
        assert!(full["engines"][0]["last_error"].is_null(), "{full}");
        // An address that is not an owner's is not signed in.
        let stranger = [("x-auth-request-email", "guest@example.com")];
        let (status, guest) = ask_with(&app, "get", "/api/v1/health", &stranger).await;
        assert_eq!(status, StatusCode::OK);
        assert!(guest.get("version").is_none(), "{guest}");
    }

    /// The keys' routes refuse every key, one granted every area too, before the database is
    /// asked; the owner gets past the check.
    #[tokio::test]
    async fn key_management_is_the_owner_s_alone() {
        use crate::model::{Area, Grant};
        let everything = Caller::Key {
            id: 1,
            name: "everything".into(),
            grants: vec![Grant::whole(Area::All)],
        };
        let app = Router::new().nest("/api/v1", router()).with_state(state());
        for (method, path, body) in [
            ("GET", "/api/v1/keys", None),
            ("GET", "/api/v1/keys/grants", None),
            (
                "POST",
                "/api/v1/keys",
                Some(r#"{"name": "wider", "grants": [{"area": "all"}]}"#),
            ),
            ("DELETE", "/api/v1/keys/1", None),
        ] {
            let mut req = axum::http::Request::builder().method(method).uri(path);
            if body.is_some() {
                req = req.header("content-type", "application/json");
            }
            let mut req = req
                .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
                .unwrap();
            req.extensions_mut().insert(everything.clone());
            let res = app.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{method} {path}");
        }
        // Full control makes and revokes no key either.
        let full = Caller::Key {
            id: 2,
            name: "full".into(),
            grants: vec![Grant::whole(Area::Full)],
        };
        for (method, path, body) in [
            (
                "POST",
                "/api/v1/keys",
                r#"{"name": "wider", "grants": [{"area": "full"}]}"#,
            ),
            ("DELETE", "/api/v1/keys/1", ""),
        ] {
            let mut req = axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            req.extensions_mut().insert(full.clone());
            let res = app.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{method} {path}");
        }
        let owner = Caller::Owner {
            email: "owner@example.com".into(),
        };
        let mut req = axum::http::Request::builder()
            .uri("/api/v1/keys/grants")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(owner);
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
}
