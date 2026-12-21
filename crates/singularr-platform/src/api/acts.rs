//! Read one outbox act and settle it by hand. The host identifies its permission area,
//! applies subject-specific restrictions and supplies any linked download status.

use super::PlatformState;
use crate::auth::Caller;
use crate::error::{AppError, AppResult};
use crate::http::{ApiPath, Problem, ProblemDoc};
use crate::model::{Area, Need};
use crate::outbox::{self, Act, Outbox};
use async_trait::async_trait;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settlement {
    Cancel,
    Done,
    NotSent,
}

#[async_trait]
pub trait ActPolicy: Clone + Send + Sync + 'static {
    fn outbox(&self) -> Outbox;
    /// Check subject restrictions before the platform verifies the caller's grant.
    async fn check_subject(&self, caller: &Caller, act: &Act, change: bool) -> AppResult<Area>;
    /// Additional evidence required before a manual change, after authorization.
    fn check_settlement(
        &self,
        caller: &Caller,
        act: &Act,
        change: Settlement,
    ) -> AppResult<Option<Problem>>;
    async fn download(&self, act: &Act) -> AppResult<Option<GrabDownload>>;
}

/// What an act is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ActSubject {
    /// `title`.
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
}

/// One act of the outbox.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActView {
    /// Current status of the unique client download identified by a confirmed grab.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<GrabDownload>,
    pub id: i64,
    /// The integration it is sent to.
    pub integration: String,
    /// The kind of integration: `bridge`, `manager`, `worker`.
    pub kind: String,
    /// The action: `send`.
    pub action: String,
    /// `pending`, `sending`, `sent`, `unknown`, `confirmed`, `failed` or `cancelled`.
    pub state: String,
    /// Who asked: `user:<address>`, `key:<id>:<name>`, `rule:<id>`.
    #[serde(serialize_with = "crate::auth::serialize_actor")]
    pub actor: String,
    pub subject: Option<ActSubject>,
    /// What is sent, secrets left out.
    #[schema(value_type = Object)]
    pub request: serde_json::Value,
    /// What the service answered. A read's finding is under `confirmed`.
    #[schema(value_type = Option<Object>)]
    pub result: Option<serde_json::Value>,
    pub error: Option<String>,
    /// Why it failed, in a word: `refused`, `access`, `by_hand`. A confirmed act the owner
    /// marked done: `done_by_hand`.
    pub error_class: Option<String>,
    /// Its sends so far.
    pub attempts: i32,
    pub created_at: DateTime<Utc>,
    /// When its last send went out.
    pub sent_at: Option<DateTime<Utc>>,
    /// When it was confirmed, failed or cancelled.
    pub settled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct GrabDownload {
    pub client: String,
    pub status: String,
}

/// The acts of one ask as they stand: a search from the wanted list makes one per manager.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ActList {
    pub acts: Vec<ActView>,
}

impl ActView {
    pub fn of(a: &Act) -> ActView {
        let mut request = a.request.clone();
        if a.kind == "manager"
            && a.action == "remove"
            && let Some(fields) = request.as_object_mut()
        {
            fields.remove("instance");
        }
        ActView {
            download: None,
            id: a.id,
            integration: a.integration.clone(),
            kind: a.kind.clone(),
            action: a.action.clone(),
            state: a.state.clone(),
            actor: a.actor.clone(),
            subject: match (&a.subject_type, &a.subject_id) {
                (Some(kind), Some(id)) => Some(ActSubject {
                    kind: kind.clone(),
                    id: id.clone(),
                }),
                _ => None,
            },
            request,
            result: a.result.clone().map(|mut result| {
                if let Some(by) = result.pointer_mut("/confirmed/by")
                    && let Some(actor) = by.as_str()
                {
                    *by = serde_json::Value::String(crate::auth::response_actor(actor).to_string());
                }
                result
            }),
            error: a.error.clone(),
            error_class: a.error_class.clone(),
            attempts: a.attempts,
            created_at: a.created_at,
            sent_at: a.sent_at,
            settled_at: a.settled_at,
        }
    }
}

