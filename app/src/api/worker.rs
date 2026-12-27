//! The `/api/v1` routes of a worker service (a processing integration whose role is `worker`):
//! the changes the owner makes to it from Singularr.
//!
//! Each change is an act of the outbox (`processing::worker_acts`), of an action the worker's
//! adapter lists (`Processor::act`): a node's worker limits, pausing and resuming a node,
//! cancelling what a worker is on, putting a file back in the queue, scanning a library,
//! switching a library's folder watching and the flow a library runs. Every route is the
//! owner's, or a key's whose `processing` grant covers the worker's action (`api::gates`): 403
//! `singularr.forbidden` for a key without it. It answers 403 `singularr.not_allowed` to everyone
//! while Singularr may only read the integration, before anything is asked of the service. The route waits 30 s for its act and
//! answers with what the worker took, the act's id added (`act_id`): 202 with the act after the
//! wait, 504 without a clear answer. The act's key is the caller's `Idempotency-Key`, looked up
//! before the worker is read. Without one a cancel and a requeue take the request's hash and its
//! 5 min bucket: a double click is one change. Every other change is one of its own. A change of
//! a thing another open change holds is that act when it asks the same. It answers 409
//! `singularr.busy` when it asks something else. So does any ask while the open change is unconfirmed. A
//! cancel names the job the caller saw, else the one the route reads. What the worker took is
//! one `processing_worker_changed` event. A library of a processing flow's takes neither a flow
//! nor folder watching from here: its flow's Apply writes it (409). `core::outbound` holds the same line on the way out,
//! each call in the one form its adapter declares.

use super::acts::{ActView, IDEMPOTENCY_KEY, fresh_key, key_of, mismatch, named_by_key, same_ask};
use super::processing::{
    NodeView, SEND_WAIT, SYNC_OFF, ServiceView, WorkerQueueView, not_allowed, problem, titled,
};
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::AppError;
use crate::core::model::{Area, Need};
use crate::core::outbox::{self, Act, EnqueueError, Enqueued};
use crate::core::schema::ProblemDoc;
use crate::engines::access::read_only_words;
use crate::engines::model::ActionView;
use crate::engines::{EngineError, Processor, WorkerKind, WorkerSetup};
use crate::processing::model::queue_of;
use crate::processing::sends::NO_SYNC;
use crate::processing::service as processing;
use crate::processing::store;
use crate::processing::worker_acts::{self, Change};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use utoipa::{OpenApi, ToSchema};

/// The most workers of one kind a node is set to from here.
pub const LIMIT_MAX: i64 = 32;
/// The role of a worker service.
const WORKER: &str = "worker";

/// `POST .../nodes/{node}/limits`: how many workers of one kind the node runs.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LimitRequest {
    /// `transcodeGpu`, `transcodeCpu`, `healthGpu` or `healthCpu`.
    pub kind: String,
    /// The number of workers of that kind, 0 to 32.
    pub to: i64,
}

/// `POST .../nodes/{node}/pause`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PauseRequest {
    /// True pauses the node; false resumes it.
    pub paused: bool,
}

/// `POST .../nodes/{node}/workers/{worker}/cancel`: the job the caller saw the worker on.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelRequest {
    /// The job as `workers[].job` names it. Left out, the job is the one the route reads.
    #[serde(default)]
    pub job: Option<String>,
}

/// `POST .../requeue`: one file, by its path in the worker or by the run that waits there.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RequeueRequest {
    /// The file's path as the worker knows it: in the folder of one of its libraries.
    #[serde(default)]
    pub path: Option<String>,
    /// A run's id: the file it waits at.
    #[serde(default)]
    pub run: Option<String>,
}

/// `POST .../libraries/{library}/watch`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WatchRequest {
    /// True watches the library's folder for new files; false stops.
    pub on: bool,
}

/// `POST .../libraries/{library}/flow`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FlowRequest {
    /// The id of one of the worker's flows.
    pub flow: String,
}

/// A change the worker took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ActAnswer {
    /// `limits`, `pause`, `cancel`, `requeue`, `scan`, `watch` or `flow`.
    pub act: String,
    /// The integration id of the worker service.
    pub service: String,
    /// The calls the worker took: a limit moves by one with each; 0 when nothing had to
    /// change.
    pub steps: usize,
    /// The act of the outbox it is (`GET /api/v1/acts/{id}`).
    pub act_id: i64,
}

/// Why a change is not asked of the worker: the answer to give instead.
pub struct Stop(Box<Response>);

impl From<Response> for Stop {
    fn from(r: Response) -> Stop {
        Stop(Box::new(r))
    }
}

impl From<AppError> for Stop {
    fn from(e: AppError) -> Stop {
        Stop(Box::new(e.into_response()))
    }
}

