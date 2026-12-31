//! The `/api/v1` routes that ask a manager to search, grab, import or remove
//! (`crate::acquire`).
//!
//! Every route is the owner's, or a key's granted `acquire` (`api::gates`): the interactive
//! search is a read of the area and answers under read access too; every other route is an act of
//! the outbox, for a key whose grant covers the manager's action (`acquire` whole, or narrowed to
//! it): 403 `singularr.forbidden` for a key without it, 403 `singularr.not_allowed` for everyone
//! while Singularr may only read the manager, before anything is asked of it. A second search of a
//! title while one is asked answers 409 `singularr.busy`. An act's key is the caller's
//! `Idempotency-Key` header, else the request's hash and its 5 min bucket. A worker of the acts
//! queue sends it once; the route waits for it as long as a slow manager takes at most. The
//! answers are those of the manager's word, each naming the act: 200 once the manager took it,
//! a problem when it did not or gave no clear answer (504), 202 with the act while it is still on
//! its way (`GET /api/v1/acts/{id}`). `core::outbound` holds the line on the way out, each act in
//! the one form the arr adapter declares.

use super::acts::{ActList, ActView, IDEMPOTENCY_KEY, key_of, mismatch, named_by_key, same_ask};
use super::processing::{SEND_WAIT, SYNC_OFF, not_allowed, problem, titled};
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::acquire::acts as manager_acts;
use crate::acquire::model::{ActAnswer, ReleaseList, SearchManyAnswer};
use crate::acquire::service::{AcquireError, Ask, Asker, WantedItem};
use crate::core::auth::Caller;
use crate::core::error::AppError;
use crate::core::outbox::{self, Act, EnqueueError};
use crate::core::schema::ProblemDoc;
use crate::engines::access::read_only_words;
use crate::policy::ActivePolicy;
use crate::processing::sends::NO_SYNC;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use std::time::Duration;
use utoipa::{IntoParams, OpenApi, ToSchema};

/// `GET .../releases`: a show's season, and one episode of it.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ReleasesQuery {
    /// The catalog file to compare, on its own manager.
    #[serde(rename = "copyId")]
    pub copy_id: Option<i64>,
    /// A show's season. Needed for a show.
    pub season: Option<i32>,
    /// One episode of that season.
    pub episode: Option<i32>,
}

/// `POST .../grab`: a release the last search of the title found.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GrabRequest {
    /// The same catalog file named by the interactive search.
    pub copy_id: Option<i64>,
    pub guid: String,
    pub indexer_id: i64,
    /// Grab it although a grab of it went through within the last day.
    #[serde(default)]
    pub again: bool,
}

/// `POST .../search`: the movie; a show, one of its seasons, or episodes of a season.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchRequest {
    /// Route this search to the manager that holds the selected file.
    pub copy_id: Option<i64>,
    #[serde(default)]
    pub season: Option<i32>,
    /// Episode numbers of `season`.
    #[serde(default)]
    pub episodes: Vec<i32>,
}

/// `DELETE /api/v1/activity/queue/{id}`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RemoveQuery {
    /// Keep the release from being grabbed again. Default false.
    pub blocklist: Option<bool>,
    /// If supplied, only remove the copy identified by the queue row.
    pub instance: Option<String>,
}

/// One title of a search from the wanted list: a movie, or one episode of a show.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchItem {
    /// `movie-603`, `show-1396`.
    pub title: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

/// `POST /api/v1/search`: at most 50 titles and episodes.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchManyRequest {
    pub items: Vec<SearchItem>,
}

/// The answer of an ask that did not go through.
pub(super) fn refused(e: AcquireError) -> Response {
    match e {
        AcquireError::NotFound(m) => AppError::not_found(m).into_response(),
        AcquireError::MissingProfile(m) => problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "singularr.profile_missing",
            "Local profile needed",
            m,
        ),
        AcquireError::BadRequest(m) => AppError::bad_request(m).into_response(),
        AcquireError::NotAllowed(m) => not_allowed(m),
        AcquireError::Forbidden(m) => AppError::Forbidden(m).into_response(),
        AcquireError::Busy(m) => problem(StatusCode::CONFLICT, "singularr.busy", "Busy", m),
        AcquireError::NotOffered(m) => problem(
            StatusCode::CONFLICT,
            "singularr.not_offered",
            "Not offered",
            m,
        ),
        AcquireError::Refused(m) => problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "singularr.refused",
            "Refused",
            m,
        ),
        AcquireError::Upstream(m) => AppError::Upstream(m).into_response(),
        AcquireError::Db(e) => AppError::from(e).into_response(),
    }
}