async fn found(state: &PlatformState, id: i64) -> AppResult<Act> {
    outbox::act(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no act {id}.")))
}

/// An act that is not in the state a hand on it needs.
fn not_now(act: &Act, title: &str) -> Response {
    let mut p = Problem::new(StatusCode::CONFLICT, "singularr.conflict", title);
    p.detail = Some(format!("Act {} is {}.", act.id, act.state));
    p.with_act(act.id).into_response()
}

/// One act as it stands: what was asked, of which integration, its state, what the service
/// answered and what a read found.
#[utoipa::path(get, path = "/api/v1/acts/{id}", tag = "acts",
    params(("id" = i64, Path, description = "The act's id")),
    responses((status = 200, body = ActView), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn acts_one<S: ActPolicy>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<ActView>> {
    let act = found(&platform, id).await?;
    let area = state.check_subject(&caller, &act, false).await?;
    caller.may(Need::read(area))?;
    let mut view = ActView::of(&act);
    view.download = state.download(&act).await?;
    Ok(Json(view))
}

/// Cancel a pending act before a worker takes it. Nothing is sent.
#[utoipa::path(post, path = "/api/v1/acts/{id}/cancel", tag = "acts",
    params(("id" = i64, Path, description = "The act's id")),
    responses((status = 200, body = ActView), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.conflict`: the act is no longer pending", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn acts_cancel<S: ActPolicy>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    settle(&platform, &state, &caller, id, Settlement::Cancel).await
}

/// Settle an unknown act as done: the owner's word that the service took it. It is confirmed by
/// hand (class `done_by_hand`) and its key is free. What a confirmation records is recorded: a
/// rule's claim is sent, a grab is journaled.
#[utoipa::path(post, path = "/api/v1/acts/{id}/done", tag = "acts",
    params(("id" = i64, Path, description = "The act's id")),
    responses((status = 200, body = ActView), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.conflict`: the act is still sending, was sent or is settled", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn acts_done<S: ActPolicy>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    settle(&platform, &state, &caller, id, Settlement::Done).await
}

/// Settle an unknown act as not sent: the owner's word that the service did not take it. It
/// fails. Its file is free for the rules and for a new send.
#[utoipa::path(post, path = "/api/v1/acts/{id}/not-sent", tag = "acts",
    params(("id" = i64, Path, description = "The act's id")),
    responses((status = 200, body = ActView), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.conflict`: the act is still sending, was sent or is settled", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn acts_not_sent<S: ActPolicy>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    settle(&platform, &state, &caller, id, Settlement::NotSent).await
}

async fn settle(
    platform: &PlatformState,
    state: &impl ActPolicy,
    caller: &Caller,
    id: i64,
    change: Settlement,
) -> AppResult<Response> {
    let act = found(platform, id).await?;
    let area = state.check_subject(caller, &act, true).await?;
    caller.may(Need::act(area, &act.integration, &act.action))?;
    if let Some(problem) = state.check_settlement(caller, &act, change)? {
        return Ok(problem.into_response());
    }
    let outbox = state.outbox();
    let actor = caller.actor();
    let result = match change {
        Settlement::Cancel => outbox.cancel(id, &actor).await?,
        Settlement::Done => outbox.done_by_hand(id, &actor).await?,
        Settlement::NotSent => outbox.not_sent(id, &actor).await?,
    };
    match result {
        Some(settled) => Ok(Json(ActView::of(&settled)).into_response()),
        None if change == Settlement::Cancel => Ok(not_now(&act, "Not pending")),
        None => refused_by_hand(platform, id, act).await,
    }
}

/// Why a hand on an unknown act did not settle it: a read of it is queued or running and its
/// delivery waits for it, or it is not unknown.
async fn refused_by_hand(state: &PlatformState, id: i64, act: Act) -> AppResult<Response> {
    let now = found(state, id).await.unwrap_or(act);
    if now.state == outbox::UNKNOWN && outbox::checking(&state.pool, id).await? {
        let mut p = Problem::new(StatusCode::CONFLICT, "singularr.conflict", "Still checking");
        p.detail = Some(format!(
            "Act {id} has a read on its way. Try again once it settles."
        ));
        return Ok(p.with_act(id).into_response());
    }
    Ok(not_now(&now, unsettled_title(&now)))
}

/// Why a hand on an act is refused: it is not unknown.
fn unsettled_title(act: &Act) -> &'static str {
    match act.state.as_str() {
        outbox::PENDING | outbox::SENDING => "Still sending",
        outbox::SENT | outbox::CONFIRMED => "Already sent",
        _ => "Already settled",
    }
}

/// The acts routes, relative to `/api/v1`.
pub fn router<S: ActPolicy>() -> Router<S>
where
    PlatformState: FromRef<S>,
{
    Router::new()
        .route("/acts/{id}", get(acts_one::<S>))
        .route("/acts/{id}/cancel", post(acts_cancel::<S>))
        .route("/acts/{id}/not-sent", post(acts_not_sent::<S>))
        .route("/acts/{id}/done", post(acts_done::<S>))
}

#[derive(OpenApi)]
#[openapi(
    paths(acts_one, acts_cancel, acts_not_sent, acts_done),
    tags((name = "acts", description = "What Singularr asked a service to do: each act as it was sent and settled"))
)]
struct ActsDoc;

/// The acts routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    ActsDoc::openapi()
}
