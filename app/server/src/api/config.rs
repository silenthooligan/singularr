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
    IntegrationTest, LibraryFacts, LibraryPanels, PeoplePanel, PersonView, ServiceView,
    SystemLinks, SystemPaths, SystemView, check, integration_name, integration_panel,
    libraries_panel, provider_panel, schedule_view,
};
use super::state::AppState;
use crate::catalog::folders;
use crate::catalog::store as catalog_store;
use crate::core::auth::{self, Caller};
use crate::core::checks::{self, Check};
use crate::core::config::{Config, Integration, IntegrationType};
use crate::core::db;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, EventQuery, Need, Paging};
use crate::core::outbound::{Access, OutboundError};
use crate::core::runtime;
use crate::core::schema::ProblemDoc;
use crate::core::store as core_store;
use crate::core::units;
use crate::engines::access::{AI, AccessBook, AccessState, OPENSUBTITLES, WHISPER};
use crate::engines::service::integration_view;
use crate::engines::store as engine_store;
use crate::engines::{EngineError, Protocol};
use crate::settings::model::{FieldView, OptionView, SettingsSaved};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::Utc;
use serde_json::json;
use singularr_platform::api::administration;
use singularr_platform::api::integrations::{self, AccessTarget};
use singularr_sdk::ai::AiError;
use singularr_sdk::indexers::IndexerInventory;
use singularr_sdk::manifest::{Kind, Manifest};
use singularr_sdk::whisper::WhisperError;
use utoipa::OpenApi;

type ApiResult<T> = Result<Json<T>, AppError>;

/// The installation's value in force of a setting, for any route that shows it:
/// `setting(&state, "general.name")`. `null` for a secret or an unknown key.
pub fn setting(state: &AppState, key: &str) -> serde_json::Value {
    state.settings.value(key)
}

#[async_trait::async_trait]
impl administration::Administration for AppState {
    type Config = crate::core::config::Config;

    fn settings(&self) -> &crate::settings::Settings {
        &self.settings
    }

    /// The settings show what the flows folder's controller file pins as it was last read
    /// (`processing::setup`): read the folder first, again only when one of its files changed, so a
    /// view and a save know what the file names.
    async fn read_pins(&self) {
        if self.config.flows_path.is_some() {
            crate::processing::flows::setup(
                self.config.flows_path.as_deref(),
                &self.settings,
                false,
            )
            .await;
        }
    }

    async fn apply_saved(&self, saved: &SettingsSaved) -> AppResult<()> {
        // The portal links the owner to the workspace's address from its own table.
        if saved.saved.iter().any(|k| k == "general.url") {
            let rules = &self.requests.rules;
            crate::requests::store::write_face_settings(
                &self.pool,
                i32::try_from(rules.max_seasons).unwrap_or(i32::MAX),
                &rules.gated_sites(),
                self.settings.text("general.url").as_deref(),
            )
            .await?;
        }
        // The policy's source puts the policy file or the saved model in force at once.
        if saved
            .saved
            .iter()
            .any(|k| k == crate::policy::saved::SOURCE)
        {
            super::profiles::apply_source(self).await?;
        }
        // The flows' source puts the flows folder in force at once: its changed flows are recorded.
        if saved
            .saved
            .iter()
            .any(|k| k == crate::processing::flows::SOURCE)
        {
            super::processing_flows::apply_source(self).await?;
        }
        // The location database's download, turned on or off: its job runs now.
        if saved
            .saved
            .iter()
            .any(|k| k == crate::plays::locations::DOWNLOAD)
        {
            crate::plays::locations::wake(&self.pool).await;
        }
        // The guide catalog's download, turned on or off: its job runs now.
        if saved.saved.iter().any(|k| k == crate::guides::DOWNLOAD)
            && let Err(e) = crate::guides::pass::wake(&self.pool).await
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
                crate::lifecycle::jobs::retime_plays(&self.pool, &self.settings, &self.engines)
                    .await
        {
            tracing::warn!(error = %e, "the plays' schedules did not take the saved interval: the next start applies it");
        }
        // Addresses turned off: the kept ones go now, not at the next housekeeping (which never
        // runs with the sync off).
        if saved
            .saved
            .iter()
            .any(|k| k == crate::plays::model::KEEP_ADDRESSES)
            && !crate::plays::service::keep_addresses(&self.settings)
        {
            crate::plays::store::forget_addresses(&self.pool).await?;
        }
        Ok(())
    }

