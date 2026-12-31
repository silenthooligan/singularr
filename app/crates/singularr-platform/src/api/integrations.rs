//! The integrations and system report under /api/v1. The host describes its connections,
//! access targets and diagnostics. The platform checks grants, saves access and wakes jobs.

use super::{ApiResult, PlatformState, administration::Started};
use crate::access::{AccessBook, AccessError, requires_named_grant};
use crate::auth::Caller;
use crate::error::{AppError, AppResult};
use crate::http::{ApiJson, ApiPath, Problem, ProblemDoc};
use crate::model::{Area, Need};
use crate::outbound::Access;
use crate::runtime;
use crate::settings::model::FieldView;
use async_trait::async_trait;
use axum::extract::{FromRef, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use singularr_api::ActionView;
use singularr_sdk::indexers::IndexerInventory;
use std::collections::BTreeMap;
use utoipa::OpenApi;

/// The host identifies any action that enables writing into a library.
pub enum AccessTarget {
    Integration,
    Placement { action: &'static str },
}

/// The configured connections, checks and schedules for this installation.
#[async_trait]
pub trait Integrations: Clone + Send + Sync + 'static {
    async fn panels(&self) -> AppResult<IntegrationPanels>;
    async fn detail(&self, caller: &Caller, id: &str) -> AppResult<IntegrationDetail>;
    async fn indexers(&self, id: &str) -> AppResult<IndexerInventory>;
    async fn test_integration(&self, id: &str) -> AppResult<IntegrationTest>;
    fn access_target(&self, id: &str) -> AppResult<AccessTarget>;
    fn access_book(&self) -> &AccessBook;
    fn schedules(&self, id: &str) -> AppResult<Vec<String>>;
    fn sync_enabled(&self) -> bool;
    async fn system_report(&self, include_backup: bool) -> AppResult<SystemView>;
}

/// One integration, as the Settings page lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationPanel {
    pub id: String,
    /// `plex`, `radarr`, `sonarr`, the download clients `qbittorrent`,
    /// `transmission`, `deluge`, `sabnzbd` and `nzbget`, `prowlarr`, `jackett`, `tdarr`, `hush`,
    /// `seerr`, `tautulli`, and the metadata providers `tmdb`, `tvdb`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The group of its type: `server`, `managers`, `downloads`, `indexers`, `processing`,
    /// `requests`, `metadata`.
    pub group: String,
    pub name: String,
    pub role: String,
    /// `ok`, `warn` or `down`.
    pub state: String,
    pub detail: String,
    pub version: Option<String>,
    /// Its address, without credentials.
    pub address: Option<String>,
    /// `environment` (the environment form) or `file` (the instance file).
    pub source: String,
    /// With `environment`: the variable that sets it.
    pub env: Option<String>,
    /// With `file`: the instance file.
    pub file: Option<String>,
    /// Always false in this version: integrations are configuration.
    pub editable: bool,
    /// Its address and (where its type needs one) its secret are set, so it is asked.
    pub configured: bool,
    /// The last contact: a pass of its jobs or a test.
    pub last_check: Option<DateTime<Utc>>,
    /// The last pass that succeeded.
    pub last_sync: Option<DateTime<Utc>>,
    pub latency_ms: Option<i32>,
    /// The last round trips, oldest first.
    pub latency: Vec<i32>,
    /// What its passes counted: `{"titles": 4470, "queue": 3}`.
    #[schema(value_type = Object)]
    pub counts: Value,
    /// What Singularr reads from it, in words.
    pub reads: Vec<String>,
    /// What Singularr can change in it, in words: the labels of `actions`. It changes nothing
    /// while `access` is `read`.
    pub writes: Vec<String>,
    /// Why its last call failed.
    pub error: Option<String>,
    /// The ids of the jobs that read it (`GET /api/v1/jobs`).
    pub jobs: Vec<String>,
    /// What Singularr may do with it: `read`, or `act` (read it and do what `actions` lists).
    /// The owner changes it with `PATCH /api/v1/integrations/{id}`.
    pub access: String,
    /// Where `access` comes from, in the words of a setting's source: `default`,
    /// `environment`, `file` or `saved`. The environment and the file fix it; the variable or
    /// the file is named by the field `integrations.<id>.access` of the integration's own
    /// record.
    pub access_source: String,
    /// What Singularr can do to an integration of this type beyond reading it. Empty: it can
    /// only be read.
    pub actions: Vec<ActionView>,
}

