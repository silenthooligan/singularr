//! The configuration routes: the settings the server describes, with their values and their
//! sources, and saving them; and the panels of the Settings page (integrations, libraries,
//! people, jobs, the system) in the shapes of `api::panels`. `routes::router` merges them with
//! one line and `routes::openapi` merges their document.
//!
//! Every route needs a caller (the layer in `routes::router`). Saving the installation's settings
//! needs the owner or a key whose `settings` grant covers Singularr's `settings`; a person's own
//! values (their appearance) need a person who signs in; what Singularr may do with an
//! integration (`read`, or `act`) is changed by the owner or a key whose `settings` grant covers
//! Singularr's `access` (`api::gates`), but writing into a library (the placement worker's
//! `place`) is switched on by the owner alone. Nothing here writes to an engine: saves go to
//! Singularr's own tables, each with a journal event.

use super::panels::{
    self, CacheView, CheckEntry, IntegrationDetail, IntegrationPanel, IntegrationPanels,
    IntegrationPatch, IntegrationTest, JobsPanel, LibraryFacts, LibraryPanels, PeoplePanel,
    PersonView, ServiceView, Started, SystemLinks, SystemPaths, SystemView, check,
    integration_name, integration_panel, libraries_panel, provider_panel, schedule_view,
};
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::catalog::folders;
use crate::catalog::store as catalog_store;
use crate::core::auth::{self, Caller};
use crate::core::checks::{self, Check};
use crate::core::config::{Integration, IntegrationType};
use crate::core::db;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, EventQuery, Need, Paging};
use crate::core::outbound::Access;
use crate::core::runtime;
use crate::core::schema::ProblemDoc;
use crate::core::store as core_store;
use crate::core::units;
use crate::engines::Protocol;
use crate::engines::access::{AccessError, AccessState};
use crate::engines::service::integration_view;
use crate::engines::store as engine_store;
use crate::settings::PatchError;
use crate::settings::model::{
    FieldView, OptionView, SettingsPatch, SettingsRefused, SettingsSaved, SettingsView,
};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::Utc;
use serde_json::json;
use singularr_sdk::indexers::IndexerInventory;
use singularr_sdk::manifest::{Kind, Manifest};
use utoipa::OpenApi;

type ApiResult<T> = Result<Json<T>, AppError>;

/// The installation's value in force of a setting, for any route that shows it:
/// `setting(&state, "general.name")`. `null` for a secret or an unknown key.
pub fn setting(state: &AppState, key: &str) -> serde_json::Value {
    state.settings.value(key)
}

/// Every setting: the sections of the Settings page, their groups and fields, each field with
/// its type, its value in force, its default, where the value comes from (`default`,
/// `environment` with the variable, `file` with the instance file, `saved`) and whether it can
/// be saved here. A secret is never sent: it says only whether it is set. Values each person sets
/// for themselves (`scope: user`) are the caller's own, with the installation's next to them.
#[utoipa::path(get, path = "/api/v1/settings", tag = "settings",
    responses((status = 200, body = SettingsView), (status = 401, body = ProblemDoc)))]