/// Why an ask is not made: the integrations are not read. `None`: it may be. Who asks is the
/// gates' (`acquire`) and each act's (`Asker::may_act`).
pub(super) fn not_asked(state: &AppState) -> Option<Response> {
    if !state.config.sync.enabled {
        return Some(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not asked",
            format!("{SYNC_OFF}."),
        ));
    }
    None
}

fn asker<'a>(
    state: &'a AppState,
    policy: &'a std::sync::Arc<ActivePolicy>,
    caller: &'a Caller,
    actor: &'a str,
) -> Asker<'a> {
    Asker {
        pool: &state.pool,
        engines: &state.engines,
        config: &state.config,
        policy,
        caller,
        actor,
    }
}

fn answer<T: serde::Serialize>(result: Result<T, AcquireError>) -> Response {
    match result {
        Ok(v) => Json(v).into_response(),
        Err(e) => refused(e),
    }
}

/// A queue row's download: `q-<hash>`, or the hash.
fn hash_of(id: &str) -> &str {
    id.strip_prefix("q-").unwrap_or(id)
}

/// What the acts of one ask came to after the wait.
enum Settled {
    /// The manager took every one: the answers, each with its act's id and command.
    Taken(Vec<ActAnswer>),
    /// One or more are still on their way: the acts as they stand.
    OnItsWay(Vec<Act>),
}

/// The answer that ends a settle early: boxed, the answer being large.
fn failed(e: sqlx::Error) -> Box<Response> {
    Box::new(AppError::from(e).into_response())
}

/// Enqueue the acts of one ask in one transaction and wait for them to rest, as long as a slow
/// manager takes at most. An act's key is the caller's `Idempotency-Key` (with the manager's id
/// when one ask makes several acts), else the request's hash and its 5 min bucket. An ask of an
/// act whose open key holds is that act. A failure answers first, then an act on its way.
async fn settle(
    state: &AppState,
    headers: &HeaderMap,
    actor: &str,
    asks: Vec<Ask>,
) -> Result<Settled, Box<Response>> {
    let many = asks.len() > 1 && headers.contains_key(IDEMPOTENCY_KEY);
    let outbox = state.outbox();
    let mut tx = state.journal.begin(&state.pool).await.map_err(failed)?;
    let mut ids = Vec::new();
    for ask in &asks {
        let mut act = ask.act.clone();
        let hash = outbox::request_hash(
            &act.integration,
            &act.action,
            act.ask.as_ref().unwrap_or(&act.request),
        );
        let key = key_of(headers, actor, &hash).map_err(|e| Box::new(e.into_response()))?;
        act.key = if many {
            format!("{key}:{}", act.integration)
        } else {
            key
        };
        match outbox.enqueue(&mut tx, act).await {
            Ok(outbox::Enqueued::Open(held)) if held.request.get("episode_target").is_some() => {
                return Err(Box::new(problem(
                    StatusCode::CONFLICT,
                    "singularr.busy",
                    "Download is in use",
                    "An episode request is importing a file from this download.",
                )));
            }
            // A manager and hash share one open key. Only join a removal of the same
            // copy with the same blocklist choice. Never claim the other receipt.
            Ok(enqueued)
                if ask.act.action == manager_acts::REMOVE
                    && ["instance", "blocklist"].iter().any(|field| {
                        enqueued.act().request.get(*field) != ask.act.request.get(*field)
                    }) =>
            {
                return Err(Box::new(refused(AcquireError::Busy(
                    "A different removal is on record. Check the queue again.".into(),
                ))));
            }
            Ok(enqueued) => ids.push(enqueued.act().id),
            Err(EnqueueError::Mismatch(found)) => return Err(Box::new(mismatch(&found))),
            Err(EnqueueError::Db(e)) => return Err(failed(e)),
        }
    }
    tx.commit().await.map_err(failed)?;
    let waits = ids
        .iter()
        .map(|id| outbox::rested(&state.pool, *id, Duration::ZERO, SEND_WAIT));
    let mut acts = Vec::new();
    for (id, rested) in ids.iter().zip(futures::future::join_all(waits).await) {
        acts.push(rested.map_err(failed)?.ok_or_else(|| {
            Box::new(AppError::Internal(format!("act {id} is gone")).into_response())
        })?);
    }
    let took = |a: &Act| a.state == outbox::SENT || a.state == outbox::CONFIRMED;
    if let Some(act) = acts.iter().find(|a| a.rests() && !took(a)) {
        return Err(Box::new(not_taken(state, act)));
    }
    if acts.iter().any(|a| !a.rests()) {
        return Ok(Settled::OnItsWay(acts));
    }
    Ok(Settled::Taken(
        asks.into_iter()
            .zip(&acts)
            .map(|(ask, act)| taken(ask.answer, act, false))
            .collect(),
    ))
}