    fn sync_enabled(&self) -> bool {
        self.config.sync.enabled
    }

    async fn cache(&self) -> AppResult<Vec<CacheView>> {
        let mut cache = Vec::new();
        if let Some((entries, size)) =
            crate::settings::store::table_facts(&self.pool, "metadata_cache").await?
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
            crate::settings::store::table_facts(&self.pool, "request_media").await?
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
        Ok(cache)
    }

    fn job_keys(&self) -> Vec<String> {
        crate::lifecycle::jobs::listed_keys(&self.config, &self.engines)
    }

    fn job_view(&self, s: &runtime::ScheduleState) -> Option<panels::JobView> {
        let pass = crate::lifecycle::jobs::listed(&s.key)?;
        // A media server's sessions read no pass of the server: their label names it all the
        // same.
        let sessions = (pass == crate::plays::service::SESSIONS)
            .then(|| s.key.rsplit_once(':').map(|(server, _)| server))
            .flatten();
        let of = s
            .integration
            .as_deref()
            .or(sessions)
            .map(|id| integration_name(&self.config, id))
            .unwrap_or_default();
        Some(schedule_view(s, pass, &of))
    }

    fn listed_job(&self, key: &str) -> bool {
        crate::lifecycle::jobs::listed(key).is_some()
    }
}

// The panels ---------------------------------------------------------------------------------------

/// A problem document for a request that conflicts with how things are now.
pub(super) fn conflict_of(title: &str, why: &str) -> Response {
    let mut p = crate::core::http::Problem::new(StatusCode::CONFLICT, "singularr.conflict", title);
    p.detail = Some(why.to_string());
    p.into_response()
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
    let rows = crate::engines::service::states(&state.pool).await?;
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
    for id in [OPENSUBTITLES, WHISPER, AI] {
        if state.config.integration(id).is_none() {
            let access = state.engines.access.of(id);
            let checks = checks::recent().of(id);
            out.push(panels::service_panel(&state.config, id, &access, &checks));
        }
    }
    for p in state.metadata.list() {
        if matches!(p.id.as_str(), "tmdb" | "tvdb") && state.config.integration(&p.id).is_none() {
            let panel = provider_panel(
                &p.id,
                &p.name,
                p.configured,
                p.needs.as_deref(),
                &p.host,
                &checks::recent().of(&p.id),
            );
            out.push(panel);
        }
    }
    Ok(out)
}

#[async_trait::async_trait]
impl integrations::Integrations for AppState {
    async fn panels(&self) -> AppResult<IntegrationPanels> {
        let management_path = self
            .settings
            .text("general.managementPath")
            .unwrap_or_else(|| self.config.management_path.to_owned());
        Ok(IntegrationPanels {
            editable: false,
            file: self.config.bootstrap.instance_path.clone(),
            groups: panels::groups_on(&management_path),
            types: panels::kinds(),
            integrations: integration_panels(self).await?,
            placement_worker: self.engines.placement_socket.is_some(),
            native_import: panels::NATIVE_IMPORT,
        })
    }

    async fn detail(&self, caller: &Caller, id: &str) -> AppResult<IntegrationDetail> {
        integration_detail(self, caller, id).await
    }

    async fn indexers(&self, id: &str) -> AppResult<IndexerInventory> {
        let Some(manager) = self
            .config
            .integration(id)
            .filter(|i| i.kind.manages_indexers())
        else {
            return Err(AppError::not_found(
                "There is no indexer connector with this ID.",
            ));
        };
        let source = self
            .engines
            .indexers
            .iter()
            .find(|s| s.id() == id)
            .ok_or_else(|| {
                AppError::bad_request("Configure the indexer address and API key first.")
            })?;
        source
            .inventory()
            .await
            .map_err(|error| AppError::Upstream(indexer_failure(manager.kind, &error)))
    }