/// A group of integration types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct IntegrationGroup {
    pub id: String,
    pub label: String,
    pub description: String,
    /// Singularr fills this role itself: `managers` while the management path is `native`
    /// (`general.managementPath`). False for every role an integration fills.
    pub native: bool,
}

/// A field an integration of a type has: what an instance file entry or the environment form
/// gives it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TypeField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub placeholder: Option<String>,
    pub help: String,
    /// `connection` or `schedule`.
    pub part: String,
}

/// A type of integration this version knows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationKind {
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub group: String,
    pub description: String,
    /// How many of the type this version reads; absent for no limit.
    pub max: Option<u32>,
    /// This version reads it. A type it only lists says false.
    pub available: bool,
    pub reads: Vec<String>,
    /// What Singularr can change in an integration of the type once its access is `act`, in
    /// words.
    pub writes: Vec<String>,
    pub fields: Vec<TypeField>,
    /// A configured integration of this type selects the Connected management path: a
    /// manager (`IntegrationType::external_manager`).
    pub selects_connected: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationPanels {
    /// Always false in this version: integrations are added in the environment or the instance
    /// file.
    pub editable: bool,
    /// The instance file, when one is read.
    pub file: Option<String>,
    pub groups: Vec<IntegrationGroup>,
    pub types: Vec<IntegrationKind>,
    pub integrations: Vec<IntegrationPanel>,
    /// The library placement worker is configured (`SINGULARR_PLACEMENT_SOCKET`): the one
    /// writer of library files, which the import of a Native library needs. Configured, not
    /// asked: the doctor checks that it answers.
    pub placement_worker: bool,
    /// Singularr imports completed downloads into Native libraries itself: false in this
    /// version, where a completed download stays in the download client. The pages say what
    /// fills Import from it.
    pub native_import: bool,
}

/// One check of an integration: a pass of one of its jobs, a test, or a change between up and
/// down from the journal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CheckEntry {
    pub at: DateTime<Utc>,
    /// `ok` or `down`.
    pub state: String,
    pub detail: String,
    /// What was asked: a job's pass (`titles`), `test`, or `journal`.
    pub via: String,
    pub ms: Option<i64>,
}

/// `GET /api/v1/integrations/{id}`: the integration, its fields and its recent checks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct IntegrationDetail {
    #[serde(flatten)]
    pub integration: IntegrationPanel,
    /// Its configuration as settings fields (`integrations.<id>.address`, the secret only as
    /// set or not, how often it is read), each with its source and its `part`.
    pub settings: Vec<FieldView>,
    /// Recent checks, newest first.
    pub log: Vec<CheckEntry>,
}

/// `PATCH /api/v1/integrations/{id}`: what Singularr may do with the integration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationPatch {
    /// Use `read` to revoke all actions. Use `act` to allow actions except
    /// `request`, `import-edit`, `delete-file` and `mark-failed`, which keep
    /// their current permissions. Only the owner can enable them by name.
    #[serde(default)]
    #[schema(value_type = Option<AccessWord>)]
    pub access: Option<String>,
    /// Action by action: `{"grab": "act", "remove": "read"}`. The actions it leaves out keep
    /// their access.
    #[serde(default)]
    #[schema(value_type = Option<BTreeMap<String, AccessWord>>)]
    pub actions: Option<BTreeMap<String, String>>,
}

/// What Singularr may do with an action: `read` (it is not done) or `act`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AccessWord {
    Read,
    Act,
}

/// `POST /api/v1/integrations/{id}/test`: one read-only call now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct IntegrationTest {
    pub ok: bool,
    /// How long it took.
    pub ms: i64,
    pub version: Option<String>,
    pub detail: String,
}

