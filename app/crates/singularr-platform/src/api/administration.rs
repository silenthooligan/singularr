//! Settings and jobs under `/api/v1`. The host supplies its fields, post-save work and
//! job descriptions. The platform owns the HTTP contract, caller checks and runtime access.

use super::{ApiResult, PlatformState};
use crate::auth::Caller;
use crate::error::{AppError, AppResult};
use crate::http::{ApiJson, ApiPath, Problem, ProblemDoc};
use crate::model::{Area, Need};
use crate::runtime::{self, ScheduleState};
use crate::settings::model::{SettingsPatch, SettingsRefused, SettingsSaved, SettingsView};
use crate::settings::{Described, PatchError, Settings};
use async_trait::async_trait;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::OpenApi;

/// The installation-specific parts of Settings and Jobs.
#[async_trait]
pub trait Administration: Clone + Send + Sync + 'static {
    type Config: Described;

    fn settings(&self) -> &Settings<Self::Config>;
    async fn read_pins(&self);
    async fn apply_saved(&self, saved: &SettingsSaved) -> AppResult<()>;

    fn sync_enabled(&self) -> bool;
    async fn cache(&self) -> AppResult<Vec<CacheView>>;
    fn job_keys(&self) -> Vec<String>;
    fn job_view(&self, schedule: &ScheduleState) -> Option<JobView>;
    fn listed_job(&self, key: &str) -> bool;
}

/// A run asked for: the jobs woken.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Started {
    pub started: bool,
    pub jobs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobDeadline {
    /// The report up to the time the wait ends.
    pub label: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    /// `radarr:titles`, `folder:music`.
    pub id: String,
    pub label: String,
    pub description: String,
    /// The integration it reads, when it reads one.
    pub integration: Option<String>,
    /// Seconds between runs.
    pub every: u64,
    pub last_run: Option<DateTime<Utc>>,
    /// `ok` or `failed`; absent before its first run.
    pub last_result: Option<String>,
    pub last_detail: Option<String>,
    /// A dated pause from the last run. Older clock-only reports keep their UTC text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_deadline: Option<JobDeadline>,
    /// How long the last run took, in milliseconds.
    pub took: Option<i64>,
    pub next_run: Option<DateTime<Utc>>,
    pub running: bool,
    pub can_run: bool,
    /// Runs since the process started.
    pub runs: u64,
}

/// Something Singularr keeps to answer faster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CacheView {
    pub id: String,
    pub label: String,
    /// PostgreSQL's estimate of its rows.
    pub entries: i64,
    /// Bytes on disk.
    pub size: i64,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobsPanel {
    pub jobs: Vec<JobView>,
    pub cache: Vec<CacheView>,
    /// The integrations are read (`SINGULARR_SYNC_ENABLED`); off, their jobs do not run.
    pub sync_enabled: bool,
    /// What a job knows is since this start.
    pub since: DateTime<Utc>,
}

/// Every setting: the sections of the Settings page, their groups and fields, each field with
/// its type, its value in force, its default, where the value comes from (`default`,
/// `environment` with the variable, `file` with the instance file, `saved`) and whether it can
/// be saved here. A secret is never sent: it says only whether it is set. Values each person sets
/// for themselves (`scope: user`) are the caller's own, with the installation's next to them.
#[utoipa::path(get, path = "/api/v1/settings", tag = "settings",
    responses((status = 200, body = SettingsView), (status = 401, body = ProblemDoc)))]
async fn settings_view<S: Administration>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
) -> Result<Json<SettingsView>, AppError> {
    state.read_pins().await;
    Ok(Json(
        state.settings().fresh_view(&platform.pool, &caller).await?,
    ))
}