async fn settings_view(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<SettingsView>, AppError> {
    read_pins(&state).await;
    Ok(Json(state.settings.fresh_view(&state.pool, &caller).await?))
}

/// The settings show what the flows folder's controller file pins as it was last read
/// (`processing::setup`): read the folder first, again only when one of its files changed, so a
/// view and a save know what the file names.
async fn read_pins(state: &AppState) {
    if state.config.flows_path.is_some() {
        crate::processing::flows::setup(state.config.flows_path.as_deref(), &state.settings, false)
            .await;
    }
}

/// Save settings: `{"values": {"general.name": "Home"}}`. `null` takes a saved value away.
/// With `"scope": "user"` the values are the caller's own (appearance). All or nothing: a value
/// that is refused stores none, and the answer is 422 with the reason per key. Every change is a
/// `setting_changed` event; it takes effect at once unless `restart` says otherwise.
#[utoipa::path(patch, path = "/api/v1/settings", tag = "settings", request_body = SettingsPatch,
    responses((status = 200, body = SettingsSaved), (status = 422, description = "Nothing was saved: why, by key", body = SettingsRefused),
        (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn settings_patch(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(patch): ApiJson<SettingsPatch>,
) -> Result<Response, AppError> {
    read_pins(&state).await;
    let saved = match state
        .settings
        .patch(&state.pool, &state.journal, &caller, &patch)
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
    // The portal links the owner to the workspace's address from its own table.
    if saved.saved.iter().any(|k| k == "general.url") {
        let rules = &state.requests.rules;
        crate::requests::store::write_face_settings(
            &state.pool,
            i32::try_from(rules.max_seasons).unwrap_or(i32::MAX),
            &rules.gated_sites(),
            state.settings.text("general.url").as_deref(),
        )
        .await?;
    }
    // The policy's source puts the policy file or the saved model in force at once.
    if saved
        .saved
        .iter()
        .any(|k| k == crate::policy::saved::SOURCE)
    {
        super::profiles::apply_source(&state).await?;
    }
    // The flows' source puts the flows folder in force at once: its changed flows are recorded.
    if saved
        .saved
        .iter()
        .any(|k| k == crate::processing::flows::SOURCE)
    {
        super::processing_flows::apply_source(&state).await?;
    }
    // The location database's download, turned on or off: its job runs now.
    if saved
        .saved
        .iter()
        .any(|k| k == crate::plays::locations::DOWNLOAD)
    {
        crate::plays::locations::wake(&state.pool).await;
    }
    // The guide catalog's download, turned on or off: its job runs now.
    if saved.saved.iter().any(|k| k == crate::guides::DOWNLOAD)
        && let Err(e) = crate::guides::pass::wake(&state.pool).await
    {
        tracing::warn!(error = %e, "the guide catalog's job was not asked for");
    }
    // The histories' interval: their schedules take it now. The setting is saved either way: a
    // schedule that does not take it takes it at the next start.
    if saved
        .saved
        .iter()
        .any(|k| k == crate::plays::model::HISTORY_EVERY)
        && let Err(e) =
            crate::lifecycle::jobs::retime_plays(&state.pool, &state.settings, &state.engines).await
    {
        tracing::warn!(error = %e, "the plays' schedules did not take the saved interval: the next start applies it");
    }
    // Addresses turned off: the kept ones go now, not at the next housekeeping (which never
    // runs with the sync off).
    if saved
        .saved
        .iter()
        .any(|k| k == crate::plays::model::KEEP_ADDRESSES)
        && !crate::plays::service::keep_addresses(&state.settings)
    {
        crate::plays::store::forget_addresses(&state.pool).await?;
    }
    Ok(Json(saved).into_response())
}

// The panels ---------------------------------------------------------------------------------------

/// A problem document for a request that conflicts with how things are now.
pub(super) fn conflict_of(title: &str, why: &str) -> Response {
    let mut p = crate::core::http::Problem::new(StatusCode::CONFLICT, "singularr.conflict", title);
    p.detail = Some(why.to_string());
    p.into_response()
}

/// A problem document for a request that cannot start anything now.
fn conflict(why: &str) -> Response {
    conflict_of("Not started", why)
}

/// Every integration's panel, the configured ones in the configuration's order, then the
/// metadata providers.
async fn integration_panels(state: &AppState) -> AppResult<Vec<IntegrationPanel>> {
    crate::engines::service::refresh_panel_access(
        &state.pool,
        &state.config,
        &state.engines.access,
    )
    .await?;
    let rows = engine_store::list(&state.pool).await?;
    // An integration's jobs: its schedules in the job runtime, by id.
    let mut ids: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (of, key) in crate::lifecycle::jobs::integration_keys(&state.config, &state.engines) {
        if crate::lifecycle::jobs::listed(&key).is_some() {
            ids.entry(of).or_default().push(key);
        }
    }
    for keys in ids.values_mut() {
        keys.sort();
    }
    let mut out: Vec<IntegrationPanel> = state
        .config
        .integrations
        .iter()
        .map(|i| {
            let row = rows.iter().find(|r| r.engine == i.id);
            integration_panel(
                i,
                integration_view(i, row, &state.engines.access.of(&i.id)),
                row,
                &checks::recent().of(&i.id),
                ids.get(&i.id).cloned().unwrap_or_default(),
                state.config.bootstrap.instance_path.as_deref(),
            )
        })
        .collect();
    if let Some(listed) = crate::engines::access::placement(&state.config) {
        let mut panel = panels::placement_panel(
            &state.engines.access.of(&listed.id),
            state.config.placement_socket.as_deref().unwrap_or_default(),
        );
        // Listed by a ping now, 2 s at most as a Test: the worker answers or it does not,
        // whatever the last Test said.
        let started = std::time::Instant::now();
        let pinged = crate::import::place::ping(state.config.placement_socket.as_deref()).await;
        panel.last_check = Some(Utc::now());
        panel.latency_ms = i32::try_from(started.elapsed().as_millis()).ok();
        if let Err(why) = pinged {
            panel.state = "down".to_string();
            panel.detail = why;
        }
        out.push(panel);
    }
    for p in state.metadata.list() {
        if matches!(p.id.as_str(), "tmdb" | "tvdb") && state.config.integration(&p.id).is_none() {
            let mut panel =
                provider_panel(&p.id, &p.name, p.configured, p.needs.as_deref(), &p.host);
            let checks = checks::recent().of(&p.id);
            if let Some(last) = checks.first() {
                panel.last_check = Some(last.at);
                panel.latency_ms = i32::try_from(last.ms).ok();
            }
            panel.latency = checks
                .iter()
                .rev()
                .filter_map(|c| i32::try_from(c.ms).ok())
                .collect();
            out.push(panel);
        }
    }
    Ok(out)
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
async fn integrations(State(state): State<AppState>) -> ApiResult<IntegrationPanels> {
    let management_path = state
        .settings
        .text("general.managementPath")
        .unwrap_or_else(|| state.config.management_path.to_owned());
    Ok(Json(IntegrationPanels {
        editable: false,
        file: state.config.bootstrap.instance_path.clone(),
        groups: panels::groups_on(&management_path),
        types: panels::kinds(),
        integrations: integration_panels(&state).await?,
        placement_worker: state.engines.placement_socket.is_some(),
        native_import: panels::NATIVE_IMPORT,
    }))
}

/// A field of an integration's own configuration: read-only, with its source.
fn own_field(id: &str, name: &str, label: &str, kind: &str, part: &str) -> FieldView {
    FieldView {
        key: format!("integrations.{id}.{name}"),
        label: label.to_string(),
        kind: kind.to_string(),
        value: None,
        default: None,
        set: None,
        source: "default".to_string(),
        env: None,
        file: None,
        editable: false,
        restart: true,
        scope: crate::settings::INSTANCE.to_string(),
        help: String::new(),
        withheld: false,
        options: None,
        columns: None,
        min: None,
        max: None,
        step: None,
        unit: None,
        instance: None,
        part: Some(part.to_string()),
        placeholder: None,
    }
}

/// Which kind a Test of an integration of this type asks: the main one of a type that is read.
/// `None`: the type is listed and not read.
pub fn test_route(m: &Manifest) -> Option<Kind> {
    m.kinds.first().copied().filter(|_| m.read())
}

/// An integration's configuration as fields: its name, address and secret (set or not) where
/// they are set, and how often it is read.
fn integration_fields(state: &AppState, caller: &Caller, i: &Integration) -> Vec<FieldView> {
    let from_file = i.source == "instance file";
    let saved = i.source == "saved";
    let file = state
        .config
        .bootstrap
        .instance_path
        .clone()
        .filter(|_| from_file);
    let fixed = |mut f: FieldView, set_here: bool, env: Option<String>| {
        if set_here {
            f.source = if from_file { "file" } else { i.source }.to_string();
            f.env = if i.source == "environment" { env } else { None };
            f.file = file.clone();
            f.restart = !saved;
        }
        f
    };
    let mut name = own_field(&i.id, "name", "Name", "text", "connection");
    name.value = Some(json!(i.name));
    name.default = Some(json!(i.kind.label()));
    let named = from_file || i.name != i.kind.label();
    let name_var = format!(
        "{}_NAME",
        i.url_var.strip_suffix("_URL").unwrap_or(&i.url_var)
    );
    let mut address = own_field(&i.id, "address", "Address", "url", "connection");
    address.value = Some(json!(panels::integration_address(i)));
    address.help = "As reached from the server".to_string();
    address.placeholder = panels::kinds()
        .into_iter()
        .find(|k| k.kind == i.kind.as_str())
        .and_then(|k| k.fields.into_iter().find(|f| f.key == "address"))
        .and_then(|f| f.placeholder);
    let mut secret = own_field(
        &i.id,
        panels::secret_key(i.kind),
        panels::secret_label(i.kind),
        "secret",
        "connection",
    );
    secret.set = Some(i.secret.is_some());
    secret.env = (!saved).then(|| i.secret_var.clone());
    secret.source = if i.secret.is_some() {
        if saved { "saved" } else { "environment" }
    } else {
        "default"
    }
    .to_string();
    secret.restart = !saved;
    secret.help = if saved {
        "Stored in this workspace. The token is write-only.".into()
    } else {
        format!("Read from {} in the environment", i.secret_var)
    };
    let mut out = vec![
        fixed(name, named, (!from_file).then_some(name_var)),
        fixed(address, i.url.is_some(), Some(i.url_var.clone())),
    ];
    out.push(secret);
    if i.kind.takes_user() {
        let mut user = own_field(&i.id, "username", "Username", "text", "connection");
        user.value = Some(json!(i.user));
        user.help = "Empty for no sign-in".to_string();
        let user_var = format!(
            "{}_USER",
            i.url_var.strip_suffix("_URL").unwrap_or(&i.url_var)
        );
        out.insert(2, fixed(user, i.user.is_some(), Some(user_var)));
    }
    // A download client's completed downloads, as the workspace sees them: where a Native import
    // reads from. The environment names the folder, for the owner and keys with the settings
    // grant.
    if i.kind.manifest().group == singularr_sdk::manifest::Group::Downloads {
        let folder = &state.config.native_storage.downloads;
        let mut f = own_field(
            &i.id,
            "downloadsFolder",
            "Completed downloads folder",
            "path",
            "connection",
        );
        // Nothing names it when the variable is unset: there is no default.
        f.source = if folder.is_some() {
            "environment"
        } else {
            "unset"
        }
        .to_string();
        f.env = Some("SINGULARR_NATIVE_DOWNLOAD_ROOT".to_string());
        f.help = "As the workspace sees it".to_string();
        if caller.allows(Need::read(Area::Settings)) {
            f.value = Some(json!(folder));
        } else {
            f.withheld = true;
            f.value = Some(serde_json::Value::Null);
        }
        out.push(f);
    }
    // How often it is read: its passes, the main one first, with the setting that holds each
    // interval.
    for pass in i.kind.manifest().passes {
        if let Some(mut f) = state.settings.field(pass.setting, caller) {
            f.key = format!("integrations.{}.{}", i.id, pass.field);
            f.label = pass.label.to_string();
            f.part = Some("schedule".to_string());
            out.push(f);
        }
    }
    // What Singularr may do with it, for a type that has an action.
    let access = state.engines.access.of(&i.id);
    if !access.actions.is_empty() {
        out.push(access_field(
            &i.id,
            &access,
            caller.allows(Need::change(Area::Settings, "access")),
        ));
    }
    out
}

/// What Singularr may do with an integration, as a field of its own part (`access`): `read` or
/// `act`, with where the value comes from and what fixes it. It is saved with
/// `PATCH /api/v1/integrations/{id}`, not with the settings route: by the owner, or a key whose
/// grant covers Singularr's `access` (`may`).
fn access_field(id: &str, access: &AccessState, may: bool) -> FieldView {
    let mut f = own_field(id, "access", "Access", "select", "access");
    f.value = Some(json!(access.access.as_str()));
    f.default = Some(json!(Access::Read.as_str()));
    f.source = access.source.to_string();
    f.env = access.env.clone();
    f.file = access.file.clone();
    f.editable = may && access.editable();
    f.restart = false;
    f.options = Some(
        [(Access::Read, "Read-only"), (Access::Act, "Write access")]
            .into_iter()
            .map(|(value, label)| OptionView {
                value: value.as_str().to_string(),
                label: label.to_string(),
            })
            .collect(),
    );
    let actions: Vec<&str> = access.actions.iter().map(|a| a.label).collect();
    f.help = format!("Write access allows: {}", actions.join("; "));
    f
}

/// One integration: its panel, its configuration as fields (each with its source; the secret
/// only as set or not; how often it is read; what Singularr may do with it, for a type that has
/// an action) and its recent checks, newest first.
#[utoipa::path(get, path = "/api/v1/integrations/{id}", tag = "system", params(("id" = String, Path, description = "The integration's id")),
    responses((status = 200, body = IntegrationDetail), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn integration_one(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<IntegrationDetail> {
    Ok(Json(integration_detail(&state, &caller, &id).await?))
}

/// The configured indexers, their movie and episode capabilities, and current readiness.
#[utoipa::path(get, path = "/api/v1/integrations/{id}/indexers", tag = "system", params(("id" = String, Path)),
    responses((status = 200, body = IndexerInventory), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc), (status = 400, body = ProblemDoc)))]
async fn integration_indexers(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<IndexerInventory> {
    if !state
        .config
        .integration(&id)
        .is_some_and(|i| i.kind == IntegrationType::Prowlarr)
    {
        return Err(AppError::not_found(
            "There is no indexer connector with this ID.",
        ));
    }
    let source = state
        .engines
        .indexers
        .iter()
        .find(|s| s.id() == id)
        .ok_or_else(|| AppError::bad_request("Configure the indexer address and API key first."))?;
    source
        .inventory()
        .await
        .map(Json)
        .map_err(|error| AppError::Upstream(indexer_failure(&error).into()))
}

fn indexer_failure(error: &singularr_sdk::kinds::EngineError) -> &'static str {
    use singularr_sdk::{error::OutboundError, kinds::EngineError};
    match error {
        EngineError::Outbound(OutboundError::Status {
            status: 401 | 403, ..
        }) => "Prowlarr refused the API key.",
        EngineError::Decode { .. } => "Prowlarr returned an unreadable indexer inventory.",
        _ => "The Prowlarr indexer inventory is unavailable.",
    }
}

/// One integration's record: what `GET /api/v1/integrations/{id}` answers.
async fn integration_detail(
    state: &AppState,
    caller: &Caller,
    id: &str,
) -> AppResult<IntegrationDetail> {
    let panel = integration_panels(state)
        .await?
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| AppError::not_found(format!("There is no integration `{id}`.")))?;
    let settings = match state.config.integration(id) {
        Some(i) => integration_fields(state, caller, i),
        // The placement worker: its socket, from its variable.
        None if id == crate::engines::access::PLACEMENT => {
            let mut f = own_field(id, "socket", "Socket", "text", "connection");
            f.set = Some(true);
            f.env = panel.env.clone();
            f.source = "environment".to_string();
            f.help = "Read from the environment".to_string();
            vec![f]
        }
        None => {
            // A metadata provider: its key, from its variable.
            let mut f = own_field(
                id,
                if id == "tmdb" { "token" } else { "key" },
                if id == "tmdb" {
                    "Read access token"
                } else {
                    "API key"
                },
                "secret",
                "connection",
            );
            f.set = Some(panel.configured);
            f.env = panel.env.clone();
            f.source = if panel.configured {
                "environment"
            } else {
                "default"
            }
            .to_string();
            f.help = "Read from the environment".to_string();
            vec![f]
        }
    };
    // The checks this process made, then the journal's changes between up and down from
    // before them.
    let mut log: Vec<CheckEntry> = checks::recent()
        .of(id)
        .into_iter()
        .map(|c| CheckEntry {
            at: c.at,
            state: if c.ok { "ok" } else { "down" }.to_string(),
            detail: c.detail,
            via: c.via,
            ms: Some(c.ms),
        })
        .collect();
    let oldest = log.last().map(|c| c.at);
    let (changes, _) = core_store::list_events(
        &state.pool,
        &EventQuery {
            kind: Some("engine_up,engine_down".to_string()),
            subject_type: Some("engine".to_string()),
            subject_id: Some(id.to_string()),
            ..EventQuery::default()
        },
        Paging::new(None, Some(20)),
    )
    .await?;
    log.extend(
        changes
            .into_iter()
            .filter(|e| oldest.is_none_or(|o| e.at < o))
            .map(|e| CheckEntry {
                at: e.at,
                state: if e.kind == "engine_up" { "ok" } else { "down" }.to_string(),
                detail: if e.kind == "engine_up" {
                    "Online".to_string()
                } else {
                    e.body["error"].as_str().unwrap_or("Offline").to_string()
                },
                via: "journal".to_string(),
                ms: None,
            }),
    );
    log.truncate(30);
    Ok(IntegrationDetail {
        integration: panel,
        settings,
        log,
    })
}

/// Choose the actions Singularr may take on this integration.
/// Only an owner may enable `place` or the actions reserved for requests, imports and recordings.
/// Each of `request`, `import-edit`, `delete-file`, `mark-failed`, `export-recording` and
/// `replace-recording` requires an explicit entry in `actions`.
/// A blanket `act` leaves them unchanged. A blanket `read` revokes every action.
/// Changes take effect immediately and each creates an `integration_access_changed` event.
/// Unknown actions return 400. Fixed configuration returns 409 with its source.
#[utoipa::path(patch, path = "/api/v1/integrations/{id}", tag = "system", request_body = IntegrationPatch,
    params(("id" = String, Path, description = "The integration's id")),
    responses((status = 200, body = IntegrationDetail), (status = 400, body = ProblemDoc),
        (status = 403, description = "A key whose `settings` grant does not cover Singularr's `access`, or a key that would enable an owner-only action", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "The environment or the instance file fixes it", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn integration_patch(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(patch): ApiJson<IntegrationPatch>,
) -> Result<Response, AppError> {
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
    let worker = crate::engines::access::placement(&state.config).is_some_and(|w| w.id == id);
    if state.config.integration(&id).is_none() && !worker {
        // A metadata provider is listed with the integrations: it is asked for records and
        // nothing else.
        let provider = state
            .metadata
            .list()
            .into_iter()
            .find(|p| p.id == id && matches!(p.id.as_str(), "tmdb" | "tvdb"));
        return Err(match provider {
            Some(p) => AppError::bad_request(format!("{} is read-only.", p.name)),
            None => missing(),
        });
    }
    if let Asked::Each(each) = &asked
        && each.iter().any(|(action, access)| {
            *access == Access::Act && crate::engines::access::requires_named_grant(action)
        })
        && caller
            .owner_only("Request, import and recording actions")
            .is_err()
    {
        return Err(AppError::Forbidden(
            "Only the owner may enable request, import and recording actions.".to_owned(),
        ));
    }
    // A key can still turn off placement.
    let place_on = match &asked {
        Asked::All(access) => *access == Access::Act,
        Asked::Each(each) => each.iter().any(|(action, access)| {
            action == crate::engines::access::PLACE && *access == Access::Act
        }),
    };
    if worker && place_on && caller.owner_only("Writing into a library").is_err() {
        return Err(AppError::Forbidden(
            "Writing into a library is the owner's to switch on: a key cannot set `place` to `act`."
                .to_string(),
        ));
    }
    let book = &state.engines.access;
    let actor = caller.actor();
    let set = match asked {
        Asked::All(access) => book
            .set(&state.pool, &state.journal, &actor, &id, access)
            .await
            .map(|_| ()),
        Asked::Each(each) => book
            .set_actions(&state.pool, &state.journal, &actor, &id, &each)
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
            return Ok(conflict_of("Set in configuration", &e.to_string()));
        }
        Err(AccessError::Db(e)) => return Err(AppError::Db(e)),
    }
    Ok(Json(integration_detail(&state, &caller, &id).await?).into_response())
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
async fn integration_test(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<IntegrationTest> {
    let refused = |detail: &str| {
        Json(IntegrationTest {
            ok: false,
            ms: 0,
            version: None,
            detail: detail.to_string(),
        })
    };
    if (id == "plex"
        || state
            .config
            .integration(&id)
            .is_some_and(|i| i.kind == IntegrationType::Plex))
        && !state.plex_is_current().await?
    {
        return Ok(refused(
            "The saved Plex connection is unavailable or still being applied.",
        ));
    }
    let started = std::time::Instant::now();
    let outcome: Result<(Option<String>, String), String> = match state.config.integration(&id) {
        Some(i) => {
            if let Some(why) = i.missing() {
                return Ok(refused(&format!("Not configured: {why}")));
            }
            let label = i.kind.label();
            match test_route(i.kind.manifest()) {
                Some(Kind::Manager) => match state.engines.arr(&id) {
                    Some(engine) => engine
                        .status()
                        .await
                        .map(|info| {
                            let app = info.app.clone().unwrap_or_else(|| label.to_string());
                            let detail = match &info.version {
                                Some(v) => format!("{app} {v}"),
                                None => app,
                            };
                            (info.version, detail)
                        })
                        .map_err(|e| e.to_string()),
                    None => Err("Not configured".to_string()),
                },
                Some(Kind::DownloadClient) => match state.engines.download_client(&id) {
                    Some(client) => client
                        .downloads()
                        .await
                        .map(|listed| {
                            let n = listed.len() as i64;
                            let words = match client.protocol() {
                                Protocol::Torrent => units::counted(n, "torrent", "torrents"),
                                Protocol::Usenet => units::counted(n, "download", "downloads"),
                            };
                            (None, words)
                        })
                        .map_err(|e| e.to_string()),
                    None => Err("Not configured".to_string()),
                },
                Some(Kind::RequestSource) => {
                    match state.engines.request_sites.iter().find(|s| s.id() == id) {
                        Some(site) => site
                            .status()
                            .await
                            .map(|info| {
                                let detail = match &info.version {
                                    Some(v) => format!("{label} {v}"),
                                    None => label.to_string(),
                                };
                                (info.version, detail)
                            })
                            .map_err(|e| e.to_string()),
                        None => Err("Only the first request source is used".to_string()),
                    }
                }
                Some(Kind::MediaServer) => match state.engines.media_server_of(&id) {
                    Some(server) => server
                        .identity()
                        .await
                        .map(|s| (s.version, s.name))
                        .map_err(|e| e.to_string()),
                    None => Err("Not read: first of its type only".to_string()),
                },
                Some(Kind::Processor) => match state.engines.processor(&id) {
                    Some(processor) => processor
                        .status()
                        .await
                        .map(|s| {
                            let detail = match &s.version {
                                Some(v) => format!("{label} {v}: {}", s.detail),
                                None => format!("{label}: {}", s.detail),
                            };
                            (s.version, detail)
                        })
                        .map_err(|e| e.to_string()),
                    None => Err("Not configured".to_string()),
                },
                Some(Kind::Indexer) => match state.engines.indexers.iter().find(|s| s.id() == id) {
                    Some(source) => source
                        .inventory()
                        .await
                        .map(|v| {
                            (
                                None,
                                units::counted(v.indexers.len() as i64, "indexer", "indexers"),
                            )
                        })
                        .map_err(|e| indexer_failure(&e).to_owned()),
                    None => Err("Not configured".into()),
                },
                Some(Kind::PlayHistory) => match &state.engines.play_history {
                    Some(history) if history.id() == id => history
                        .status()
                        .await
                        .map(|info| {
                            let detail = match &info.version {
                                Some(v) => format!("{label} {v}"),
                                None => label.to_string(),
                            };
                            (info.version, detail)
                        })
                        .map_err(|e| e.to_string()),
                    _ => Err(format!("Only the first {label} is used")),
                },
                // A type that is listed and not read, and a kind no type of this version fills.
                _ => {
                    return Ok(refused("Not supported"));
                }
            }
        }
        None if id == "tmdb" => {
            if !state
                .metadata
                .list()
                .iter()
                .any(|p| p.id == "tmdb" && p.configured)
            {
                return Ok(refused("Not configured: SINGULARR_TMDB_TOKEN is not set"));
            }
            state
                .metadata
                .tmdb
                .get_json("/configuration")
                .await
                .map(|_| (None, "TMDB".to_string()))
                .map_err(|e| e.to_string())
        }
        None if id == "tvdb" => {
            return Ok(refused("Not tested"));
        }
        // The placement worker: a ping on its socket, which reads and writes nothing.
        None if crate::engines::access::placement(&state.config).is_some_and(|w| w.id == id) => {
            crate::import::place::ping(state.config.placement_socket.as_deref())
                .await
                .map(|()| (None, "Placement worker".to_string()))
        }
        None => {
            return Err(AppError::not_found(format!(
                "There is no integration `{id}`."
            )));
        }
    };
    let ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    let (ok, version, detail) = match outcome {
        Ok((version, detail)) => (true, version, detail),
        // A failed call in short: the way-out error names a host, a status or a path. It goes
        // to the log.
        Err(why) => {
            tracing::warn!(integration = %id, error = %why, "an integration's test failed");
            let short = crate::core::outbound::short_reason(&why).map(str::to_string);
            (false, None, short.unwrap_or(why))
        }
    };
    checks::recent().record(
        &id,
        Check {
            at: Utc::now(),
            ok,
            via: "test".to_string(),
            ms,
            detail: detail.clone(),
        },
    );
    Ok(Json(IntegrationTest {
        ok,
        ms,
        version,
        detail,
    }))
}

/// Read an integration now: every job that reads it is woken. A job of the library, like a folder
/// scan: it asks the integration more.
#[utoipa::path(post, path = "/api/v1/integrations/{id}/sync", tag = "system", params(("id" = String, Path, description = "The integration's id")),
    responses((status = 202, body = Started), (status = 404, body = ProblemDoc), (status = 409, description = "Nothing to start: the sync is off, nothing reads it, or its jobs are running", body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn integration_sync(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    if state.config.integration(&id).is_none() {
        return Err(AppError::not_found(format!(
            "There is no integration `{id}`."
        )));
    }
    // The passes of an integration are schedules of the job runtime.
    let scheduled: Vec<String> =
        crate::lifecycle::jobs::integration_keys(&state.config, &state.engines)
            .into_iter()
            .filter(|(of, _)| *of == id)
            .map(|(_, key)| key)
            .collect();
    if scheduled.is_empty() {
        return Ok(conflict(if state.config.sync.enabled {
            "No job reads this integration."
        } else {
            "Integration sync is off (SINGULARR_SYNC_ENABLED)."
        }));
    }
    let mut started: Vec<String> = Vec::new();
    for key in scheduled {
        if runtime::run_now(&state.pool, &key).await? == runtime::RunNow::Started {
            started.push(key);
        }
    }
    if started.is_empty() {
        return Ok(conflict(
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

/// The libraries: the media servers' sections with what each section's manager holds (titles,
/// files, size, the profiles the policy gives it), the servers' music, a manager's own library
/// that no section stands for, and the owner's libraries with their folders (what a music, home
/// video or other video library's folders hold, and their last scan); the mount each kind takes
/// its folders from.
#[utoipa::path(get, path = "/api/v1/libraries", tag = "catalog",
    responses((status = 200, body = LibraryPanels), (status = 401, body = ProblemDoc)))]
async fn libraries(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<LibraryPanels> {
    let (rows, configurations) = crate::catalog::configuration::presentation(&state.pool).await?;
    let holdings = catalog_store::library_holdings(&state.pool).await?;
    let albums = crate::music::store::server_albums(&state.pool).await?;
    let music = (!albums.is_empty()).then(|| {
        (
            albums.len() as i64,
            albums.iter().map(|a| a.tracks).sum::<i64>(),
            albums.iter().map(|a| a.size_bytes).sum::<i64>(),
        )
    });
    let last_ok = engine_store::list(&state.pool)
        .await?
        .into_iter()
        .filter_map(|r| r.last_ok_at.map(|at| (r.engine, at)))
        .collect();
    let mut libraries = libraries_panel(
        &rows,
        &LibraryFacts {
            holdings: &holdings,
            policy: &state.policy.current().policy,
            albums: music,
            last_ok: &last_ok,
        },
    );
    for library in &mut libraries {
        if let Some(section) = configurations.get(&library.id) {
            library.can_configure = caller.allows(Need::change(Area::Library, "configuration"));
            library.management = Some(section.mode);
            library.configured = section.revision > 0;
            library.sidebar_hidden = !section.visible;
            if let Some(profile) = &section.profile {
                library.profile = Some(profile.clone());
                if section.mode == crate::catalog::configuration::Mode::Native {
                    library.profiles = vec![profile.clone()];
                }
            }
        }
    }
    for library in libraries.iter_mut().filter(|l| l.kind == "movie") {
        library.scan_folders = folders::scanned_in(&state.config, &library.roots);
    }
    let can_create = caller.allows(Need::change(Area::Library, "configuration"));
    let music_totals = crate::music::store::library_totals(&state.pool).await?;
    let recordings = crate::homemovies::store::library_totals(&state.pool).await?;
    let scans = folders::scans(&state.pool).await?;
    for record in crate::catalog::defined::active(&state.pool).await? {
        if let Some(source) = &record.section_library {
            libraries.retain(|row| row.id != *source);
        }
        let d = record.definition;
        let c = d.choices;
        let roots: Vec<String> = d
            .destinations
            .iter()
            .map(|p| folders::folder_path(&p.root, &p.relative))
            .collect();
        let scan = folders::reads_folders(&d.kind)
            .then(|| scans.iter().find(|s| s.library_id == record.id))
            .flatten();
        let (titles, albums, tracks, size) = match d.kind.as_str() {
            "music" => {
                let t = music_totals.get(&record.id).copied().unwrap_or_default();
                (t.albums, Some(t.albums), Some(t.tracks), Some(t.size_bytes))
            }
            "homevideo" | "video" => {
                let (n, bytes) = recordings.get(&record.id).copied().unwrap_or((0, 0));
                (n, None, None, Some(bytes))
            }
            _ => (record.titles, None, None, None),
        };
        libraries.push(super::panels::LibraryPanel {
            whole_section_scan: can_create
                && c.mode == crate::catalog::configuration::Mode::Native
                && matches!(d.kind.as_str(), "movie" | "show")
                && d.plex_source.is_some()
                && d.destinations.iter().any(|dest| dest.plex_folder.is_none()),
            owner_defined: true,
            can_configure: can_create,
            configured: true,
            sidebar_hidden: !c.visible,
            management: Some(c.mode),
            id: record.id,
            name: c.display_name.unwrap_or_default(),
            manager: c.manager,
            profiles: c.profile.clone().into_iter().collect(),
            profile: c.profile,
            scan_folders: if d.kind == "movie" {
                folders::scanned_in(&state.config, &roots)
            } else {
                Vec::new()
            },
            kind: d.kind,
            roots,
            locations: vec![],
            plex_key: record.section_key,
            titles: Some(titles),
            have: albums.or(size.map(|_| titles)),
            episodes: None,
            albums,
            tracks,
            size,
            scanned: scan.map(|s| s.last_scan_at),
            scan_error: scan.filter(|s| !s.ok).and_then(|s| s.error.clone()),
            scan_refused: scan.and_then(|s| s.refusal()),
        });
    }
    Ok(Json(LibraryPanels {
        can_create,
        total: libraries.len() as i64,
        libraries,
        // The mounts name folders of the container: the owner's and the settings grant's, as the
        // Native mounts were as settings.
        mounts: if caller.allows(Need::read(Area::Settings)) {
            folders::mounts(&state.config)
        } else {
            Vec::new()
        },
    }))
}

/// Who signs in: the owner (by address, to the owner and keys with the `settings` grant), the
/// people the server is shared with (their Seerr accounts, with their requests and their last
/// sign-in on the portal), and, to the owner alone, the programs with API keys and their grants;
/// the roles and their permissions, as data.
#[utoipa::path(get, path = "/api/v1/people", tag = "system",
    responses((status = 200, body = PeoplePanel), (status = 401, body = ProblemDoc)))]
async fn people(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<PeoplePanel> {
    let may_see = caller.allows(Need::read(Area::Settings));
    let blank = |id: String, name: String, kind: &str, source: &str| PersonView {
        id,
        name,
        kind: kind.to_string(),
        role: None,
        sign_in: None,
        last_seen: None,
        last_request: None,
        requests: None,
        limits: None,
        season_gate: None,
        auto_approve: None,
        target: None,
        since: None,
        grants: None,
        source: source.to_string(),
    };
    let mut people: Vec<PersonView> = state
        .config
        .bootstrap
        .owner_emails
        .split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .enumerate()
        .map(|(n, address)| {
            let (id, name) = if may_see {
                (format!("user:{address}"), address.to_string())
            } else {
                (format!("owner-{}", n + 1), "Owner".to_string())
            };
            PersonView {
                role: Some("owner".to_string()),
                sign_in: Some("proxy".to_string()),
                ..blank(id, name, "person", "configuration")
            }
        })
        .collect();
    let rules = &state.requests.rules;
    if !state.config.seerr.is_empty() {
        for a in crate::requests::store::accounts(&state.pool, crate::engines::seerr::SITE).await? {
            let member = !a.is_owner;
            people.push(PersonView {
                role: Some(if member { "member" } else { "owner" }.to_string()),
                sign_in: a.plex_id.map(|_| "plex".to_string()),
                last_seen: a.last_sign_in,
                last_request: a.last_request,
                requests: Some(a.requests),
                season_gate: (member && rules.season_gate)
                    .then(|| i64::try_from(rules.max_seasons).unwrap_or(i64::MAX)),
                target: Some("HD".to_string()),
                ..blank(
                    format!("seerr-{}", a.seerr_user_id),
                    a.display_name,
                    "person",
                    "seerr",
                )
            });
        }
    }
    // The keys are the owner's alone: listed to the owner, to no key.
    let keys = if caller.owner_only("API keys").is_ok() {
        auth::list_keys(&state.pool).await?
    } else {
        Vec::new()
    };
    for k in keys.into_iter().filter(|k| k.revoked_at.is_none()) {
        people.push(PersonView {
            sign_in: Some("key".to_string()),
            last_seen: k.last_used,
            since: Some(k.created_at),
            grants: Some(k.grants),
            ..blank(format!("key-{}", k.id), k.name, "program", "keys")
        });
    }
    Ok(Json(PeoplePanel {
        people,
        roles: panels::roles(),
        permissions: panels::permissions(),
    }))
}

/// Every job this process lists from the job runtime's tables: the reads of each integration,
/// the plays, the folder scans and the processing rules. Each with how often it runs, its last
/// run, the result, how long it took, its runs since this start and when it runs next. And what
/// Singularr keeps to answer faster.
#[utoipa::path(get, path = "/api/v1/jobs", tag = "system",
    responses((status = 200, body = JobsPanel), (status = 401, body = ProblemDoc)))]
async fn jobs_list(State(state): State<AppState>) -> ApiResult<JobsPanel> {
    let mut cache = Vec::new();
    if let Some((entries, size)) =
        crate::settings::store::table_facts(&state.pool, "metadata_cache").await?
    {
        cache.push(CacheView {
            id: "metadata".to_string(),
            label: "Metadata".to_string(),
            entries,
            size,
            detail: format!(
                "Records {} d, lists and searches {} d",
                crate::metadata::records::RECORD_TTL,
                crate::metadata::records::LIST_TTL
            ),
        });
    }
    if let Some((entries, size)) =
        crate::settings::store::table_facts(&state.pool, "request_media").await?
    {
        cache.push(CacheView {
            id: "lookups".to_string(),
            label: "Title lookups".to_string(),
            entries,
            size,
            detail: "Request titles from Seerr".to_string(),
        });
    }
    cache.push(CacheView {
        id: "images".to_string(),
        label: "Artwork".to_string(),
        entries: 0,
        size: 0,
        detail: "Not cached".to_string(),
    });
    let mut views = Vec::new();
    let listed = crate::lifecycle::jobs::listed_keys(&state.config, &state.engines);
    let keys: Vec<&str> = listed.iter().map(String::as_str).collect();
    for s in runtime::states(&state.pool, state.settings.started(), &keys).await? {
        if let Some(pass) = crate::lifecycle::jobs::listed(&s.key) {
            // A media server's sessions read no pass of the server: their label names it all the
            // same.
            let sessions = (pass == crate::plays::service::SESSIONS)
                .then(|| s.key.rsplit_once(':').map(|(server, _)| server))
                .flatten();
            let of = s
                .integration
                .as_deref()
                .or(sessions)
                .map(|id| integration_name(&state.config, id))
                .unwrap_or_default();
            views.push(schedule_view(&s, pass, &of));
        }
    }
    views.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Json(JobsPanel {
        jobs: views,
        cache,
        sync_enabled: state.config.sync.enabled,
        since: state.settings.started(),
    }))
}

/// Run a job now: its schedule queues a run at once, then keeps its interval.
#[utoipa::path(post, path = "/api/v1/jobs/{id}/run", tag = "system", params(("id" = String, Path, description = "The job's id: radarr:titles, folder:music")),
    responses((status = 202, body = Started), (status = 404, body = ProblemDoc), (status = 409, description = "It is running now", body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn job_run(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let none = || AppError::not_found(format!("There is no job `{id}`."));
    if crate::lifecycle::jobs::listed(&id).is_none() {
        return Err(none());
    }
    let started = match runtime::run_now(&state.pool, &id).await? {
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
        conflict("The job is already running.")
    })
}

/// This build and this process: version, build, when it started, the mode; the platform
/// services (database, search, cache, artwork) with what each runs on; what `singularrd doctor`
/// checks, as data, from what the process knows (it asks no integration); paths and links.
#[utoipa::path(get, path = "/api/v1/system", tag = "system",
    responses((status = 200, body = SystemView), (status = 401, body = ProblemDoc)))]
async fn system(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<SystemView> {
    let config = &state.config;
    let asked = std::time::Instant::now();
    let answered = core_store::ping(&state.pool).await;
    let ping_ms = asked.elapsed().as_millis();
    let facts = crate::settings::store::database_facts(&state.pool).await;
    let in_use = (state.pool.size() as usize).saturating_sub(state.pool.num_idle());
    let database = ServiceView {
        id: "database".to_string(),
        label: "Database".to_string(),
        provider: "postgresql".to_string(),
        choices: vec![panels::choice(
            "postgresql",
            "PostgreSQL",
            "PostgreSQL 16 or later (DATABASE_URL)",
        )],
        state: if facts.is_ok() { "ok" } else { "down" }.to_string(),
        detail: match &facts {
            Ok((version, bytes)) => format!(
                "PostgreSQL {version}, {}, {in_use} of {} connections",
                units::size(*bytes),
                config.bootstrap.db_max_connections
            ),
            Err(e) => format!("No answer: {e}"),
        },
    };
    let cache_bytes = crate::settings::store::table_facts(&state.pool, "metadata_cache")
        .await?
        .map(|(_, bytes)| bytes)
        .unwrap_or(0);
    // The search service says itself which provider answers, how much it holds and whether a
    // configured Meilisearch is failing (the built-in search answers then).
    let (provider, search_state, search_detail) = match state.search.status().await {
        Ok(s) => {
            let detail = s
                .detail
                .clone()
                .unwrap_or_else(|| match s.provider.as_str() {
                    "meilisearch" => format!("Meilisearch, {} entries", units::count(s.documents)),
                    _ if s.typo_tolerant => format!(
                        "Built in, {} entries, typo tolerant",
                        units::count(s.documents)
                    ),
                    _ => format!("Built in, {} entries", units::count(s.documents)),
                });
            (s.provider, s.state, detail)
        }
        Err(_) => (
            "postgresql".to_string(),
            "warn".to_string(),
            "Status unavailable".to_string(),
        ),
    };
    let services = vec![
        database,
        ServiceView {
            id: "search".to_string(),
            label: "Search".to_string(),
            provider,
            choices: vec![
                panels::choice("postgresql", "Built in", "None"),
                panels::choice(
                    "meilisearch",
                    "Meilisearch",
                    "Meilisearch address and API key",
                ),
            ],
            state: search_state,
            detail: search_detail,
        },
        ServiceView {
            id: "cache".to_string(),
            label: "Cache".to_string(),
            provider: "postgresql".to_string(),
            choices: vec![panels::choice("postgresql", "Database", "None")],
            state: "ok".to_string(),
            detail: format!("Database, {}", units::size(cache_bytes)),
        },
        ServiceView {
            id: "artwork".to_string(),
            label: "Artwork".to_string(),
            provider: "hotlink".to_string(),
            choices: vec![panels::choice("hotlink", "Provider image hosts", "None")],
            state: "ok".to_string(),
            detail: "Provider image hosts; music artwork from the media server".to_string(),
        },
    ];

    let mut checks = vec![match &answered {
        Ok(()) => check("database", "Database", "ok", format!("{ping_ms} ms")),
        Err(e) => check("database", "Database", "down", e.to_string()),
    }];
    checks.push(match db::pending_migrations(&state.pool).await {
        Ok(p) if p.is_empty() => check("migrations", "Migrations", "ok", "All applied"),
        Ok(p) => check(
            "migrations",
            "Migrations",
            "warn",
            format!("{} pending: {}", p.len(), p.join(", ")),
        ),
        Err(e) => check("migrations", "Migrations", "down", e.to_string()),
    });
    let policy = state.policy.current();
    checks.push(match &policy.source {
        crate::policy::PolicySource::File(path) => check(
            "policy",
            "Policy",
            "ok",
            format!("{} {}, {path}", policy.policy.name, policy.policy.version),
        ),
        crate::policy::PolicySource::Saved(version) => check(
            "policy",
            "Policy",
            "ok",
            format!("Saved, version {version}"),
        ),
        crate::policy::PolicySource::Builtin => check(
            "policy",
            "Policy",
            "warn",
            format!("{} missing, built-in policy in use", config.policy_path),
        ),
    });
    checks.push(match crate::policy::load_editions(&config.editions_path) {
        Ok((_, None)) => check(
            "editions",
            "Edition list",
            "ok",
            config.editions_path.clone(),
        ),
        Ok((_, Some(_))) => check(
            "editions",
            "Edition list",
            "warn",
            format!("{} missing, built-in list in use", config.editions_path),
        ),
        Err(e) => check("editions", "Edition list", "down", e.to_string()),
    });
    let web = state
        .settings
        .text("system.webDir")
        .unwrap_or_else(|| "/app/web".to_string());
    checks.push(if std::path::Path::new(&web).join("index.html").is_file() {
        check("web", "Web client", "ok", web.clone())
    } else {
        check(
            "web",
            "Web client",
            "warn",
            format!("{web} has no index.html"),
        )
    });
    let integrations = integration_panels(&state).await?;
    // The processing services have a check each, below: one that is silent leaves files as
    // they were imported, and that is said by name.
    let asked_ones: Vec<&IntegrationPanel> = integrations
        .iter()
        .filter(|p| {
            p.configured && p.group != "metadata" && p.group != "processing" && !p.reads.is_empty()
        })
        .collect();
    let not_ok: Vec<String> = asked_ones
        .iter()
        .filter(|p| p.state != "ok")
        .map(|p| format!("{}: {}", p.name, p.detail))
        .collect();
    checks.push(check(
        "integrations",
        "Integrations",
        panels::worst(asked_ones.iter().map(|p| p.state.as_str())),
        if asked_ones.is_empty() {
            "None configured".to_string()
        } else if not_ok.is_empty() {
            format!("{} healthy", asked_ones.len())
        } else {
            not_ok.join("; ")
        },
    ));
    checks.extend(
        integrations
            .iter()
            .filter(|p| p.configured && p.group == "processing")
            .map(|p| {
                check(
                    &format!("processing-{}", p.id),
                    "Processing service",
                    &p.state,
                    format!("{}: {}", p.name, p.detail),
                )
            }),
    );
    // The folders Singularr reads: each folder of a music, home video or other video library,
    // then the movie scan's folders.
    let mut read: Vec<(String, String, String)> = Vec::new();
    for library in folders::active(&state.pool, &folders::FOLDER_KINDS).await? {
        for (n, root) in library.folders.iter().enumerate() {
            read.push((
                format!("folder-{}-{n}", library.id),
                library.name.clone(),
                root.clone(),
            ));
        }
    }
    read.extend(config.movie_folders.roots.iter().enumerate().map(|(n, r)| {
        (
            format!("folder-movie-folder-{n}"),
            "Movie scan folder".to_string(),
            r.clone(),
        )
    }));
    for (id, label, root) in read {
        let label = label.as_str();
        checks.push(match std::fs::read_dir(&root) {
            Ok(entries) => check(
                &id,
                label,
                "ok",
                format!(
                    "{root}, {}",
                    units::counted(entries.count() as i64, "entry", "entries")
                ),
            ),
            Err(e) => check(&id, label, "warn", format!("{root} unreadable: {e}")),
        });
    }
    checks.extend(panels::config_checks_with(
        config,
        crate::settings::path_warning(&state.settings),
    ));
    let backup_history = if caller.owner_only("Backup history").is_ok() && answered.is_ok() {
        crate::backup::history(&state.pool).await.ok()
    } else {
        None
    };
    Ok(Json(SystemView {
        backup_history,
        version: env!("CARGO_PKG_VERSION").to_string(),
        build: env!("SINGULARR_BUILD_ID").to_string(),
        started: state.settings.started(),
        mode: state.engines.access.mode().to_string(),
        services,
        checks,
        paths: SystemPaths {
            web,
            policy: config.policy_path.clone(),
            editions: config.editions_path.clone(),
            instance: config.bootstrap.instance_path.clone(),
        },
        links: SystemLinks {
            reference: "/api/docs".to_string(),
            openapi: "/api/v1/openapi.json".to_string(),
        },
    }))
}

/// The configuration routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/settings", get(settings_view).patch(settings_patch))
        .route("/integrations", get(integrations))
        .route(
            "/integrations/{id}",
            get(integration_one).patch(integration_patch),
        )
        .route("/integrations/{id}/indexers", get(integration_indexers))
        .route("/integrations/{id}/test", post(integration_test))
        .route("/integrations/{id}/sync", post(integration_sync))
        .route(
            "/libraries",
            get(libraries).post(super::defined_libraries::create_library),
        )
        .route(
            "/libraries/options",
            get(super::defined_libraries::library_editor_options),
        )
        .route(
            "/libraries/folders",
            get(super::defined_libraries::library_folders),
        )
        .route(
            "/libraries/{id}",
            get(super::defined_libraries::read_defined_library)
                .patch(super::defined_libraries::update_defined_library)
                .delete(super::defined_libraries::archive_library),
        )
        .route(
            "/libraries/{id}/configuration",
            get(super::library_configuration::read).patch(super::library_configuration::update),
        )
        .route(
            "/libraries/{id}/apply-scan",
            post(super::defined_libraries::apply_scan),
        )
        .route("/people", get(people))
        .route("/jobs", get(jobs_list))
        .route("/jobs/{id}/run", post(job_run))
        .route("/system", get(system))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        settings_view, settings_patch, integrations, integration_one, integration_patch,
        integration_test, integration_indexers, integration_sync, libraries, super::defined_libraries::create_library, super::defined_libraries::read_defined_library, super::defined_libraries::update_defined_library, super::defined_libraries::archive_library, super::defined_libraries::apply_scan, super::defined_libraries::library_editor_options, super::defined_libraries::library_folders, super::library_configuration::read, super::library_configuration::update, people, jobs_list, job_run, system
    ),
    tags((name = "settings", description = "Every setting with its value and its source, and saving them"))
)]
struct ConfigDoc;

/// The configuration routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    ConfigDoc::openapi()
}

#[cfg(test)]
mod tests {
    /// The Test of an integration asks the main kind of its type, as its manifest states it: a
    /// new type needs no other edit. A type that is listed and not read is not asked.
    #[test]
    fn the_test_asks_the_kind_a_manifest_states() {
        use super::{Kind, Manifest, test_route};
        use crate::engines::manifests::{PLEX, PROWLARR, TAUTULLI, tests::SAMPLE};
        assert_eq!(test_route(&SAMPLE), Some(Kind::PlayHistory));
        assert_eq!(test_route(&TAUTULLI), Some(Kind::PlayHistory));
        assert_eq!(test_route(&PLEX), Some(Kind::MediaServer));
        assert_eq!(test_route(&PROWLARR), Some(Kind::Indexer));
        let unread = Manifest {
            reads: &[],
            passes: &[],
            ..SAMPLE
        };
        assert_eq!(test_route(&unread), None);
    }

    #[test]
    fn the_openapi_document_lists_the_configuration_routes() {
        let doc = serde_json::to_value(super::super::routes::openapi()).unwrap();
        let paths = doc["paths"].as_object().unwrap();
        for (path, method) in [
            ("/api/v1/settings", "get"),
            ("/api/v1/settings", "patch"),
            ("/api/v1/integrations", "get"),
            ("/api/v1/integrations/{id}", "get"),
            ("/api/v1/integrations/{id}", "patch"),
            ("/api/v1/integrations/{id}/test", "post"),
            ("/api/v1/integrations/{id}/sync", "post"),
            ("/api/v1/libraries", "get"),
            ("/api/v1/people", "get"),
            ("/api/v1/jobs", "get"),
            ("/api/v1/jobs/{id}/run", "post"),
            ("/api/v1/system", "get"),
        ] {
            assert!(
                paths.get(path).and_then(|p| p.get(method)).is_some(),
                "{method} {path} is missing from the OpenAPI document"
            );
        }
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        for name in [
            "SettingsView",
            "FieldView",
            "SettingsPatch",
            "SettingsSaved",
            "SettingsRefused",
            "IntegrationPanels",
            "IntegrationDetail",
            "IntegrationPatch",
            "LibraryPanels",
            "PeoplePanel",
            "JobsPanel",
            "SystemView",
        ] {
            assert!(schemas.contains_key(name), "schema {name} is missing");
        }
    }
}