/// Recent host-local results for the owner. Never expose the stored manifest,
/// folder, digest or diagnostic text through this view.
#[derive(
    Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, utoipa::ToSchema, sqlx::FromRow,
)]
#[serde(rename_all = "camelCase")]
pub struct BackupHistory {
    pub made_at: Option<DateTime<Utc>>,
    pub failed_at: Option<DateTime<Utc>>,
    pub verified_at: Option<DateTime<Utc>>,
    pub verified_backup_at: Option<DateTime<Utc>>,
    pub check_failed_at: Option<DateTime<Utc>>,
    /// Last failed check of the newest local dump, until that dump passes.
    pub latest_check_failed_at: Option<DateTime<Utc>>,
    /// The most recent check of the newest local dump succeeded.
    pub latest_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ServiceChoice {
    pub id: String,
    pub label: String,
    /// What it needs.
    pub needs: String,
}

/// A platform service Singularr uses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ServiceView {
    /// `database`, `search`, `cache`, `artwork`.
    pub id: String,
    pub label: String,
    /// The choice in use.
    pub provider: String,
    pub choices: Vec<ServiceChoice>,
    /// `ok`, `warn` or `down`.
    pub state: String,
    pub detail: String,
}

/// One check, as `singularrd doctor` makes it, from what the process knows (no new call to an
/// integration).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CheckView {
    pub id: String,
    pub label: String,
    /// `ok`, `warn` or `down`.
    pub state: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SystemPaths {
    pub web: String,
    pub policy: String,
    pub editions: String,
    pub instance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SystemLinks {
    pub reference: String,
    pub openapi: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SystemView {
    pub version: String,
    pub build: String,
    pub started: DateTime<Utc>,
    /// `observe` while Singularr may act on no integration: it reads them and changes none of
    /// them. `act` once the access of one of them is `act`.
    pub mode: String,
    pub services: Vec<ServiceView>,
    pub checks: Vec<CheckView>,
    pub paths: SystemPaths,
    pub links: SystemLinks,
    /// Host backup and verification history. Only returned to the owner when readable.
    #[serde(rename = "backupHistory", skip_serializing_if = "Option::is_none")]
    pub backup_history: Option<BackupHistory>,
}

/// The configured integrations (and the metadata providers) with their group, their address
/// without credentials, where they are configured, their health, the last contact and sync,
/// latency, what their passes counted, what Singularr reads from each, and what it may do with
/// each (`access`: `read`, or `act` for the `actions` the type has); the integration types
/// this version knows and their groups, as data. A group Singularr fills itself says so
/// (`native`): the managers' group while the management path is `native`; a type whose
/// configuration selects the Connected path says so (`selectsConnected`). Whether the library
/// placement worker is configured (`placementWorker`), and whether Singularr imports completed
/// downloads into Native libraries itself (`nativeImport`, false in this version).
#[utoipa::path(get, path = "/api/v1/integrations", tag = "system",
    responses((status = 200, body = IntegrationPanels), (status = 401, body = ProblemDoc)))]
async fn integrations<S: Integrations>(
    _caller: Caller,
    State(state): State<S>,
) -> ApiResult<IntegrationPanels> {
    Ok(Json(state.panels().await?))
}

/// One integration: its panel, its configuration as fields (each with its source; the secret
/// only as set or not; how often it is read; what Singularr may do with it, for a type that has
/// an action) and its recent checks, newest first.
#[utoipa::path(get, path = "/api/v1/integrations/{id}", tag = "system", params(("id" = String, Path, description = "The integration's id")),
    responses((status = 200, body = IntegrationDetail), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn integration_one<S: Integrations>(
    caller: Caller,
    State(state): State<S>,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<IntegrationDetail> {
    Ok(Json(state.detail(&caller, &id).await?))
}

/// The configured indexers, their movie and episode capabilities, and current readiness.
#[utoipa::path(get, path = "/api/v1/integrations/{id}/indexers", tag = "system", params(("id" = String, Path)),
    responses((status = 200, body = IndexerInventory), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc), (status = 400, body = ProblemDoc)))]