    async fn test_integration(&self, id: &str) -> AppResult<IntegrationTest> {
        probe_integration(self, id).await
    }

    fn access_target(&self, id: &str) -> AppResult<AccessTarget> {
        let worker = crate::engines::access::placement(&self.config).is_some_and(|w| w.id == id);
        let subtitles = crate::engines::access::subtitles(&self.config).is_some_and(|w| w.id == id);
        let whisper = crate::engines::access::whisper(&self.config).is_some_and(|w| w.id == id);
        let ai = crate::engines::access::ai(&self.config).is_some_and(|a| a.id == id);
        if self.config.integration(id).is_none() && !worker && !subtitles && !whisper && !ai {
            if id == AI {
                return Err(AppError::bad_request("Connect the AI service first."));
            }
            if id == WHISPER {
                return Err(AppError::bad_request("Connect the Whisper service first."));
            }
            if id == OPENSUBTITLES {
                return Err(AppError::bad_request("Connect OpenSubtitles.com first."));
            }
            // A metadata provider is listed with the integrations: it is asked for records and
            // nothing else.
            let provider = self
                .metadata
                .list()
                .into_iter()
                .find(|p| p.id == id && matches!(p.id.as_str(), "tmdb" | "tvdb"));
            return Err(match provider {
                Some(p) => AppError::bad_request(format!("{} is read-only.", p.name)),
                None => AppError::not_found(format!("There is no integration `{id}`.")),
            });
        }
        Ok(if worker {
            AccessTarget::Placement {
                action: crate::engines::access::PLACE,
            }
        } else {
            AccessTarget::Integration
        })
    }

    fn access_book(&self) -> &AccessBook {
        &self.engines.access
    }

    fn schedules(&self, id: &str) -> AppResult<Vec<String>> {
        if self.config.integration(id).is_none() {
            return Err(AppError::not_found(format!(
                "There is no integration `{id}`."
            )));
        }
        // The passes of an integration are schedules of the job runtime.
        let scheduled: Vec<String> =
            crate::lifecycle::jobs::integration_keys(&self.config, &self.engines)
                .into_iter()
                .filter(|(of, _)| *of == id)
                .map(|(_, key)| key)
                .collect();
        Ok(scheduled)
    }

    fn sync_enabled(&self) -> bool {
        self.config.sync.enabled
    }

