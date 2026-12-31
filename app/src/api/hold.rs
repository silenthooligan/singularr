//! The hold after a restore (`core::hold`, backup part B2, #313): its view for the Resume page
//! and the owner's resume. Both routes are the owner's alone (`gates::OWNER_ONLY`); while a hold
//! is open every key is refused before any route (`auth::identify`).

use super::routes::ApiJson;
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::AppResult;
use crate::core::hold::{self, Resumed};
use crate::core::http::Problem;
use crate::core::schema::ProblemDoc;
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::{OpenApi, ToSchema};

/// What waits for the resume, counted when asked.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct HoldWaiting {
    /// Acts written and not sent: they go after the resume.
    acts: i64,
    /// Notifications written and not sent.
    notifications: i64,
    /// Processing runs queued and not started.
    runs: i64,
    /// API keys not revoked. While held each one is refused.
    keys: i64,
}

/// The hold as the Resume page shows it. `held` false: nothing waits on a resume.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct HoldView {
    held: bool,
    /// When the hold was set: the first start after the restore.
    since: Option<DateTime<Utc>>,
    /// When the backup the restore loaded was taken. A resume sends it back.
    backup_taken_at: Option<DateTime<Utc>>,
    /// The SHA-256 of that backup's dump, in hex.
    backup_sha256: Option<String>,
    waiting: HoldWaiting,
}

/// A resume: the backup's time as the Resume page showed it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResumeBody {
    backup_taken_at: DateTime<Utc>,
}

async fn view_of(pool: &PgPool) -> AppResult<HoldView> {
    let open = hold::held(pool).await?;
    let (acts, notifications, runs, keys): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM acts WHERE state = 'pending'),
                (SELECT count(*) FROM notification_deliveries
                 WHERE state IN ('pending', 'replay_pending') AND NOT test)
                    + (SELECT count(*) FROM notification_held),
                (SELECT count(*) FROM processing_runs WHERE controller AND state = 'queued'),
                (SELECT count(*) FROM api_keys WHERE revoked_at IS NULL)",
    )
    .fetch_one(pool)
    .await?;
    Ok(HoldView {
        held: open.is_some(),
        since: open.as_ref().map(|h| h.set_at),
        backup_taken_at: open.as_ref().map(|h| h.backup_taken_at),
        backup_sha256: open.map(|h| h.backup_sha256),
        waiting: HoldWaiting {
            acts,
            notifications,
            runs,
            keys,
        },
    })
}

fn answer(view: HoldView) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response()
}

/// The hold after a restore: whether one is open, the backup it names, and what waits for the
/// owner's resume. While held nothing is sent outward and every API key is refused.
#[utoipa::path(get, path = "/api/v1/hold", tag = "system",
    responses((status = 200, body = HoldView), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 409, description = "A key while held (`singularr.held`)", body = ProblemDoc)))]
async fn hold_view(State(state): State<AppState>) -> AppResult<Response> {
    Ok(answer(view_of(&state.pool).await?))
}

/// End the hold after a restore: the owner, signed in, with the backup's time as the Resume page
/// showed it. The acts and notifications that waited then go by their usual rules, and the keys
/// work again; the journal records `workspace_resumed`. Another time than the open hold's is
/// refused (409 `singularr.conflict`) and changes nothing. With no hold open the answer is 200 and
/// nothing changes.
#[utoipa::path(post, path = "/api/v1/hold/resume", tag = "system", request_body = ResumeBody,
    responses((status = 200, body = HoldView), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 409, description = "Another backup's time (`singularr.conflict`), or a key while held (`singularr.held`)", body = ProblemDoc)))]
async fn hold_resume(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<ResumeBody>,
) -> AppResult<Response> {
    caller.owner_only("The hold after a restore and its resume")?;
    let done = hold::resume(
        &state.pool,
        &state.journal,
        &caller.actor(),
        body.backup_taken_at,
    )
    .await?;
    match done {
        Resumed::Ended(_) | Resumed::NotHeld => Ok(answer(view_of(&state.pool).await?)),
        Resumed::Stale(_) => {
            let mut p = Problem::new(StatusCode::CONFLICT, "singularr.conflict", "Not resumed");
            p.detail = Some(
                "The hold names another backup than the page showed. Reload the Resume page."
                    .to_string(),
            );
            Ok(p.into_response())
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/hold", get(hold_view))
        .route("/hold/resume", post(hold_resume))
}

#[derive(OpenApi)]
#[openapi(
    paths(hold_view, hold_resume),
    components(schemas(HoldView, HoldWaiting, ResumeBody))
)]
struct HoldApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    HoldApi::openapi()
}