async fn integration_indexers<S: Integrations>(
    caller: Caller,
    State(state): State<S>,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<IndexerInventory> {
    caller.may(Need::read(Area::Settings))?;
    Ok(Json(state.indexers(&id).await?))
}

/// Choose the actions Singularr may take on this integration.
/// Only an owner may enable `place` or the actions reserved for requests, imports and recordings.
/// Each of `request`, `import-edit`, `delete-file`, `mark-failed`, `replace-import`,
/// `replace-processed`, `rename-files`, `delete-files`, `move-folders`, `write-subtitles`, `download-subtitles`, `make-subtitles`,
/// `translate-subtitles`, `remove-download`, `export-recording` and `replace-recording` requires an explicit entry in `actions`.
/// A blanket `act` leaves them unchanged. A blanket `read` revokes every action.
/// Changes take effect immediately and each creates an `integration_access_changed` event.
/// Unknown actions return 400. Fixed configuration returns 409 with its source.
#[utoipa::path(patch, path = "/api/v1/integrations/{id}", tag = "system", request_body = IntegrationPatch,
    params(("id" = String, Path, description = "The integration's id")),
    responses((status = 200, body = IntegrationDetail), (status = 400, body = ProblemDoc),
        (status = 403, description = "A key whose `settings` grant does not cover Singularr's `access`, or a key that would enable an owner-only action", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "The environment or the instance file fixes it", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn integration_patch<S: Integrations>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(patch): ApiJson<IntegrationPatch>,
) -> Result<Response, AppError> {
    caller.may(Need::change(Area::Settings, "access"))?;
    let word = |text: &str| {
        Access::parse(text).ok_or_else(|| {
            AppError::bad_request(format!(
                "An access is `read` or `act`. `{}` is neither.",
                text.trim()
            ))
        })
    };
    let asked = match (&patch.access, &patch.actions) {
        (Some(all), None) => Asked::All(word(all)?),
        (None, Some(each)) if !each.is_empty() => Asked::Each(
            each.iter()
                .map(|(action, text)| Ok((action.trim().to_string(), word(text)?)))
                .collect::<Result<Vec<_>, AppError>>()?,
        ),
        _ => {
            return Err(AppError::bad_request(
                "Send either `access` for the integration or `actions` for individual permissions.",
            ));
        }
    };
    let missing = || AppError::not_found(format!("There is no integration `{id}`."));
    let target = state.access_target(&id)?;
    if let Asked::Each(each) = &asked
        && each
            .iter()
            .any(|(action, access)| *access == Access::Act && requires_named_grant(action))
        && caller
            .owner_only("Request, import and recording actions")
            .is_err()
    {
        return Err(AppError::Forbidden(
            "Only the owner may enable request, import and recording actions.".to_owned(),
        ));
    }
    // A key can still turn off placement.
    if let AccessTarget::Placement { action } = target {
        let place_on = match &asked {
            Asked::All(access) => *access == Access::Act,
            Asked::Each(each) => each
                .iter()
                .any(|(name, access)| name == action && *access == Access::Act),
        };
        if place_on && caller.owner_only("Writing into a library").is_err() {
            return Err(AppError::Forbidden(
                "Writing into a library is the owner's to switch on: a key cannot set `place` to `act`.".to_string(),
            ));
        }
    }
    let book = state.access_book();
    let actor = caller.actor();
    let set = match asked {
        Asked::All(access) => book
            .set(&platform.pool, &platform.journal, &actor, &id, access)
            .await
            .map(|_| ()),
        Asked::Each(each) => book
            .set_actions(&platform.pool, &platform.journal, &actor, &id, &each)
            .await
            .map(|_| ()),
    };
    match set {
        Ok(()) => {}
        Err(AccessError::Unknown(_)) => return Err(missing()),
        Err(e @ (AccessError::NoActions { .. } | AccessError::UnknownAction { .. })) => {
            return Err(AppError::bad_request(e.to_string()));
        }
        Err(e @ AccessError::Fixed { .. }) => {
            return Ok(conflict("Set in configuration", &e.to_string()));
        }
        Err(AccessError::Db(e)) => return Err(AppError::Db(e)),
    }
    Ok(Json(state.detail(&caller, &id).await?).into_response())
}

/// Apply the integration policy or name individual actions.
enum Asked {
    All(Access),
    Each(Vec<(String, Access)>),
}

/// One read-only call to an integration now, with the time it took: its status, its identity,
/// its list of downloads, or TMDB's configuration. The answer says why when it cannot be asked.
#[utoipa::path(post, path = "/api/v1/integrations/{id}/test", tag = "system", params(("id" = String, Path, description = "The integration's id")),
    responses((status = 200, body = IntegrationTest), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn integration_test<S: Integrations>(
    _caller: Caller,
    State(state): State<S>,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<IntegrationTest> {
    Ok(Json(state.test_integration(&id).await?))
}

/// Read an integration now: every job that reads it is woken. A job of the library, like a folder
/// scan: it asks the integration more.
#[utoipa::path(post, path = "/api/v1/integrations/{id}/sync", tag = "system", params(("id" = String, Path, description = "The integration's id")),
    responses((status = 202, body = Started), (status = 404, body = ProblemDoc), (status = 409, description = "Nothing to start: the sync is off, nothing reads it, or its jobs are running", body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn integration_sync<S: Integrations>(
    caller: Caller,
    State(state): State<S>,
    State(platform): State<PlatformState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    caller.may(Need::change(Area::Library, "jobs"))?;
    let scheduled = state.schedules(&id)?;
    if scheduled.is_empty() {
        return Ok(conflict(
            "Not started",
            if state.sync_enabled() {
                "No job reads this integration."
            } else {
                "Integration sync is off (SINGULARR_SYNC_ENABLED)."
            },
        ));
    }
    let mut started: Vec<String> = Vec::new();
    for key in scheduled {
        if runtime::run_now(&platform.pool, &key).await? == runtime::RunNow::Started {
            started.push(key);
        }
    }
    if started.is_empty() {
        return Ok(conflict(
            "Not started",
            "The jobs of this integration are already running.",
        ));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(Started {
            started: true,
            jobs: started,
        }),
    )
        .into_response())
}

/// This build and this process: version, build, when it started, the mode; the platform
/// services (database, search, cache, artwork) with what each runs on; what `singularrd doctor`
/// checks, as data, from what the process knows (it asks no integration); paths and links.
#[utoipa::path(get, path = "/api/v1/system", tag = "system",
    responses((status = 200, body = SystemView), (status = 401, body = ProblemDoc)))]
async fn system<S: Integrations>(caller: Caller, State(state): State<S>) -> ApiResult<SystemView> {
    let owner = caller.owner_only("Backup history").is_ok();
    let mut report = state.system_report(owner).await?;
    if !owner {
        report.backup_history = None;
    }
    Ok(Json(report))
}

fn conflict(title: &str, why: &str) -> Response {
    let mut problem = Problem::new(StatusCode::CONFLICT, "singularr.conflict", title);
    problem.detail = Some(why.to_string());
    problem.into_response()
}

/// Protected operations relative to /api/v1.
pub fn router<S: Integrations>() -> Router<S>
where
    PlatformState: FromRef<S>,
{
    Router::new()
        .route("/integrations", get(integrations::<S>))
        .route(
            "/integrations/{id}",
            get(integration_one::<S>).patch(integration_patch::<S>),
        )
        .route(
            "/integrations/{id}/indexers",
            get(integration_indexers::<S>),
        )
        .route("/integrations/{id}/test", post(integration_test::<S>))
        .route("/integrations/{id}/sync", post(integration_sync::<S>))
        .route("/system", get(system::<S>))
}

#[derive(OpenApi)]
#[openapi(paths(
    integrations,
    integration_one,
    integration_patch,
    integration_test,
    integration_indexers,
    integration_sync,
    system
))]
struct IntegrationDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
    IntegrationDoc::openapi()
}