/// What a route answers for an act the manager took: its command, its id, its state.
fn taken(answer: ActAnswer, act: &Act, earlier: bool) -> ActAnswer {
    ActAnswer {
        command: manager_acts::command_of(act),
        act_id: act.id,
        state: act.state.clone(),
        earlier,
        confirmed_at: (act.state == outbox::CONFIRMED)
            .then_some(act.settled_at)
            .flatten(),
        ..answer
    }
}

/// How long a grab that went through answers for its release: a second grab of it in that time
/// is asked for with `again`.
const GRAB_KEPT_HOURS: i64 = 24;

/// A grab of the release confirmed within the last day: the answer. Nothing is sent. A key that
/// names an open or confirmed act of the same ask is the settle's to answer: that act. One that
/// names a failed or cancelled act skips nothing: the repeat may be a second grab.
async fn earlier_grab(
    state: &AppState,
    headers: &HeaderMap,
    actor: &str,
    ask: &Ask,
) -> Result<Option<Response>, Box<Response>> {
    let Some(open) = ask.act.open_key.as_deref() else {
        return Ok(None);
    };
    let hash = outbox::request_hash(
        &ask.act.integration,
        &ask.act.action,
        ask.act.ask.as_ref().unwrap_or(&ask.act.request),
    );
    let Ok(key) = key_of(headers, actor, &hash) else {
        return Ok(None);
    };
    let mut conn = state.pool.acquire().await.map_err(failed)?;
    if outbox::store::by_key(&mut conn, &key)
        .await
        .map_err(failed)?
        .is_some_and(|a| a.request_hash == hash && (a.is_open() || a.state == outbox::CONFIRMED))
    {
        return Ok(None);
    }
    let since = chrono::Utc::now() - chrono::Duration::hours(GRAB_KEPT_HOURS);
    let found = outbox::store::confirmed_since(&mut *conn, open, since)
        .await
        .map_err(failed)?;
    Ok(found.map(|act| Json(taken(ask.answer.clone(), &act, true)).into_response()))
}

/// What a route answers for an act its key names already, as the act stands: before the manager
/// is read. `integration` is the manager the route knows before any read: `None` for an import
/// or a removal, whose manager only the downloads say. The act's own is compared then: a removal
/// that took place answers as it ended once its download left the list. `None` without the
/// header or for a key not used yet. A key of another request is 422.
async fn named_answer(
    state: &AppState,
    headers: &HeaderMap,
    actor: &str,
    integration: Option<&str>,
    action: &str,
    ask: &serde_json::Value,
) -> Option<Response> {
    match named_by_key(state, headers, actor, None).await {
        Err(r) => Some(*r),
        Ok(None) => None,
        Ok(Some(act))
            if act.kind != manager_acts::KIND
                || !same_ask(&act, integration.unwrap_or(&act.integration), action, ask) =>
        {
            Some(mismatch(&act))
        }
        Ok(Some(act)) => Some(match rest(state, act.id).await {
            Ok(act) => answer_rested(state, vec![act])
                .map_or_else(|r| *r, |mut a| Json(a.remove(0)).into_response()),
            Err(r) => *r,
        }),
    }
}

/// An act as it stands once it rests or once the route's wait is over.
async fn rest(state: &AppState, id: i64) -> Result<Act, Box<Response>> {
    outbox::rested(&state.pool, id, Duration::ZERO, SEND_WAIT)
        .await
        .map_err(failed)?
        .ok_or_else(|| Box::new(AppError::Internal(format!("act {id} is gone")).into_response()))
}

