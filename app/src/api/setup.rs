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
use chrono::{DateTime, Utc};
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

/// A catalog read belongs to one instance. Queue, history and connection
/// checks never advance its timestamp. Counts can survive a failed refresh.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct ManagerRead {
    manager: String,
    library: String,
    kind: String,
    enabled: bool,
    pending: bool,
    ok: Option<bool>,
    attempted_at: Option<DateTime<Utc>>,
    last_titles_at: Option<DateTime<Utc>>,
    failed_shows: i64,
    titles: i64,
    unmatched: i64,
    unmapped: i64,
    profiles: Vec<String>,
    #[sqlx(skip)]
    mappings: BTreeMap<String, Option<String>>,
    roots: Vec<String>,
}

/// The owner's Connected catalog preview. Reading the preview starts no jobs.
#[utoipa::path(get, path = "/api/v1/setup/managers", tag = "settings", responses(
    (status = 200, body = [ManagerRead]), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
async fn managers(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Json<Vec<ManagerRead>>> {
    caller.owner_only("Installation setup")?;
    let engines: Vec<_> = state.engines.arrs.iter().map(|a| a.engine()).collect();
    let ids: Vec<_> = engines.iter().map(|e| e.id.as_str()).collect();
    let libraries: Vec<_> = engines.iter().map(|e| e.library.as_str()).collect();
    let kinds: Vec<_> = engines.iter().map(|e| e.kind.as_str()).collect();
    let mut rows = sqlx::query_as::<_, ManagerRead>(
        "SELECT m.manager, m.library, m.kind, $4 AND coalesce(s.enabled, false) AS enabled,
             EXISTS (SELECT FROM jobs j WHERE j.schedule_key=s.key AND j.state IN ('queued','running')) AS pending,
             CASE WHEN s.last_run_at IS NOT NULL AND (s.failures>0 OR s.last_error IS NOT NULL)
                       AND (h.last_run_at IS NULL OR s.last_run_at>=h.last_run_at)
                  THEN false ELSE h.ok END AS ok,
             greatest(h.last_run_at, s.last_run_at) AS attempted_at, h.last_ok_at AS last_titles_at,
             coalesce((es.counts->>'shows_failed')::bigint,0) AS failed_shows,
             facts.titles, facts.unmatched, facts.unmapped, facts.profiles,
             coalesce(l.root_folders, '{}') AS roots
         FROM unnest($1::text[], $2::text[], $3::text[]) m(manager,library,kind)
         LEFT JOIN libraries l ON l.id=m.library AND coalesce(l.integration,l.id)=m.manager
         LEFT JOIN integration_health h ON h.integration=m.manager AND h.pass='titles'
         LEFT JOIN engine_state es ON es.engine=m.manager
         LEFT JOIN job_schedules s ON s.key=m.manager || ':titles' AND s.kind='manager.titles'
             AND s.integration=m.manager
         CROSS JOIN LATERAL (
             SELECT count(DISTINCT t.id) AS titles,
                 count(DISTINCT t.id) FILTER (WHERE t.tmdb_id IS NULL) AS unmatched,
                 count(DISTINCT t.id) FILTER (WHERE te.lane IS NULL) AS unmapped,
                 coalesce(array_agg(DISTINCT te.profile ORDER BY te.profile)
                     FILTER (WHERE te.profile IS NOT NULL), '{}') AS profiles
             FROM title_engines te JOIN titles t ON te.title_id=t.id
             WHERE te.engine=m.manager AND te.library_id=m.library AND t.kind=m.kind
         ) facts ORDER BY m.manager",
    )
    .bind(ids)
    .bind(libraries)
    .bind(kinds)
    .bind(state.config.sync.enabled)
    .fetch_all(&state.pool)
    .await?;
    let policy = state.policy.current();
    for row in &mut rows {
        row.mappings = row
            .profiles
            .iter()
            .map(|profile| {
                let local = policy
                    .policy
                    .lane_for_arr(&row.manager, profile)
                    .map(|lane| lane.label.clone());
                (profile.clone(), local)
            })
            .collect();
    }
    Ok(Json(rows))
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
    Router::new()
        .route("/setup", get(read_setup).patch(change_setup))
        .route("/setup/managers", get(managers))
}

#[derive(OpenApi)]
#[openapi(
    paths(read_setup, change_setup, managers),
    components(schemas(SetupStep, SetupState, SetupChange))
)]
struct SetupApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    SetupApi::openapi()
}