/// The worker service an act is for, with its name, once it may be asked: the integration is a
/// configured worker, the caller is the owner or a key whose `processing` grant covers the
/// action, the act's action has write access, and the integrations are read. Nothing is asked of
/// the service before all of these hold.
fn acting(
    state: &AppState,
    caller: &Caller,
    service: &str,
    action: &str,
) -> Result<(Arc<dyn Processor>, String), Stop> {
    let Some(processor) = state
        .engines
        .processor(service)
        .filter(|p| p.role() == WORKER)
        .cloned()
    else {
        return Err(Stop::from(
            AppError::not_found(format!("There is no worker service `{service}`.")).into_response(),
        ));
    };
    caller.may(Need::act(Area::Processing, processor.id(), action))?;
    let name = state
        .config
        .integration(service)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| service.to_string());
    let access = state.engines.access.of(service);
    if !access.allows(action) {
        return Err(Stop::from(not_allowed(read_only_words(
            access.label(action),
            &name,
        ))));
    }
    if !state.config.sync.enabled {
        return Err(Stop::from(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not changed",
            format!("{SYNC_OFF}."),
        )));
    }
    Ok((processor, name))
}

/// The worker could not be read before the change: one sentence. The error goes to the log: it
/// may name a host, a status or a path.
fn could_not_reach(name: &str, e: &EngineError) -> Response {
    tracing::warn!(worker = %name, error = %e, "the worker could not be read before a change");
    AppError::Upstream(format!("Could not reach {name}.")).into_response()
}

/// What a route answers for a change its `Idempotency-Key` names already, as the act stands: before the worker is read: a repeat of a change that took place is that change. `same` says whether
/// the act is this ask's. `None` without the header or for a key not used yet.
async fn named(
    state: &AppState,
    headers: &HeaderMap,
    caller: &Caller,
    processor: &Arc<dyn Processor>,
    name: &str,
    same: impl Fn(&Act) -> bool,
) -> Option<Response> {
    match named_by_key(state, headers, &caller.actor(), None).await {
        Err(r) => Some(*r),
        Ok(None) => None,
        Ok(Some(act)) if act.integration != processor.id() || !same(&act) => Some(mismatch(&act)),
        Ok(Some(act)) => Some(
            match outbox::rested(&state.pool, act.id, Duration::ZERO, SEND_WAIT).await {
                Ok(Some(act)) => answered(state, processor, name, &act).await,
                Ok(None) => AppError::Internal(format!("act {} is gone", act.id)).into_response(),
                Err(e) => AppError::from(e).into_response(),
            },
        ),
    }
}

/// The act is this change of `action`, by its identity.
fn same_change(act: &Act, action: &str, ask: &Value) -> bool {
    same_ask(act, &act.integration, action, ask)
}

/// Enqueue one change as an act. The answer is the act as it stands once it rests or the wait
/// is over. Its key is the caller's `Idempotency-Key`. Without one a cancel and a requeue take the
/// request's hash and its 5 min bucket: a double click is one change. Every other change is one
/// of its own: on, off, on are three. An open change of the same thing joins a repeat. One that
/// asks something else answers 409. So does any request while the open change is unknown.
async fn settle(
    state: &AppState,
    headers: &HeaderMap,
    caller: &Caller,
    processor: &Arc<dyn Processor>,
    name: &str,
    change: Change,
) -> Response {
    let actor = caller.actor();
    let mut act = change.act(processor.id(), name, &actor);
    let hash = outbox::request_hash(
        &act.integration,
        &act.action,
        act.ask.as_ref().unwrap_or(&act.request),
    );
    let bucketed = matches!(
        act.action.as_str(),
        worker_acts::CANCEL | worker_acts::REQUEUE
    );
    act.key = if headers.contains_key(IDEMPOTENCY_KEY) || bucketed {
        match key_of(headers, &actor, &hash) {
            Ok(key) => key,
            Err(e) => return e.into_response(),
        }
    } else {
        fresh_key(&actor)
    };
    let enqueued: Result<Enqueued, Response> = async {
        let failed = |e: sqlx::Error| AppError::from(e).into_response();
        let mut tx = state.journal.begin(&state.pool).await.map_err(failed)?;
        let enqueued = match state.outbox().enqueue(&mut tx, act).await {
            Ok(enqueued) => enqueued,
            Err(EnqueueError::Mismatch(found)) => return Err(mismatch(&found)),
            Err(EnqueueError::Db(e)) => return Err(failed(e)),
        };
        tx.commit().await.map_err(failed)?;
        Ok(enqueued)
    }
    .await;
    let enqueued = match enqueued {
        Ok(enqueued) => enqueued,
        Err(r) => return r,
    };
    if let Enqueued::Open(open) = &enqueued {
        // The open change has no clear answer. While its reads run they may settle it: it is
        // being checked. After the last it waits for the owner: the request is sent to its item.
        if open.state == outbox::UNKNOWN {
            let checking = match outbox::checking(&state.pool, open.id).await {
                Ok(checking) => checking,
                Err(e) => return AppError::from(e).into_response(),
            };
            let (title, detail) = if checking {
                (
                    "Unconfirmed, checking",
                    format!("{} is being checked.", worker_acts::label(open)),
                )
            } else {
                (
                    "Unconfirmed",
                    format!(
                        "{} is unconfirmed: mark it done or not sent in Needs attention first.",
                        worker_acts::label(open)
                    ),
                )
            };
            return titled(StatusCode::CONFLICT, "singularr.busy", title, detail)
                .with_act(open.id)
                .into_response();
        }
        // Another change of the same thing is on its way. It asks something else.
        if open.request_hash != hash {
            return titled(
                StatusCode::CONFLICT,
                "singularr.busy",
                "Busy",
                format!("{} is on its way.", worker_acts::label(open)),
            )
            .with_act(open.id)
            .into_response();
        }
    }
    let id = enqueued.act().id;
    match outbox::rested(&state.pool, id, Duration::ZERO, SEND_WAIT).await {
        Ok(Some(act)) => answered(state, processor, name, &act).await,
        Ok(None) => AppError::Internal(format!("act {id} is gone")).into_response(),
        Err(e) => AppError::from(e).into_response(),
    }
}