/// The answers of acts that rested, built from the acts alone: what each did, as the route that
/// made it answered. A failure answers first, then an act on its way (202).
fn answer_rested(state: &AppState, acts: Vec<Act>) -> Result<Vec<ActAnswer>, Box<Response>> {
    let took = |a: &Act| a.state == outbox::SENT || a.state == outbox::CONFIRMED;
    if let Some(act) = acts.iter().find(|a| a.rests() && !took(a)) {
        return Err(Box::new(not_taken(state, act)));
    }
    if acts.iter().any(|a| !a.rests()) {
        let list = ActList {
            acts: acts.iter().map(ActView::of).collect(),
        };
        let r = if acts.len() == 1 {
            (StatusCode::ACCEPTED, Json(ActView::of(&acts[0]))).into_response()
        } else {
            (StatusCode::ACCEPTED, Json(list)).into_response()
        };
        return Err(Box::new(r));
    }
    Ok(acts.iter().map(|a| taken(answer_of(a), a, false)).collect())
}

/// What a route answers for an act, from the act's own request: what it was, for which title.
fn answer_of(act: &Act) -> ActAnswer {
    let r = &act.request;
    let text = |path: &[&str]| {
        path.iter()
            .try_fold(r, |v, k| v.get(*k))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let title = r.get("title").filter(|t| t.is_object()).map(|t| {
        let kind = t
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("movie");
        crate::acquire::model::SearchTitle {
            id: t
                .get("tmdb_id")
                .and_then(serde_json::Value::as_i64)
                .map(|id| format!("{kind}-{id}")),
            kind: kind.to_string(),
            title: t
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            year: t
                .get("year")
                .and_then(serde_json::Value::as_i64)
                .and_then(|y| i32::try_from(y).ok()),
        }
    });
    let detail = match act.action.as_str() {
        manager_acts::GRAB => text(&["release", "name"]),
        manager_acts::SEARCH => text(&["command"]),
        _ => text(&["download", "name"]),
    };
    ActAnswer {
        act: act.action.clone(),
        manager: act.integration.clone(),
        title,
        detail: detail.unwrap_or_default(),
        command: None,
        act_id: 0,
        state: String::new(),
        earlier: false,
        confirmed_at: None,
    }
}

/// The answer for an act the manager did not take or took without a clear answer: the problem of
/// each way it ends, naming the act.
fn not_taken(state: &AppState, act: &Act) -> Response {
    let name = state
        .config
        .integration(&act.integration)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| act.integration.clone());
    let error = act.error.clone().unwrap_or_default();
    let p = match (act.state.as_str(), act.error_class.as_deref().unwrap_or("")) {
        // The manager may have taken it: the words invite no second ask.
        (outbox::UNKNOWN, _) => titled(
            StatusCode::GATEWAY_TIMEOUT,
            "singularr.unconfirmed",
            "Unconfirmed",
            format!("{name} gave no clear answer and may have taken it."),
        ),
        (outbox::CANCELLED, _) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Canceled",
            "The act was canceled.",
        ),
        // The access was taken back while the act waited.
        (_, outbox::ACCESS) => titled(
            StatusCode::FORBIDDEN,
            "singularr.not_allowed",
            "Not allowed",
            read_only_words(
                state.engines.access.of(&act.integration).label(&act.action),
                &name,
            ),
        ),
        (_, NO_SYNC) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not asked",
            format!("{SYNC_OFF}."),
        ),
        (_, manager_acts::NOT_OFFERED) => titled(
            StatusCode::CONFLICT,
            "singularr.not_offered",
            "Not offered",
            format!("Not supported by {name}."),
        ),
        (_, manager_acts::REFUSED) => titled(
            StatusCode::UNPROCESSABLE_ENTITY,
            "singularr.refused",
            "Refused",
            match outbox::said(&error) {
                Some(words) => format!("{name} refused: {words}"),
                None => format!("{name} refused."),
            },
        ),
        (_, outbox::BY_HAND) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            "Marked not sent.",
        ),
        // A read proved it did not take place: the same request asked again is that act.
        (_, outbox::ABSENT) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not done",
            format!("{name}: {error}."),
        ),
        (_, outbox::UNAVAILABLE) => {
            AppError::not_found(format!("{name} is not configured.")).problem()
        }
        // Its send's job ended without sending it: nothing went out.
        (_, outbox::STRANDED) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            format!("Never sent to {name}."),
        ),
        _ => AppError::Upstream(format!("Could not reach {name}.")).problem(),
    };
    p.with_act(act.id).into_response()
}