    async fn system_report(&self, include_backup: bool) -> AppResult<SystemView> {
        system_report(self, include_backup).await
    }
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
    let workspace_name = i.workspace_key.as_ref().is_some_and(|p| p.name_editable);
    if workspace_name {
        name.source = if i.workspace_key.as_ref().is_some_and(|p| p.revision > 0) {
            "saved"
        } else {
            "default"
        }
        .into();
        name.restart = true;
        name.help = "Edit this display name in Manage.".into();
    }
    let named = !workspace_name && (from_file || i.name != i.kind.label());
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
    if i.workspace_key.is_some() {
        secret.env = None;
        secret.source = "saved".into();
        secret.help = "Write-only workspace key. Restart Singularr after saving.".into();
    }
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

fn indexer_failure(kind: IntegrationType, error: &singularr_sdk::kinds::EngineError) -> String {
    use singularr_sdk::{error::OutboundError, kinds::EngineError};
    let name = kind.label();
    match error {
        EngineError::Login { .. }
        | EngineError::Outbound(OutboundError::Status {
            status: 401 | 403, ..
        }) => format!("{name} refused the API key."),
        EngineError::Decode { .. } => {
            format!("{name} returned an unreadable indexer inventory.")
        }
        _ => format!("The {name} indexer inventory is unavailable."),
    }
}

/// What a service the owner brings is connected with. Its secrets are only said to be set.
fn service_fields(config: &Config, id: &str) -> Vec<FieldView> {
    let pinned = crate::engines::service_connection::pinned(config, id);
    let account = &config.opensubtitles;
    let (whisper, ai) = (config.whisper.as_ref(), config.ai.as_ref());
    let parts = match id {
        OPENSUBTITLES => vec![
            (
                "user",
                "User name",
                "OPENSUBTITLES_USER",
                account.user.is_some(),
            ),
            (
                "password",
                "Password",
                "OPENSUBTITLES_PASSWORD",
                account.password.is_some(),
            ),
            (
                "key",
                "API key",
                "OPENSUBTITLES_API_KEY",
                account.key.is_some(),
            ),
        ],
        WHISPER => vec![
            ("address", "Address", "WHISPER_URL", whisper.is_some()),
            (
                "key",
                "API key",
                "WHISPER_API_KEY",
                whisper.is_some_and(|w| w.key.is_some()),
            ),
        ],
        _ => vec![
            ("address", "Address", "AI_URL", ai.is_some()),
            (
                "key",
                "API key",
                "AI_API_KEY",
                ai.is_some_and(|a| a.key.is_some()),
            ),
        ],
    };
    parts
        .into_iter()
        .map(|(key, label, variable, set)| {
            let kind = match key {
                "address" => "url",
                "user" => "text",
                _ => "secret",
            };
            let mut f = own_field(id, key, label, kind, "connection");
            f.set = Some(set);
            f.env = pinned.then(|| format!("SINGULARR_{variable}"));
            f.source = match (set, pinned) {
                (false, _) => "default",
                (true, true) => "environment",
                (true, false) => "saved",
            }
            .to_string();
            f.help = if pinned {
                "Read from the environment"
            } else {
                ""
            }
            .to_string();
            // The connection in use (#834): whose account signs in, and whose key names the program.
            if id == OPENSUBTITLES && key == "user" {
                f.value = account.user.clone().map(serde_json::Value::String);
            }
            if id == OPENSUBTITLES && key == "key" && !set {
                f.placeholder = Some("Singularr's own".to_string());
                f.help = "Singularr names itself with its own application key. What may be downloaded is what the signed-in account has.".to_string();
            }
            f
        })
        .collect()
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
        Some(i) => {
            let mut fields = integration_fields(state, caller, i);
            // Where a client names its folders by other paths than the workspace: what its
            // finished downloads showed.
            if i.kind.manifest().group == singularr_sdk::manifest::Group::Downloads
                && caller.allows(Need::read(Area::Settings))
            {
                let known = crate::lifecycle::client_folders::of(&state.pool, id).await?;
                if !known.is_empty() {
                    let mut f = own_field(
                        id,
                        "clientFolders",
                        "Folders in the client",
                        "text",
                        "connection",
                    );
                    let pairs: Vec<String> = known
                        .iter()
                        .map(|k| {
                            let named = if k.named.is_empty() { "/" } else { &k.named };
                            format!("{named} is {} here", k.folder)
                        })
                        .collect();
                    f.value = Some(json!(pairs.join(", ")));
                    f.source = "found".to_string();
                    f.help = "Found with a finished download".to_string();
                    let at = fields
                        .iter()
                        .position(|f| f.key.ends_with(".downloadsFolder"))
                        .map_or(fields.len(), |n| n + 1);
                    fields.insert(at, f);
                }
            }
            fields
        }
        // The placement worker: its socket, from its variable.
        None if id == crate::engines::access::PLACEMENT => {
            let mut f = own_field(id, "socket", "Socket", "text", "connection");
            f.set = Some(true);
            f.env = panel.env.clone();
            f.source = "environment".to_string();
            f.help = "Read from the environment".to_string();
            vec![f]
        }
        // The services connected on the page, or named by the environment: each part, by its
        // variable where it has one there.
        None if matches!(id, OPENSUBTITLES | WHISPER | AI) => service_fields(&state.config, id),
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

async fn probe_integration(state: &AppState, id: &str) -> AppResult<IntegrationTest> {
    let refused = |detail: &str| IntegrationTest {
        ok: false,
        ms: 0,
        version: None,
        detail: detail.to_string(),
    };
    if (id == "plex"
        || state
            .config
            .integration(id)
            .is_some_and(|i| i.kind == IntegrationType::Plex))
        && !state.plex_is_current().await?
    {
        return Ok(refused(
            "The saved Plex connection is unavailable or still being applied.",
        ));
    }
    let started = std::time::Instant::now();
    let outcome: Result<(Option<String>, String), String> = match state.config.integration(id) {
        Some(i) => {
            if let Some(why) = i.missing() {
                return Ok(refused(&format!("Not configured: {why}")));
            }
            let label = i.kind.label();
            match test_route(i.kind.manifest()) {
                Some(Kind::Manager) => match state.engines.arr(id) {
                    Some(engine) => engine
                        .status()
                        .await
                        // Report a rejected credential without logging the manager's reply.
                        .map_err(|error| match error {
                            EngineError::Outbound(OutboundError::Status {
                                status: 401 | 403,
                                ..
                            }) => "Unauthorized".to_string(),
                            _ => {
                                "Manager check failed. Verify the address and API key.".to_string()
                            }
                        })
                        .and_then(|info| {
                            if info
                                .app
                                .as_deref()
                                .is_some_and(|app| !app.eq_ignore_ascii_case(i.kind.as_str()))
                            {
                                return Err(
                                    "The address answered as a different manager type.".to_string()
                                );
                            }
                            let version = info.version;
                            let detail = version
                                .as_ref()
                                .map_or_else(|| label.to_string(), |v| format!("{label} {v}"));
                            Ok((version, detail))
                        }),
                    None => Err("Not configured".to_string()),
                },
                Some(Kind::DownloadClient) => match state.engines.download_client(id) {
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
                Some(Kind::MediaServer) => match state.engines.media_server_of(id) {
                    Some(server) => server
                        .identity()
                        .await
                        .map(|s| (s.version, s.name))
                        .map_err(|e| e.to_string()),
                    None => Err("Not read: first of its type only".to_string()),
                },
                Some(Kind::Processor) => match state.engines.processor(id) {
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
                        .map_err(|e| indexer_failure(i.kind, &e)),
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
                Some(Kind::Upkeep) => match state.engines.upkeep(id) {
                    Some(service) => service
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
                    None => Err("Not configured".to_string()),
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
        // The provider of subtitles: a new sign-in, which spends no download.
        None if id == OPENSUBTITLES && state.config.integration(id).is_none() => {
            let provider = state.engines.subtitles.as_ref();
            let Some(provider) = provider.and_then(|s| s.provider.as_ref()) else {
                return Ok(refused("Not connected"));
            };
            let mut conn = state.pool.acquire().await?;
            match provider.check().await {
                Ok(None) => {
                    crate::subtitles::schedule::answered(&mut conn).await?;
                    Ok((None, "The API key is accepted".to_string()))
                }
                Ok(Some(allowance)) => {
                    crate::subtitles::schedule::allowance(&mut conn, &allowance).await?;
                    let left = units::counted(allowance.remaining, "download", "downloads");
                    Ok((None, format!("{left} left")))
                }
                Err(e) => {
                    drop(conn);
                    Err(crate::subtitles::acts::note(&state.pool, &e).await?)
                }
            }
        }
        // The Whisper service: what it says it offers. Nothing is written down.
        None if id == WHISPER && state.config.integration(id).is_none() => {
            let whisper = state.engines.subtitles.as_ref();
            let Some(whisper) = whisper.and_then(|s| s.whisper.as_ref()) else {
                return Ok(refused("Not connected"));
            };
            whisper
                .check()
                .await
                .map(|()| (None, "Whisper service".to_string()))
                .map_err(|e| match e {
                    WhisperError::Outbound(e) => crate::engines::EngineError::from(e).to_string(),
                    e => e.to_string(),
                })
        }
        // The AI service: the model that would be asked. Nothing is asked of it.
        None if id == AI && state.config.integration(id).is_none() => {
            let ai = state.engines.subtitles.as_ref();
            let Some(ai) = ai.and_then(|s| s.ai.as_ref()) else {
                return Ok(refused("Not connected"));
            };
            ai.check()
                .await
                .map(|model| (None, model))
                .map_err(|e| match e {
                    AiError::Outbound(e) => crate::engines::EngineError::from(e).to_string(),
                    e => e.to_string(),
                })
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
        id,
        Check {
            at: Utc::now(),
            ok,
            via: "test".to_string(),
            ms,
            detail: detail.clone(),
        },
    );
    Ok(IntegrationTest {
        ok,
        ms,
        version,
        detail,
    })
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
    let read = crate::catalog::reading::owner::totals(&state.pool).await?;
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
        // A library a manager holds is not read; what its last reading said is old.
        let own = c.mode == crate::catalog::configuration::Mode::Native;
        let scan = (own || folders::reads_folders(&d.kind))
            .then(|| scans.iter().find(|s| s.library_id == record.id))
            .flatten();
        let files = read.get(&record.id).filter(|_| own);
        let (titles, albums, tracks, size) = match d.kind.as_str() {
            "music" => {
                let t = music_totals.get(&record.id).copied().unwrap_or_default();
                (t.albums, Some(t.albums), Some(t.tracks), Some(t.size_bytes))
            }
            "homevideo" | "video" => {
                let (n, bytes) = recordings.get(&record.id).copied().unwrap_or((0, 0));
                (n, None, None, Some(bytes))
            }
            _ => (record.titles, None, None, files.map(|f| f.bytes)),
        };
        libraries.push(super::panels::LibraryPanel {
            source_library: record.section_library,
            manager_library: c.manager.as_deref().and_then(|manager| {
                rows.iter()
                    .find(|l| {
                        l.section_key.is_none()
                            && l.integration.as_deref().unwrap_or(&l.id) == manager
                    })
                    .map(|l| l.id.clone())
            }),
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
            have: files.map(|f| f.files).or(albums).or(size.map(|_| titles)),
            unnamed: files.map(|f| f.unnamed).filter(|n| *n > 0),
            unread: files.map(|f| f.unread).filter(|n| *n > 0),
            episodes: None,
            albums,
            tracks,
            size,
            scanned: scan.map(|s| s.last_scan_at),
            scan_error: scan.filter(|s| !s.ok).and_then(|s| s.error.clone()),
            scan_refused: scan.and_then(|s| s.refusal()),
        });
    }
    let places = crate::catalog::sidebar::places(&state.pool).await?;
    crate::catalog::sidebar::arrange(
        &mut libraries,
        &places,
        |library| &library.id,
        |library, hidden| library.sidebar_hidden = hidden,
    );
    if !caller.allows(Need::read(Area::Settings)) {
        for library in &mut libraries {
            library.locations.clear();
            library.roots.clear();
            library.scan_folders.clear();
            library.scan_error = None;
            library.scan_refused = None;
        }
    }
    Ok(Json(LibraryPanels {
        can_create,
        total: libraries.len() as i64,
        libraries,
        archived: if can_create {
            super::defined_libraries::archived(&state.pool).await?
        } else {
            Vec::new()
        },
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
    // The keys are listed to the owner and to a key with full control, to no other.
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

async fn system_report(state: &AppState, include_backup: bool) -> AppResult<SystemView> {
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
    let integrations = integration_panels(state).await?;
    // The processing services have a check each, below: one that is silent leaves files as
    // they were imported, and that is said by name.
    let asked_ones: Vec<&IntegrationPanel> = integrations
        .iter()
        .filter(|p| {
            p.configured
                && !["metadata", "processing", "subtitles", "speech", "ai"]
                    .contains(&p.group.as_str())
                && !p.reads.is_empty()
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
    let backup_history = if include_backup && answered.is_ok() {
        crate::backup::history(&state.pool).await.ok()
    } else {
        None
    };
    Ok(SystemView {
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
    })
}

// Resolve only known service fields from the already loaded configuration. Never interpret
// input as a variable name, follow a path or include an installation or session key.
fn service_credential<'a>(config: &'a crate::core::config::Config, field: &str) -> Option<&'a str> {
    match field {
        "integrations.tmdbToken" => config.tmdb_token.as_deref(),
        "integrations.tvdbKey" => config.tvdb_key.as_deref(),
        "integrations.tmdb.token" if config.integration("tmdb").is_none() => {
            config.tmdb_token.as_deref()
        }
        "integrations.tvdb.key" if config.integration("tvdb").is_none() => {
            config.tvdb_key.as_deref()
        }
        _ => {
            let (id, key) = field.strip_prefix("integrations.")?.split_once('.')?;
            let service = config.integration(id)?;
            if !matches!(key, "apiKey" | "token")
                || key != panels::secret_key(service.kind)
                || service.workspace_key.is_some()
                || service.source == "saved"
                || service.secret_var.starts_with("SINGULARR_")
                || service.secret_var == "DATABASE_URL"
            {
                return None;
            }
            service.secret.as_deref()
        }
    }
}

/// Read one configured service API key or token on an explicit owner request.
/// The request is a single settings field key. Normal settings and service reads stay redacted.
#[utoipa::path(post, path = "/api/v1/settings/credential", tag = "settings",
    request_body(content = String, content_type = "application/json"),
    responses((status = 200, body = String, content_type = "application/json"),
              (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc)))]
async fn credential(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: axum::http::HeaderMap,
    Json(field): Json<String>,
) -> AppResult<Response> {
    credential_response(&state.config, &caller, &headers, &field)
}

fn credential_response(
    config: &crate::core::config::Config,
    caller: &Caller,
    headers: &axum::http::HeaderMap,
    field: &str,
) -> AppResult<Response> {
    caller.signed_in("Reading a service credential")?;
    if !headers
        .get("sec-fetch-site")
        .is_some_and(|site| site == "same-origin")
    {
        return Err(AppError::Forbidden(
            "Open the workspace to view a service key.".into(),
        ));
    }
    let value = service_credential(config, field)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::not_found("Service credential unavailable."))?;
    Ok((
        [
            ("cache-control", "private, no-store"),
            ("x-content-type-options", "nosniff"),
            ("cross-origin-resource-policy", "same-origin"),
        ],
        Json(value),
    )
        .into_response())
}

/// The configuration routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/settings/credential", post(credential))
        .merge(administration::router())
        .merge(integrations::router())
        .route(
            "/libraries",
            get(libraries).post(super::defined_libraries::create_library),
        )
        .route(
            "/libraries/readiness",
            get(super::library_readiness::library_readiness),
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
            "/libraries/sidebar",
            put(super::defined_libraries::arrange_sidebar),
        )
        .route(
            "/libraries/{id}/archive",
            get(super::defined_libraries::archive_effect),
        )
        .route(
            "/libraries/{id}/restore",
            post(super::defined_libraries::restore_library),
        )
        .route(
            "/libraries/{id}",
            get(super::defined_libraries::read_defined_library)
                .patch(super::defined_libraries::update_defined_library)
                .delete(super::defined_libraries::archive_library),
        )
        .route(
            "/libraries/{id}/routes",
            get(super::library_routes::library_routes),
        )
        .route(
            "/libraries/{id}/configuration",
            get(super::library_configuration::read).patch(super::library_configuration::update),
        )
        .route(
            "/libraries/{id}/apply-scan",
            post(super::defined_libraries::apply_scan),
        )
        .route(
            "/libraries/{id}/title-folders",
            get(super::title_folders::title_folders).put(super::title_folders::name_title_folder),
        )
        .route("/people", get(people))
}

#[derive(OpenApi)]
#[openapi(paths(
    credential,
    libraries,
    super::defined_libraries::create_library,
    super::defined_libraries::read_defined_library,
    super::defined_libraries::update_defined_library,
    super::defined_libraries::archive_library,
    super::defined_libraries::archive_effect,
    super::defined_libraries::restore_library,
    super::defined_libraries::arrange_sidebar,
    super::defined_libraries::apply_scan,
    super::title_folders::title_folders,
    super::title_folders::name_title_folder,
    super::defined_libraries::library_editor_options,
    super::defined_libraries::library_folders,
    super::library_readiness::library_readiness,
    super::library_configuration::read,
    super::library_configuration::update,
    super::library_routes::library_routes,
    people
))]
struct ConfigDoc;

/// The configuration routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    ConfigDoc::openapi()
        .merge_from(administration::openapi())
        .merge_from(integrations::openapi())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_service_credential_requires_the_owner_and_a_same_origin_request() {
        use super::{Caller, credential_response, service_credential};
        use crate::core::config::Config;
        use crate::core::model::{Area, Grant};
        use axum::http::HeaderMap;
        use std::collections::BTreeMap;

        let env = BTreeMap::from([
            ("DATABASE_URL", "postgres://user:example@localhost/test"),
            ("SINGULARR_OWNER_EMAILS", "owner@example.org"),
            ("SINGULARR_TMDB_TOKEN", "sample-movies"),
            ("SINGULARR_TVDB_KEY", "sample-episodes"),
            ("RADARR_URL", "http://radarr:7878"),
            ("RADARR_API_KEY", "sample-manager"),
            ("SINGULARR_METRICS_TOKEN", "private-example"),
        ]);
        let config = Config::from(&env).unwrap();
        let owner = Caller::Owner {
            email: "owner@example.org".into(),
        };
        let key = Caller::Key {
            id: 1,
            name: "test".into(),
            grants: vec![Grant::whole(Area::All)],
        };
        let mut headers = HeaderMap::new();
        let field = "integrations.tmdbToken";
        assert!(credential_response(&config, &owner, &headers, field).is_err());
        headers.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(credential_response(&config, &owner, &headers, field).is_err());
        headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
        assert!(credential_response(&config, &key, &headers, field).is_err());
        for bad in [
            "SINGULARR_TMDB_TOKEN",
            "people.metricsToken",
            "system.connectionKey",
            "DATABASE_URL",
            "integrations.radarr.token",
            "integrations.absent.apiKey",
            "integrations.radarr.apiKey.extra",
        ] {
            assert!(service_credential(&config, bad).is_none());
        }
        for (field, expected) in [
            (field, "sample-movies"),
            ("integrations.tmdb.token", "sample-movies"),
            ("integrations.tvdbKey", "sample-episodes"),
            ("integrations.tvdb.key", "sample-episodes"),
            ("integrations.radarr.apiKey", "sample-manager"),
        ] {
            let response = credential_response(&config, &owner, &headers, field).unwrap();
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            let body = axum::body::to_bytes(response.into_body(), 512)
                .await
                .unwrap();
            assert_eq!(serde_json::from_slice::<String>(&body).unwrap(), expected);
        }

        // The inventory gives a configured connection precedence over a provider alias.
        let mut config = config;
        let mut custom = config.integration("radarr").unwrap().clone();
        custom.id = "tmdb".into();
        custom.kind = crate::core::config::IntegrationType::Plex;
        config.integrations.push(custom);
        let read = |c: &Config| service_credential(c, "integrations.tmdb.token").map(str::to_owned);
        assert_eq!(read(&config).as_deref(), Some("sample-manager"));
        assert_eq!(service_credential(&config, field), Some("sample-movies"));
        let custom = config.integrations.last_mut().unwrap();
        custom.secret_var = "SINGULARR_METRICS_TOKEN".into();
        assert!(read(&config).is_none());
        config.integrations.last_mut().unwrap().id = "tvdb".into();
        assert!(service_credential(&config, "integrations.tvdb.key").is_none());
    }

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
            ("/api/v1/integrations/{id}/indexers", "get"),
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