/// Save settings: `{"values": {"general.name": "Home"}}`. `null` takes a saved value away.
/// With `"scope": "user"` the values are the caller's own (appearance). All or nothing: a value
/// that is refused stores none, and the answer is 422 with the reason per key. Every change is a
/// `setting_changed` event; it takes effect at once unless `restart` says otherwise.
#[utoipa::path(patch, path = "/api/v1/settings", tag = "settings", request_body = SettingsPatch,
    responses((status = 200, body = SettingsSaved), (status = 422, description = "Nothing was saved: why, by key", body = SettingsRefused),
        (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn settings_patch<S: Administration>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiJson(patch): ApiJson<SettingsPatch>,
) -> Result<Response, AppError> {
    caller.may(Need::change(Area::Settings, "settings"))?;
    state.read_pins().await;
    let saved = match state
        .settings()
        .patch(&platform.pool, &platform.journal, &caller, &patch)
        .await
    {
        Ok(saved) => saved,
        Err(PatchError::Forbidden(why)) => return Err(AppError::Forbidden(why)),
        Err(PatchError::Refused(errors)) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(SettingsRefused { errors }),
            )
                .into_response());
        }
        Err(PatchError::Db(e)) => return Err(AppError::Db(e)),
    };
    state.apply_saved(&saved).await?;
    Ok(Json(saved).into_response())
}

/// Every job this process lists from the job runtime's tables: the reads of each integration,
/// the plays, the folder scans and the processing rules. Each with how often it runs, its last
/// run, the result, how long it took, its runs since this start and when it runs next. And what
/// Singularr keeps to answer faster.
#[utoipa::path(get, path = "/api/v1/jobs", tag = "system",
    responses((status = 200, body = JobsPanel), (status = 401, body = ProblemDoc)))]
async fn jobs_list<S: Administration>(
    _caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
) -> ApiResult<JobsPanel> {
    let cache = state.cache().await?;
    let listed = state.job_keys();
    let keys: Vec<&str> = listed.iter().map(String::as_str).collect();
    let since = state.settings().started();
    let mut jobs: Vec<_> = runtime::states(&platform.pool, since, &keys)
        .await?
        .iter()
        .filter_map(|s| state.job_view(s))
        .collect();
    jobs.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Json(JobsPanel {
        jobs,
        cache,
        sync_enabled: state.sync_enabled(),
        since,
    }))
}

/// Run a job now: its schedule queues a run at once, then keeps its interval.
#[utoipa::path(post, path = "/api/v1/jobs/{id}/run", tag = "system", params(("id" = String, Path, description = "The job's id: radarr:titles, folder:music")),
    responses((status = 202, body = Started), (status = 404, body = ProblemDoc), (status = 409, description = "It is running now", body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn job_run<S: Administration>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    caller.may(Need::change(Area::Library, "jobs"))?;
    let none = || AppError::not_found(format!("There is no job `{id}`."));
    if !state.listed_job(&id) {
        return Err(none());
    }
    let started = match runtime::run_now(&platform.pool, &id).await? {
        runtime::RunNow::Started => true,
        runtime::RunNow::Running => false,
        runtime::RunNow::Unknown => return Err(none()),
    };
    Ok(if started {
        (
            StatusCode::ACCEPTED,
            Json(Started {
                started: true,
                jobs: vec![id],
            }),
        )
            .into_response()
    } else {
        let mut problem = Problem::new(StatusCode::CONFLICT, "singularr.conflict", "Not started");
        problem.detail = Some("The job is already running.".to_string());
        problem.into_response()
    })
}

/// Protected operations, relative to `/api/v1`. The host layers the read and grant checks.
pub fn router<S: Administration>() -> Router<S>
where
    PlatformState: FromRef<S>,
{
    Router::new()
        .route(
            "/settings",
            get(settings_view::<S>).patch(settings_patch::<S>),
        )
        .route("/jobs", get(jobs_list::<S>))
        .route("/jobs/{id}/run", post(job_run::<S>))
}

#[derive(OpenApi)]
#[openapi(
    paths(settings_view, settings_patch, jobs_list, job_run),
    tags((name = "settings", description = "Every setting with its value and its source, and saving them"))
)]
struct AdministrationDoc;

/// The routes and their schemas, merged into the host's document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    AdministrationDoc::openapi()
}