/// What a route answers for its change's act: 200 with what the worker took, 202 with the act
/// while it is on its way, a problem naming the act when it was not taken or not clearly. One
/// sentence a class: the worker's own words stay on the act.
async fn answered(
    state: &AppState,
    processor: &Arc<dyn Processor>,
    name: &str,
    act: &Act,
) -> Response {
    let error = act.error.as_deref().unwrap_or_default();
    let steps = act
        .result
        .as_ref()
        .and_then(|r| r.get("steps"))
        .and_then(Value::as_i64)
        .filter(|s| *s > 0);
    let after = |words: String| match steps {
        Some(1) => format!("{words} after 1 step."),
        Some(n) => format!("{words} after {n} steps."),
        None => format!("{words}."),
    };
    let p = match (act.state.as_str(), act.error_class.as_deref().unwrap_or("")) {
        (outbox::PENDING | outbox::SENDING, _) => {
            return (StatusCode::ACCEPTED, Json(ActView::of(act))).into_response();
        }
        (outbox::CONFIRMED | outbox::SENT, _) => {
            // A library's settings changed: what the pages show is read again now.
            if matches!(act.action.as_str(), worker_acts::WATCH | worker_acts::FLOW)
                && let Err(e) = processor.read_setup().await
            {
                tracing::warn!(service = %processor.id(), error = %e, "the worker's libraries could not be read again");
            }
            return Json(ActAnswer {
                act: act.action.clone(),
                service: act.integration.clone(),
                steps: usize::try_from(worker_acts::steps_of(act)).unwrap_or(0),
                act_id: act.id,
            })
            .into_response();
        }
        // The worker may have taken it: the words invite no second ask.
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
                name,
            ),
        ),
        (_, NO_SYNC) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not changed",
            format!("{SYNC_OFF}."),
        ),
        (_, worker_acts::NOT_OFFERED) => titled(
            StatusCode::CONFLICT,
            "singularr.not_offered",
            "Not offered",
            format!("Not supported by {name}."),
        ),
        // A refusal in the worker's own words, one line.
        (_, outbox::REFUSED) => {
            let refused = after(format!("{name} refused the change"));
            titled(
                StatusCode::UNPROCESSABLE_ENTITY,
                "singularr.refused",
                "Refused",
                match outbox::said(error) {
                    Some(words) => format!("{}: {words}", refused.trim_end_matches('.')),
                    None => refused,
                },
            )
        }
        (_, worker_acts::MOVED_ON) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            "The worker moved on to another job.",
        ),
        (_, worker_acts::GONE) => titled(
            StatusCode::NOT_FOUND,
            "singularr.not_found",
            "Not found",
            format!("The node is gone from {name}."),
        ),
        // A read proved the change did not take place: Singularr's own words.
        (_, outbox::ABSENT) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not done",
            format!("{name}: {error}."),
        ),
        (_, outbox::BY_HAND) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            "Marked not sent.",
        ),
        (_, outbox::STRANDED) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            format!("Never sent to {name}."),
        ),
        (_, outbox::UNAVAILABLE) => {
            AppError::not_found(format!("{name} is not configured.")).problem()
        }
        (_, "error") => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            "The change names nothing to send.",
        ),
        _ => AppError::Upstream(after(format!("Could not reach {name}"))).problem(),
    };
    p.with_act(act.id).into_response()
}

/// The node of a worker by its id, as the worker answers now, with its name.
async fn node_of(
    processor: &Arc<dyn Processor>,
    name: &str,
    node: &str,
) -> Result<crate::engines::ProcessorNode, Stop> {
    let status = processor
        .status()
        .await
        .map_err(|e| could_not_reach(name, &e))?;
    let found = status
        .nodes
        .unwrap_or_default()
        .into_iter()
        .find(|n| n.id == node)
        .ok_or_else(|| AppError::not_found(format!("There is no node `{node}` on {name}.")))?;
    Ok(found)
}

/// A library of a processing flow's (`singularr-`): Apply writes it, its flow and its folder
/// watching included, and the controller alone hands it files. One owner per library.
fn flows_library(found: &crate::engines::WorkerLibrary) -> Result<(), Stop> {
    if crate::processing::controller_acts::owned(&found.id) {
        return Err(Stop::from(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not changed",
            "The library belongs to a flow: Apply writes it.",
        )));
    }
    Ok(())
}