/// One ask's act, enqueued and waited for: 200 with what the manager took, a problem naming the
/// act or 202 with the act while it is on its way.
async fn answer_one(state: &AppState, headers: &HeaderMap, actor: &str, ask: Ask) -> Response {
    match settle(state, headers, actor, vec![ask]).await {
        Ok(Settled::Taken(mut answers)) => Json(answers.remove(0)).into_response(),
        Ok(Settled::OnItsWay(acts)) => {
            (StatusCode::ACCEPTED, Json(ActView::of(&acts[0]))).into_response()
        }
        Err(r) => *r,
    }
}

/// The manager's interactive search for a title: every release its indexers offer for the
/// movie, a season (`season`) or one episode (`season` and `episode`), each with Singularr's
/// verdict in the title's quality profile beside the manager's, and the files held now. It
/// asks every indexer and can take a minute; it is a read and answers under read access.
#[utoipa::path(get, path = "/api/v1/titles/{id}/releases", tag = "acquire",
    params(("id" = String, Path, description = "The title's id: `movie-603`, `show-1396`, or its catalog number"), ReleasesQuery),
    responses((status = 200, body = ReleaseList), (status = 400, body = ProblemDoc),
        (status = 403, description = "A key without the `acquire` grant", body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.busy`: a search of the title runs now", body = ProblemDoc),
        (status = 422, description = "No local quality profile applies to this manager", body = ProblemDoc),
        (status = 502, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn title_releases(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<ReleasesQuery>,
) -> Response {
    if let Some(r) = not_asked(&state) {
        return r;
    }
    let policy = state.policy.current();
    let actor = caller.actor();
    let ask = asker(&state, &policy, &caller, &actor);
    answer(
        async {
            let t = ask.target(&id, q.copy_id).await?;
            ask.releases(&t, q.season, q.episode).await
        }
        .await,
    )
}

/// Grab a release the last search of the title found (kept 30 minutes), by its guid and its
/// indexer: an act of the outbox, sent once, confirmed when the manager's queue or its grab
/// records show the grab. A second ask of the release while its act is open is that act. A grab
/// of it confirmed within the last day answers with that act (`earlier`) and sends nothing:
/// `again` asks for a new one. While the manager's `grab` has write access.
#[utoipa::path(post, path = "/api/v1/titles/{id}/grab", tag = "acquire",
    params(("id" = String, Path, description = "The title's id"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same grab. 1 to 255 visible ASCII characters")),
    request_body = GrabRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The manager has not answered within 30 s: the act goes on (`GET /api/v1/acts/{id}`)", body = ActView),
        (status = 400, body = ProblemDoc),
        (status = 403, description = "`singularr.forbidden`: a key whose grants leave the manager's `grab` out; `singularr.not_allowed`: the manager is read-only", body = ProblemDoc),
        (status = 404, description = "Not in the last search", body = ProblemDoc),
        (status = 422, description = "`singularr.refused`: the manager said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer; the manager may have taken it", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn title_grab(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<GrabRequest>,
) -> Response {
    if let Some(r) = not_asked(&state) {
        return r;
    }
    let policy = state.policy.current();
    let actor = caller.actor();
    let ask = asker(&state, &policy, &caller, &actor);
    let t = match ask.target(&id, body.copy_id).await {
        Ok(t) => t,
        Err(e) => return refused(e),
    };
    let wanted = manager_acts::grab_ask(t.title_id, body.guid.trim(), body.indexer_id, body.again);
    if let Some(r) = named_answer(
        &state,
        &headers,
        &actor,
        Some(&t.manager),
        manager_acts::GRAB,
        &wanted,
    )
    .await
    {
        return r;
    }
    let made = ask.grab(&t, body.guid.trim(), body.indexer_id, body.again);
    match made {
        Ok(one) if !body.again => match earlier_grab(&state, &headers, &actor, &one).await {
            Ok(Some(earlier)) => earlier,
            Ok(None) => answer_one(&state, &headers, &actor, one).await,
            Err(r) => *r,
        },
        Ok(one) => answer_one(&state, &headers, &actor, one).await,
        Err(e) => refused(e),
    }
}

/// Ask the manager to search for the title: the movie; a whole show, one season (`season`) or
/// episodes of a season (`season` and `episodes`). An act of the outbox, confirmed when its
/// command completed, sent again when the manager no longer knows it. While the manager's
/// `search` has write access.
#[utoipa::path(post, path = "/api/v1/titles/{id}/search", tag = "acquire",
    params(("id" = String, Path, description = "The title's id"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same search")),
    request_body = SearchRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The manager has not answered within 30 s: the act goes on", body = ActView),
        (status = 400, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.busy`: a search of the title runs now", body = ProblemDoc),
        (status = 422, body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn title_search(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<SearchRequest>,
) -> Response {
    if let Some(r) = not_asked(&state) {
        return r;
    }
    let policy = state.policy.current();
    let actor = caller.actor();
    let ask = asker(&state, &policy, &caller, &actor);
    let t = match ask.target(&id, body.copy_id).await {
        Ok(t) => t,
        Err(e) => return refused(e),
    };
    let wanted = manager_acts::search_ask(t.title_id, body.season, &body.episodes);
    if let Some(r) = named_answer(
        &state,
        &headers,
        &actor,
        Some(&t.manager),
        manager_acts::SEARCH,
        &wanted,
    )
    .await
    {
        return r;
    }
    let made = ask.search(&t, body.season, &body.episodes).await;
    match made {
        // The hold keeps a second search of the title out until the act is answered.
        Ok((one, _hold)) => answer_one(&state, &headers, &actor, one).await,
        Err(e) => refused(e),
    }
}

#[derive(Debug, Default, Deserialize, IntoParams)]
struct MovieImportQuery {
    /// The exact file and current library state returned by import-options.
    selection: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/activity/queue/{id}/import-options", tag = "acquire",
    params(("id" = String, Path)), responses((status = 200, body = Vec<crate::acquire::model::MovieImportOption>),
    (status = 403, body = ProblemDoc), (status = 409, body = ProblemDoc)))]
async fn movie_import_options(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> Response {
    let actor = caller.actor();
    let policy = state.policy.current();
    answer(
        asker(&state, &policy, &caller, &actor)
            .movie_import_options(hash_of(&id))
            .await,
    )
}

/// Import a download its manager refused, as it is: the files its manual import offers, in the
/// import mode its download client allows. An act of the outbox, confirmed when its command
/// completed and the title holds the file. While `import` has write access on the manager that
/// owns the download.
#[utoipa::path(post, path = "/api/v1/activity/queue/{id}/import", tag = "acquire",
    params(MovieImportQuery, ("id" = String, Path, description = "The queue row's id: `q-<hash>`"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same import")),
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The manager has not answered within 30 s: the act goes on", body = ActView),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.not_offered`: no file to import", body = ProblemDoc),
        (status = 422, body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn queue_import(
    ApiQuery(query): ApiQuery<MovieImportQuery>,
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> Response {
    if let Some(r) = not_asked(&state) {
        return r;
    }
    let policy = state.policy.current();
    let actor = caller.actor();
    if let Some(r) = named_answer(
        &state,
        &headers,
        &actor,
        None,
        manager_acts::IMPORT,
        &manager_acts::import_ask(hash_of(&id), query.selection.as_deref()),
    )
    .await
    {
        return r;
    }
    let ask = asker(&state, &policy, &caller, &actor);
    match ask.import(hash_of(&id), query.selection.as_deref()).await {
        Ok(one) => answer_one(&state, &headers, &actor, one).await,
        Err(e) => refused(e),
    }
}

/// Take a download out of its manager's queue and the download client; with `blocklist=true`
/// its release is not grabbed again. An act of the outbox, confirmed when the queue no longer
/// lists the entry, sent again while it does. While `remove` has write access on the manager that
/// owns the download.
#[utoipa::path(delete, path = "/api/v1/activity/queue/{id}", tag = "acquire",
    params(("id" = String, Path, description = "The queue row's id: `q-<hash>`"), RemoveQuery,
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same removal")),
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The manager has not answered within 30 s: the act goes on", body = ActView),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "The download changed or another removal conflicts with this one", body = ProblemDoc),
        (status = 422, body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn queue_remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<RemoveQuery>,
) -> Response {
    if let Some(r) = not_asked(&state) {
        return r;
    }
    let policy = state.policy.current();
    let actor = caller.actor();
    let blocklist = q.blocklist.unwrap_or(false);
    if let Some(r) = named_answer(
        &state,
        &headers,
        &actor,
        None,
        manager_acts::REMOVE,
        &manager_acts::remove_ask(hash_of(&id), blocklist, q.instance.as_deref()),
    )
    .await
    {
        return r;
    }
    let ask = asker(&state, &policy, &caller, &actor);
    match ask
        .remove(hash_of(&id), blocklist, q.instance.as_deref())
        .await
    {
        Ok(one) => answer_one(&state, &headers, &actor, one).await,
        Err(e) => refused(e),
    }
}

/// Search for titles of the wanted list: movies, and single episodes of shows (`season` and
/// `episode`), at most 50, one act per manager, enqueued together. While `search` has write
/// access on every manager named, and for a key whose grant covers each of them. Nothing is asked
/// while one of them is read-only.
#[utoipa::path(post, path = "/api/v1/search", tag = "acquire",
    params(("Idempotency-Key" = Option<String>, Header, description = "The acts' key: each manager's act takes it with the manager's id")),
    request_body = SearchManyRequest,
    responses((status = 200, body = SearchManyAnswer),
        (status = 202, description = "A manager has not answered within 30 s: its act goes on", body = ActList),
        (status = 400, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.busy`: one of the titles is searched now", body = ProblemDoc),
        (status = 422, body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer from a manager", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn search_many(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<SearchManyRequest>,
) -> Response {
    if let Some(r) = not_asked(&state) {
        return r;
    }
    let policy = state.policy.current();
    let actor = caller.actor();
    let items: Vec<WantedItem> = body
        .items
        .into_iter()
        .map(|i| WantedItem {
            title: i.title,
            season: i.season,
            episode: i.episode,
        })
        .collect();
    let wanted = manager_acts::wanted_ask(&items);
    // A key names one manager's act (`K`) or one act a manager (`K:<manager>`): both are looked
    // up before anything is read or held.
    let mut named = Vec::new();
    let same = |act: &Act, manager: &str| {
        act.kind == manager_acts::KIND && same_ask(act, manager, manager_acts::SEARCH, &wanted)
    };
    match named_by_key(&state, &headers, &actor, None).await {
        Err(r) => return *r,
        Ok(None) => {}
        Ok(Some(act)) if !same(&act, &act.integration) => return mismatch(&act),
        Ok(Some(act)) => named.push(act),
    }
    if named.is_empty() {
        for manager in state.engines.arr_ids() {
            match named_by_key(&state, &headers, &actor, Some(&manager)).await {
                Err(r) => return *r,
                Ok(None) => {}
                Ok(Some(act)) if !same(&act, &manager) => return mismatch(&act),
                Ok(Some(act)) => named.push(act),
            }
        }
    }
    if !named.is_empty() {
        let waits = named.iter().map(|act| rest(&state, act.id));
        let mut rested = Vec::new();
        for r in futures::future::join_all(waits).await {
            match r {
                Ok(act) => rested.push(act),
                Err(r) => return *r,
            }
        }
        return match answer_rested(&state, rested) {
            Ok(sent) => Json(SearchManyAnswer {
                sent,
                count: items.len(),
            })
            .into_response(),
            Err(r) => *r,
        };
    }
    match asker(&state, &policy, &caller, &actor)
        .search_many(&items)
        .await
    {
        Ok((asks, _hold)) => match settle(&state, &headers, &actor, asks).await {
            Ok(Settled::Taken(sent)) => Json(SearchManyAnswer {
                sent,
                count: items.len(),
            })
            .into_response(),
            Ok(Settled::OnItsWay(acts)) => (
                StatusCode::ACCEPTED,
                Json(ActList {
                    acts: acts.iter().map(ActView::of).collect(),
                }),
            )
                .into_response(),
            Err(r) => *r,
        },
        Err(e) => refused(e),
    }
}

/// The routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/release-inbox", get(super::direct_indexers::browse))
        .route(
            "/release-inbox/sources",
            get(super::direct_indexers::collectors),
        )
        .route(
            "/release-inbox/sources/{id}",
            axum::routing::put(super::direct_indexers::configure_collector),
        )
        .route(
            "/release-inbox/changes",
            get(super::direct_indexers::changes),
        )
        .route(
            "/integrations/{id}/collection",
            get(super::direct_indexers::integration_collection)
                .put(super::direct_indexers::choose_integration_collection),
        )
        .route("/indexer-accounts", get(super::provider_accounts::list))
        .route(
            "/indexer-accounts/{id}",
            axum::routing::put(super::provider_accounts::save),
        )
        .route(
            "/indexer-accounts/{id}/test",
            post(super::provider_accounts::test),
        )
        .route(
            "/indexers",
            get(super::direct_indexers::list).post(super::direct_indexers::create),
        )
        .route(
            "/indexers/{id}",
            axum::routing::put(super::direct_indexers::update)
                .delete(super::direct_indexers::remove),
        )
        .route(
            "/indexers/{id}/test",
            axum::routing::post(super::direct_indexers::test_edit),
        )
        .route(
            "/indexers/{id}/capabilities",
            get(super::direct_indexers::test),
        )
        .route(
            "/acquire/decisions/{id}/replay",
            post(super::native_search::replay_decision),
        )
        .route(
            "/titles/{id}/native-releases",
            get(super::native_search::releases),
        )
        .route(
            "/titles/{id}/native-grab",
            post(super::native_grab::native_grab),
        )
        .route(
            "/titles/{id}/native-search",
            post(super::native_auto::native_search),
        )
        .route(
            "/titles/{id}/native-search/{run}",
            get(super::native_auto::native_search_run),
        )
        .route("/titles/{id}/releases", get(title_releases))
        .route("/titles/{id}/grab", post(title_grab))
        .route("/titles/{id}/search", post(title_search))
        .route(
            "/activity/queue/{id}/import-options",
            get(movie_import_options),
        )
        .route("/activity/queue/{id}/import", post(queue_import))
        .route("/activity/queue/{id}", delete(queue_remove))
        .route("/search", post(search_many))
}

#[derive(OpenApi)]
#[openapi(
    paths(super::direct_indexers::browse,super::direct_indexers::collectors,super::direct_indexers::configure_collector,super::direct_indexers::integration_collection,super::direct_indexers::choose_integration_collection,super::direct_indexers::changes,super::provider_accounts::list,super::provider_accounts::save,super::provider_accounts::test,super::direct_indexers::list,super::direct_indexers::create,super::direct_indexers::update,super::direct_indexers::remove,super::direct_indexers::test,super::direct_indexers::test_edit,super::native_search::replay_decision,super::native_search::releases,super::native_grab::native_grab,super::native_auto::native_search,super::native_auto::native_search_run,title_releases, title_grab, title_search, movie_import_options, queue_import, queue_remove, search_many),
    tags((name = "acquire", description = "Search, grab and import through the managers: the releases of a search with Singularr's verdict beside the manager's, and the acts, each by permission"))
)]
struct AcquireDoc;

/// The routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    AcquireDoc::openapi()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_openapi_document_lists_the_acquire_routes() {
        let doc = serde_json::to_value(super::super::routes::openapi()).unwrap();
        let paths = doc["paths"].as_object().unwrap();
        for (path, method) in [
            ("/api/v1/titles/{id}/releases", "get"),
            ("/api/v1/titles/{id}/grab", "post"),
            ("/api/v1/titles/{id}/native-grab", "post"),
            ("/api/v1/titles/{id}/native-search", "post"),
            ("/api/v1/titles/{id}/native-search/{run}", "get"),
            ("/api/v1/titles/{id}/search", "post"),
            ("/api/v1/activity/queue/{id}/import", "post"),
            ("/api/v1/activity/queue/{id}", "delete"),
            ("/api/v1/search", "post"),
            ("/api/v1/search", "get"),
        ] {
            assert!(
                paths.get(path).and_then(|p| p.get(method)).is_some(),
                "{method} {path} is missing from the OpenAPI document"
            );
        }
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        for name in [
            "ReleaseList",
            "ReleaseView",
            "SingularrVerdict",
            "ActAnswer",
            "Refusal",
            "ActList",
        ] {
            assert!(schemas.contains_key(name), "schema {name} is missing");
        }
        // Each act names its waits and its unclear end.
        let grab = &paths["/api/v1/titles/{id}/grab"]["post"]["responses"];
        for code in ["200", "202", "504"] {
            assert!(grab.get(code).is_some(), "grab answers {code}");
        }
        assert_eq!(super::hash_of("q-abc"), "abc");
        assert_eq!(super::hash_of("abc"), "abc");
    }
}
