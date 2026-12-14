//! The owner's installation-wide first-run state. The Native path walks `path`, `server`,
//! `downloads`, `indexers`, `libraries`, `people` and `review`; the Connected path has
//! `integrations` (its managers) in place of `downloads` and `indexers`. The server keeps the
//! step the client names: the order is the client's.
use super::routes::ApiJson;
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::event;
use crate::core::schema::ProblemDoc;
use crate::settings::{
    INSTANCE, PatchError,
    model::{SettingsPatch, SettingsRefused},
};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::{OpenApi, ToSchema};

const MANAGEMENT_PATH: &str = "general.managementPath";

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "setup_step", rename_all = "lowercase")]
enum SetupStep {
    Path,
    Server,
    /// The Native path's download client.
    Downloads,
    /// The Native path's indexers.
    Indexers,
    /// The Connected path's managers and the services beside them.
    Integrations,
    Libraries,
    People,
    Review,
    Complete,
}

#[derive(Serialize, ToSchema)]
struct SetupState {
    step: SetupStep,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SetupChange {
    /// Step last observed by the client.
    from: SetupStep,
    /// Requested destination. Completion is terminal.
    step: SetupStep,
    /// Optional native or connected choice, accepted only on departure from the path step.
    #[serde(default, deserialize_with = "present_string")]
    #[schema(nullable = false)]
    management_path: Option<String>,
}

// Omission means keep the configured value. A supplied field must be a string; JSON null
// cannot silently reset the setting or turn an explicit submission into an omitted choice.
fn present_string<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    String::deserialize(value).map(Some)
}

/// Read the installation's current setup step.
#[utoipa::path(get, path = "/api/v1/setup", tag = "settings", responses(
    (status = 200, body = SetupState), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
async fn read_setup(State(state): State<AppState>) -> AppResult<Json<SetupState>> {
    let step = sqlx::query_scalar("SELECT step FROM setup_state WHERE singleton")
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(SetupState { step }))
}

/// Advance or revisit setup. A stale change returns the current state. Replaying a change
/// that already reached its destination succeeds.
#[utoipa::path(patch, path = "/api/v1/setup", tag = "settings", request_body = SetupChange, responses(
    (status = 200, body = SetupState), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
    (status = 403, body = ProblemDoc), (status = 409, description = "Current setup state", body = SetupState),
    (status = 422, description = "Management path was refused", body = SettingsRefused)))]
async fn change_setup(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(change): ApiJson<SetupChange>,
) -> AppResult<Response> {
    let choice = change.management_path.as_deref().map(str::trim);
    let leaving_path = change.from == SetupStep::Path && change.step != SetupStep::Path;
    if choice.is_some() && !leaving_path {
        return refused(BTreeMap::from([(
            MANAGEMENT_PATH.to_string(),
            "Choose the management path only when leaving the path step".to_string(),
        )]));
    }

    // Both ordinary settings and setup take the settings save guard before the journal lock.
    // A prepared value is neither stored nor published until the setup compare succeeds.
    let prepared = if let Some(value) = choice {
        let patch = SettingsPatch {
            scope: Some(INSTANCE.into()),
            values: BTreeMap::from([(MANAGEMENT_PATH.into(), serde_json::json!(value))]),
        };
        Some(state.settings.prepare_patch(&caller, &patch).await)
    } else {
        None
    };
    let mut tx = state.journal.begin(&state.pool).await?;
    let (current,previous,previous_choice):(SetupStep,Option<SetupStep>,Option<String>)=
        sqlx::query_as("SELECT step,previous_step,previous_management_path FROM setup_state WHERE singleton FOR UPDATE")
            .fetch_one(tx.conn()).await?;
    let response = |status, step| (status, Json(SetupState { step })).into_response();
    if current == change.step {
        let replay = !leaving_path
            || (previous == Some(change.from) && previous_choice.as_deref() == choice);
        return Ok(response(
            if replay {
                StatusCode::OK
            } else {
                StatusCode::CONFLICT
            },
            current,
        ));
    }
    if current != change.from || current == SetupStep::Complete {
        return Ok(response(StatusCode::CONFLICT, current));
    }
    let prepared = match prepared.transpose() {
        Ok(value) => value,
        Err(e) => return patch_error(e),
    };
    sqlx::query("UPDATE setup_state SET step=$1,previous_step=$2,previous_management_path=$3 WHERE singleton")
        .bind(change.step).bind(current).bind(choice).execute(tx.conn()).await?;
    let mut receipt = serde_json::json!({"from":current,"step":change.step});
    if let Some(path) = choice {
        receipt["managementPath"] = serde_json::json!(path);
    }
    tx.append_one(event(
        "setup_step_changed",
        "installation",
        "setup",
        &caller.actor(),
        receipt,
    ))
    .await?;
    if let Some(patch) = prepared {
        if let Err(e) = patch.commit(tx).await {
            return patch_error(e);
        }
    } else {
        tx.commit().await?;
    }
    Ok(response(StatusCode::OK, change.step))
}

fn refused(errors: BTreeMap<String, String>) -> AppResult<Response> {
    Ok((
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(SettingsRefused { errors }),
    )
        .into_response())
}

fn patch_error(error: PatchError) -> AppResult<Response> {
    match error {
        PatchError::Refused(errors) => refused(errors),
        PatchError::Forbidden(reason) => Err(AppError::Forbidden(reason)),
        PatchError::Db(e) => Err(AppError::Db(e)),
    }
}

/// Relative to the authenticated /api/v1 router.
pub fn router() -> Router<AppState> {
    Router::new().route("/setup", get(read_setup).patch(change_setup))
}

#[derive(OpenApi)]
#[openapi(
    paths(read_setup, change_setup),
    components(schemas(SetupStep, SetupState, SetupChange))
)]
struct SetupApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    SetupApi::openapi()
}