/// A flow of a processing flow's (`singularr-`): its own libraries alone run it.
fn flows_flow(flow: &str) -> Result<(), Stop> {
    if crate::processing::controller_acts::owned(flow) {
        return Err(Stop::from(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not changed",
            "The flow belongs to Singularr: its own libraries alone run it.",
        )));
    }
    Ok(())
}

/// The worker's configuration as last read, and one of its libraries.
fn library_of(
    processor: &Arc<dyn Processor>,
    name: &str,
    library: &str,
) -> Result<(Arc<WorkerSetup>, crate::engines::WorkerLibrary), Stop> {
    let missing = || {
        AppError::not_found(format!("There is no library `{library}` on {name}.")).into_response()
    };
    let setup = processor.setup().ok_or_else(missing)?;
    let found = setup
        .libraries
        .iter()
        .find(|l| l.id == library)
        .cloned()
        .ok_or_else(missing)?;
    Ok((setup, found))
}

fn either(result: Result<Response, Stop>) -> Response {
    result.unwrap_or_else(|e| *e.0)
}

// Handlers ------------------------------------------------------------------------------------

/// Set how many workers of one kind a node runs: `{"kind": "transcodeGpu", "to": 3}`. The
/// worker takes a limit one step at a time: a change of three is three calls, one act. The
/// steps go from the node's limit when the act is sent. While the worker's
/// `limits` has write access.
#[utoipa::path(post, path = "/api/v1/processing/workers/{service}/nodes/{node}/limits", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id"), ("node" = String, Path, description = "The node's id"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same change")),
    request_body = LimitRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The worker has not answered within 30 s: the act goes on (`GET /api/v1/acts/{id}`)", body = ActView),
        (status = 400, description = "A bad body or an `Idempotency-Key` that is no key", body = ProblemDoc),
        (status = 403, description = "A key whose grants leave the worker's `limits` out; or `singularr.not_allowed`: the worker is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.busy`: another change of the node's limit is on its way", body = ProblemDoc),
        (status = 422, description = "`singularr.refused`: the worker said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer; the worker may have taken it", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn worker_limits(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath((service, node)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<LimitRequest>,
) -> Response {
    either(
        async {
            let (processor, name) = acting(&state, &caller, &service, worker_acts::LIMITS)?;
            let kind = WorkerKind::parse(&body.kind).ok_or_else(|| {
                AppError::bad_request(format!(
                    "`kind` is transcodeGpu, transcodeCpu, healthGpu or healthCpu, not `{}`.",
                    body.kind
                ))
                .into_response()
            })?;
            if !(0..=LIMIT_MAX).contains(&body.to) {
                return Err(Stop::from(
                    AppError::bad_request(format!("`to` is 0 to {LIMIT_MAX}, not {}.", body.to))
                        .into_response(),
                ));
            }
            let ask = worker_acts::asks::limits(&node, kind, body.to);
            if let Some(r) = named(&state, &headers, &caller, &processor, &name, |a| {
                same_change(a, worker_acts::LIMITS, &ask)
            })
            .await
            {
                return Ok(r);
            }
            let found = node_of(&processor, &name, &node).await?;
            let from = kind.of(&found.limits);
            let change = Change::limits(processor.id(), &node, &found.name, kind, from, body.to);
            Ok::<Response, Stop>(settle(&state, &headers, &caller, &processor, &name, change).await)
        }
        .await,
    )
}

/// Pause a node (`{"paused": true}`) or resume it. While the worker's `pause`
/// has write access.
#[utoipa::path(post, path = "/api/v1/processing/workers/{service}/nodes/{node}/pause", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id"), ("node" = String, Path, description = "The node's id"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same change")),
    request_body = PauseRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The worker has not answered within 30 s: the act goes on", body = ActView),
        (status = 400, description = "A bad body or an `Idempotency-Key` that is no key", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.busy`: another change of the node is on its way", body = ProblemDoc),
        (status = 422, description = "`singularr.refused`: the worker said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn worker_pause(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath((service, node)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<PauseRequest>,
) -> Response {
    either(
        async {
            let (processor, name) = acting(&state, &caller, &service, worker_acts::PAUSE)?;
            let ask = worker_acts::asks::pause(&node, body.paused);
            if let Some(r) = named(&state, &headers, &caller, &processor, &name, |a| {
                same_change(a, worker_acts::PAUSE, &ask)
            })
            .await
            {
                return Ok(r);
            }
            let found = node_of(&processor, &name, &node).await?;
            let change = Change::pause(processor.id(), &node, &found.name, body.paused);
            Ok::<Response, Stop>(settle(&state, &headers, &caller, &processor, &name, change).await)
        }
        .await,
    )
}

/// Cancel what one worker of a node is on. While the worker's `cancel` has
/// write access. The body may name the job the caller saw the worker on (`workers[].job`): a
/// worker on another job by then is left alone (409, the worker moved on). Without it the job is
/// the one the route reads. The body may be left out.
#[utoipa::path(post, path = "/api/v1/processing/workers/{service}/nodes/{node}/workers/{worker}/cancel", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id"), ("node" = String, Path, description = "The node's id"),
        ("worker" = String, Path, description = "The worker's own id, as `workers[].id` names it"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same change")),
    request_body = CancelRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The worker has not answered within 30 s: the act goes on", body = ActView),
        (status = 400, description = "A bad body or an `Idempotency-Key` that is no key", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, body = ProblemDoc), (status = 422, description = "`singularr.refused`: the worker said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn worker_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath((service, node, worker)): ApiPath<(String, String, String)>,
    body: axum::body::Bytes,
) -> Response {
    either(
        async {
            let (processor, name) = acting(&state, &caller, &service, worker_acts::CANCEL)?;
            // The job the caller saw, when it names one. A body may be left out.
            let asked: CancelRequest = if body.iter().all(u8::is_ascii_whitespace) {
                CancelRequest::default()
            } else {
                serde_json::from_slice(&body).map_err(|e| {
                    AppError::bad_request(format!("The body is no cancel: {e}")).into_response()
                })?
            };
            let seen = asked
                .job
                .as_deref()
                .map(str::trim)
                .filter(|j| !j.is_empty())
                .map(str::to_string);
            let field = |a: &Act, key: &str| {
                a.request
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            if let Some(r) = named(&state, &headers, &caller, &processor, &name, |a| {
                a.action == worker_acts::CANCEL
                    && field(a, "node").as_deref() == Some(node.as_str())
                    && field(a, "worker").as_deref() == Some(worker.as_str())
                    && seen
                        .as_deref()
                        .is_none_or(|job| field(a, "job").as_deref() == Some(job))
            })
            .await
            {
                return Ok(r);
            }
            let moved_on = || {
                titled(
                    StatusCode::CONFLICT,
                    "singularr.conflict",
                    "Not sent",
                    "The worker moved on to another job.",
                )
                .into_response()
            };
            let busy = processor
                .workers()
                .await
                .map_err(|e| could_not_reach(&name, &e))?;
            let Some(on) = busy.into_iter().find(|w| {
                w.id.as_deref() == Some(worker.as_str())
                    && w.node_id.as_deref() == Some(node.as_str())
            }) else {
                // A job named and no longer run: the worker moved on.
                return Err(Stop::from(if seen.is_some() {
                    moved_on()
                } else {
                    AppError::not_found(format!("No worker `{worker}` is busy on node `{node}`."))
                        .into_response()
                }));
            };
            if worker_acts::private_cancel(&state.pool, processor.as_ref(), &on).await {
                return Err(not_allowed("Use the recording run controls.").into());
            }
            let job = worker_acts::job_of(&on);
            if seen.is_some() && seen != job {
                return Err(Stop::from(moved_on()));
            }
            let change = Change::cancel(
                processor.id(),
                &node,
                on.node.as_deref(),
                &worker,
                job.as_deref(),
                on.file.as_deref(),
            );
            Ok::<Response, Stop>(settle(&state, &headers, &caller, &processor, &name, change).await)
        }
        .await,
    )
}

/// Keep the run as the only place to change a recording job. Its own
/// cancellation checks the owner and records a private event.
async fn ordinary_job(state: &AppState, service: &str, path: Option<&str>) -> Result<(), Stop> {
    let files = store::recording_files(&state.pool, path.into_iter().collect(), None)
        .await
        .map_err(AppError::from)?;
    if files.private(service, path) {
        return Err(not_allowed("Use the recording run controls.").into());
    }
    Ok(())
}

/// Put one file back in the worker's transcode queue: by its path in the worker (it lies in the
/// folder of one of the worker's libraries), or by a run, whose file waits at its queue path.
/// While the worker's `requeue` has write access. A file of one of Singularr's
/// libraries (`singularr-`) is refused: the controller alone hands them files.
#[utoipa::path(post, path = "/api/v1/processing/workers/{service}/requeue", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same change")),
    request_body = RequeueRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The worker has not answered within 30 s: the act goes on", body = ActView),
         (status = 400, description = "A bad body or an `Idempotency-Key` that is no key", body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 422, description = "`singularr.refused`: the worker said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer; a requeue is never sent again", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn worker_requeue(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath(service): ApiPath<String>,
    ApiJson(body): ApiJson<RequeueRequest>,
) -> Response {
    either(
        async {
            let (processor, name) = acting(&state, &caller, &service, worker_acts::REQUEUE)?;
            let word = |v: &Option<String>| {
                v.as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let (path, run_id) = match (word(&body.path), word(&body.run)) {
                (Some(path), None) => (path, None),
                (None, Some(id)) => {
                    let found = store::one(&state.pool, &id)
                        .await
                        .map_err(|e| AppError::from(e).into_response())?
                        .ok_or_else(|| {
                            AppError::not_found(format!("There is no run `{id}`.")).into_response()
                        })?;
                    if found.recording {
                        return Err(not_allowed("Use the recording run controls.").into());
                    }
                    let path = queue_of(&found).map(str::to_string).ok_or_else(|| {
                        AppError::bad_request("This run waits at no path.").into_response()
                    })?;
                    (path, Some(id))
                }
                _ => {
                    return Err(Stop::from(
                        AppError::bad_request("Give `path` or `run`, one of them.").into_response(),
                    ));
                }
            };
            ordinary_job(&state, &service, Some(&path)).await?;
            let ask = worker_acts::asks::requeue(&path);
            if let Some(r) = named(&state, &headers, &caller, &processor, &name, |a| {
                same_change(a, worker_acts::REQUEUE, &ask)
            })
            .await
            {
                return Ok(r);
            }
            let library = processor
                .setup()
                .and_then(|s| s.library_of(&path).cloned())
                .ok_or_else(|| {
                    AppError::bad_request(format!("`path` is in no library of {name}."))
                        .into_response()
                })?;
            flows_library(&library)?;
            let change = Change::requeue(
                processor.id(),
                &path,
                &library.id,
                &library.name,
                run_id.as_deref(),
            );
            Ok::<Response, Stop>(settle(&state, &headers, &caller, &processor, &name, change).await)
        }
        .await,
    )
}

/// Look for new files in a library's folder. While the worker's `scan` has
/// write access. Each request is a scan of its own: a caller's second scan is a second request.
/// Singularr itself never repeats one: an unclear scan waits for the owner. One of Singularr's
/// libraries (`singularr-`) is refused: the controller alone hands them files.
#[utoipa::path(post, path = "/api/v1/processing/workers/{service}/libraries/{library}/scan", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id"), ("library" = String, Path, description = "The library's id in the worker"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same change")),
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The worker has not answered within 30 s: the act goes on", body = ActView),
        (status = 400, description = "A bad body or an `Idempotency-Key` that is no key", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, body = ProblemDoc), (status = 422, description = "`singularr.refused`: the worker said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn worker_scan(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath((service, library)): ApiPath<(String, String)>,
) -> Response {
    either(
        async {
            let (processor, name) = acting(&state, &caller, &service, worker_acts::SCAN)?;
            let ask = worker_acts::asks::scan(&library);
            if let Some(r) = named(&state, &headers, &caller, &processor, &name, |a| {
                same_change(a, worker_acts::SCAN, &ask)
            })
            .await
            {
                return Ok(r);
            }
            let (_, found) = library_of(&processor, &name, &library)?;
            flows_library(&found)?;
            let change = Change::scan(processor.id(), &found.id, &found.name, &found.folder);
            Ok::<Response, Stop>(settle(&state, &headers, &caller, &processor, &name, change).await)
        }
        .await,
    )
}

/// Watch a library's folder for new files (`{"on": true}`), or stop. While
/// the worker's `watch` has write access.
#[utoipa::path(post, path = "/api/v1/processing/workers/{service}/libraries/{library}/watch", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id"), ("library" = String, Path, description = "The library's id in the worker"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same change")),
    request_body = WatchRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The worker has not answered within 30 s: the act goes on", body = ActView),
        (status = 400, description = "A bad body or an `Idempotency-Key` that is no key", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, body = ProblemDoc), (status = 422, description = "`singularr.refused`: the worker said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc), (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn worker_watch(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath((service, library)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<WatchRequest>,
) -> Response {
    either(
        async {
            let (processor, name) = acting(&state, &caller, &service, worker_acts::WATCH)?;
            let ask = worker_acts::asks::watch(&library, body.on);
            if let Some(r) = named(&state, &headers, &caller, &processor, &name, |a| {
                same_change(a, worker_acts::WATCH, &ask)
            })
            .await
            {
                return Ok(r);
            }
            let (_, found) = library_of(&processor, &name, &library)?;
            flows_library(&found)?;
            let change = Change::watch(
                processor.id(),
                &found.id,
                &found.name,
                &found.folder,
                body.on,
            );
            Ok::<Response, Stop>(settle(&state, &headers, &caller, &processor, &name, change).await)
        }
        .await,
    )
}

/// Run one of the worker's flows in a library: `{"flow": "<flow id>"}`. While the worker's
/// `flow` has write access. Neither one of Singularr's libraries nor one of
/// its flows (`singularr-`): Apply writes those, each for the other.
#[utoipa::path(post, path = "/api/v1/processing/workers/{service}/libraries/{library}/flow", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id"), ("library" = String, Path, description = "The library's id in the worker"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same change")),
    request_body = FlowRequest,
    responses((status = 200, body = ActAnswer),
        (status = 202, description = "The worker has not answered within 30 s: the act goes on", body = ActView),
         (status = 400, description = "A bad body or an `Idempotency-Key` that is no key", body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 422, description = "`singularr.refused`: the worker said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn worker_flow(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath((service, library)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<FlowRequest>,
) -> Response {
    either(
        async {
            let (processor, name) = acting(&state, &caller, &service, worker_acts::FLOW)?;
            let wanted = body.flow.trim();
            let ask = worker_acts::asks::flow(&library, wanted);
            if let Some(r) = named(&state, &headers, &caller, &processor, &name, |a| {
                same_change(a, worker_acts::FLOW, &ask)
            })
            .await
            {
                return Ok(r);
            }
            let (setup, found) = library_of(&processor, &name, &library)?;
            flows_library(&found)?;
            flows_flow(wanted)?;
            let flow = setup.flow(wanted).cloned().ok_or_else(|| {
                AppError::bad_request(format!("There is no flow `{wanted}` on {name}."))
                    .into_response()
            })?;
            let before = found.flow_id.clone();
            let before_name = before
                .as_deref()
                .and_then(|id| setup.flow(id))
                .map(|f| f.name.clone());
            let change = Change::flow(
                processor.id(),
                &found.id,
                &found.name,
                &flow.id,
                &flow.name,
                before.as_deref(),
                before_name.as_deref(),
            );
            Ok::<Response, Stop>(settle(&state, &headers, &caller, &processor, &name, change).await)
        }
        .await,
    )
}

// Reading -------------------------------------------------------------------------------------

/// A worker busy now, on a node.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BusyView {
    /// The worker's own id: what cancelling what it is on names.
    pub id: Option<String>,
    /// The job it is on: its job's id, else its footprint. A cancel names it.
    pub job: Option<String>,
    pub file: Option<String>,
    pub percent: Option<f64>,
    pub fps: Option<f64>,
    pub eta: Option<String>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The run whose file it works on, when a run waits there.
    pub run: Option<String>,
}

/// One node, with its limits and what each of its workers is on.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct NodeOfWorker {
    #[serde(flatten)]
    pub node: NodeView,
    pub workers: Vec<BusyView>,
}

/// One period of the worker's history: what it saved, and how its jobs ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PeriodView {
    pub bucket: String,
    pub saved_bytes: Option<i64>,
    pub transcoded: Option<i64>,
    pub transcode_failed: Option<i64>,
    pub not_required: Option<i64>,
    pub healthy: Option<i64>,
    pub health_failed: Option<i64>,
}

/// What the worker's server uses now.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesView {
    pub cpu_percent: Option<f64>,
    pub memory_used: Option<i64>,
    pub memory_total: Option<i64>,
    pub process_memory: Option<i64>,
    pub uptime_seconds: Option<i64>,
}

/// `GET /api/v1/processing/workers/{service}`: the worker as it answers now.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct WorkerPage {
    /// The service as the processing page lists it.
    pub service: ServiceView,
    /// What Singularr may do with it: `act` while at least one of its `actions` has the access
    /// `act`, else `read`.
    pub access: String,
    /// Each action of the worker with its access. An act of the page passes while its own action
    /// has the access `act`.
    pub actions: Vec<ActionView>,
    /// Its nodes with what each worker is on. Empty when it does not answer.
    pub nodes: Vec<NodeOfWorker>,
    /// What does not answer, in a few words: the nodes, the queue, the resources, the history.
    pub unread: Vec<String>,
    /// The queue in its own order, read now.
    pub queue: Option<WorkerQueueView>,
    /// What its server uses now.
    pub resources: Option<ResourcesView>,
    /// Its history, period by period.
    pub history: Option<Vec<PeriodView>>,
}

/// The periods of a history, the saved bytes and the verdicts of one period side by side.
fn periods(history: &crate::engines::WorkerHistory) -> Vec<PeriodView> {
    let mut out: Vec<PeriodView> = Vec::new();
    for s in &history.saved {
        out.push(PeriodView {
            bucket: s.bucket.clone(),
            saved_bytes: Some(s.saved_bytes),
            transcoded: None,
            transcode_failed: None,
            not_required: None,
            healthy: None,
            health_failed: None,
        });
    }
    for v in &history.verdicts {
        let at = match out.iter().position(|p| p.bucket == v.bucket) {
            Some(i) => i,
            None => {
                out.push(PeriodView {
                    bucket: v.bucket.clone(),
                    saved_bytes: None,
                    transcoded: None,
                    transcode_failed: None,
                    not_required: None,
                    healthy: None,
                    health_failed: None,
                });
                out.len() - 1
            }
        };
        let p = &mut out[at];
        p.transcoded = Some(v.transcoded);
        p.transcode_failed = Some(v.transcode_failed);
        p.not_required = Some(v.not_required);
        p.healthy = Some(v.healthy);
        p.health_failed = Some(v.health_failed);
    }
    out
}

/// The worker as it answers now: its nodes and what each worker is on, its queue, its
/// libraries and flows (as its pass last read them), what its server uses and its history.
/// A part it does not give is null and named in `unread`; nothing is changed by reading it.
#[utoipa::path(get, path = "/api/v1/processing/workers/{service}", tag = "processing",
    params(("service" = String, Path, description = "The worker's integration id")),
    responses((status = 200, body = WorkerPage), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn worker_page(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(service): ApiPath<String>,
) -> Result<Json<WorkerPage>, AppError> {
    let processor = state
        .engines
        .processor(&service)
        .filter(|p| p.role() == WORKER)
        .cloned()
        .ok_or_else(|| AppError::not_found(format!("There is no worker service `{service}`.")))?;
    let live = super::processing::live_now(&state).await;
    let listed = super::processing::service_views(&state, &live).await?;
    let mut view = listed
        .into_iter()
        .find(|s| s.id == service)
        .ok_or_else(|| AppError::not_found(format!("There is no worker service `{service}`.")))?;
    let mut unread = Vec::new();
    let (mut nodes, mut queue, mut resources, mut history) = (Vec::new(), None, None, None);
    if state.config.sync.enabled {
        let open = store::open(&state.pool).await?;
        let (status, busy, asked_queue, used, kept) = tokio::join!(
            processor.status(),
            processor.workers(),
            processor.read_queue(),
            processor.resources(),
            processor.history()
        );
        match (status, busy) {
            (Ok(status), Ok(busy)) => {
                let private = if matches!(caller, Caller::Key { .. }) {
                    store::recording_files(
                        &state.pool,
                        busy.iter().filter_map(|w| w.file.as_deref()).collect(),
                        live.at,
                    )
                    .await?
                } else {
                    store::RecordingFiles::default()
                };
                let live_workers: Vec<_> = busy
                    .iter()
                    .filter(|w| !private.private_worker(&service, w, &live.files))
                    .map(|w| crate::processing::model::LiveWorker {
                        service: service.clone(),
                        worker: w.clone(),
                    })
                    .collect();
                for n in status.nodes.unwrap_or_default() {
                    let workers = live_workers
                        .iter()
                        .filter(|w| w.worker.node_id.as_deref() == Some(n.id.as_str()))
                        .map(|w| BusyView {
                            id: w.worker.id.clone(),
                            job: worker_acts::job_of(&w.worker),
                            file: w.worker.file.clone(),
                            percent: w.worker.percent,
                            fps: w.worker.fps,
                            eta: w.worker.eta.clone(),
                            status: w.worker.status.clone(),
                            kind: w.worker.kind.clone(),
                            started_at: w.worker.started_at,
                            run: processing::run_of(w, &open, &live.files).map(|r| r.id.clone()),
                        })
                        .collect();
                    nodes.push(NodeOfWorker {
                        node: super::processing::node_view(&n),
                        workers,
                    });
                }
            }
            _ => unread.push("Nodes".to_string()),
        }
        match asked_queue {
            Ok(()) => {
                queue = processor
                    .queue()
                    .map(|q| super::processing::queue_view(&q, processor.setup().as_deref()))
            }
            Err(_) => unread.push("Queue".to_string()),
        }
        match used {
            Ok(r) => {
                resources = r.map(|r| ResourcesView {
                    cpu_percent: r.cpu_percent,
                    memory_used: r.memory_used,
                    memory_total: r.memory_total,
                    process_memory: r.process_memory,
                    uptime_seconds: r.uptime_seconds,
                })
            }
            Err(_) => unread.push("Resources".to_string()),
        }
        match kept {
            Ok(h) => history = h.as_ref().map(periods),
            Err(_) => unread.push("History".to_string()),
        }
    }
    if matches!(caller, Caller::Key { .. }) {
        let paths = queue
            .iter()
            .chain(view.queue.iter())
            .flat_map(|q| q.files.iter().map(|f| f.path.as_str()))
            .collect();
        let snapshot = queue
            .iter()
            .chain(view.queue.iter())
            .map(|q| q.read_at)
            .min();
        let private = store::recording_files(&state.pool, paths, snapshot).await?;
        for q in queue.iter_mut().chain(view.queue.iter_mut()) {
            q.hide_recordings(&private, &service);
        }
    }
    let access = state.engines.access.of(&service);
    Ok(Json(WorkerPage {
        access: access.access.as_str().to_string(),
        actions: access.action_views(),
        service: view,
        nodes,
        unread,
        queue,
        resources,
        history,
    }))
}

/// The worker routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    let at = "/processing/workers/{service}";
    Router::new()
        .route(at, get(worker_page))
        .route(&format!("{at}/nodes/{{node}}/limits"), post(worker_limits))
        .route(&format!("{at}/nodes/{{node}}/pause"), post(worker_pause))
        .route(
            &format!("{at}/nodes/{{node}}/workers/{{worker}}/cancel"),
            post(worker_cancel),
        )
        .route(&format!("{at}/requeue"), post(worker_requeue))
        .route(
            &format!("{at}/libraries/{{library}}/scan"),
            post(worker_scan),
        )
        .route(
            &format!("{at}/libraries/{{library}}/watch"),
            post(worker_watch),
        )
        .route(
            &format!("{at}/libraries/{{library}}/flow"),
            post(worker_flow),
        )
}

#[derive(OpenApi)]
#[openapi(paths(
    worker_page,
    worker_limits,
    worker_pause,
    worker_cancel,
    worker_requeue,
    worker_scan,
    worker_watch,
    worker_flow
))]
struct WorkerDoc;

/// The worker routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    WorkerDoc::openapi()
}
