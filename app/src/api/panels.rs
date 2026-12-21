//! The panels of the Settings page, in the shapes of the client's samples (`web/data/
//! integrations.json`, `integrations/<id>.json`, `libraries.json`, `people.json`, `jobs.json`,
//! `system.json`): types, the integration types and groups as data, and the pure functions that
//! build the answers. The routes are in `api::config`.

use crate::catalog::model::Library;
use crate::catalog::store::LibraryHoldings;
use crate::core::checks::Check;
use crate::core::config::{Config, Integration, IntegrationType};
use crate::core::model::Grant;
use crate::core::outbound::short_reason;
use crate::core::runtime::ScheduleState;
use crate::engines::model::{ActionView, IntegrationView};
use crate::engines::store::EngineStateRow;
use crate::settings::model::FieldView;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use singularr_core::Policy;
use singularr_sdk::manifest::{Group, Manifest};
use std::collections::BTreeMap;

// Integrations -----------------------------------------------------------------------------------

/// One integration, as the Settings page lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationPanel {
    pub id: String,
    /// `plex`, `radarr`, `sonarr`, the download clients `qbittorrent`,
    /// `transmission`, `deluge`, `sabnzbd` and `nzbget`, `prowlarr`, `tdarr`, `hush`, `seerr`,
    /// `tautulli`, and the metadata providers `tmdb`, `tvdb`.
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

/// Whether this version imports a completed download into a Native library itself. False
/// until Native import lands: on the Native path a completed download stays in the download
/// client.
pub const NATIVE_IMPORT: bool = false;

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

/// A run asked for: the jobs woken.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Started {
    pub started: bool,
    pub jobs: Vec<String>,
}

/// The groups of integration types, in the page's order. None is marked as Singularr's own.
pub fn groups() -> Vec<IntegrationGroup> {
    Group::ALL
        .into_iter()
        .map(|g| IntegrationGroup {
            id: g.id().to_string(),
            label: g.label().to_string(),
            description: g.description().to_string(),
            native: false,
        })
        .collect()
}

/// The groups on a management path (`native` or `connected`): on the native path Singularr
/// manages the library itself, so the managers' group is its own. Pure.
pub fn groups_on(management_path: &str) -> Vec<IntegrationGroup> {
    let mut out = groups();
    for g in &mut out {
        g.native = management_path == "native" && g.id == Group::Managers.id();
    }
    out
}

/// The group of an integration type.
pub fn group_of(kind: IntegrationType) -> &'static str {
    kind.manifest().group.id()
}

/// What Singularr reads from an integration of this type: what its adapter asks for.
pub fn reads(kind: IntegrationType) -> Vec<String> {
    kind.manifest()
        .reads
        .iter()
        .map(|w| w.to_string())
        .collect()
}

/// The field key of a type's secret: `apiKey`, `token`, `password`.
pub fn secret_key(kind: IntegrationType) -> &'static str {
    kind.manifest().secret.key
}

/// The label of a type's secret: `Token`, `Password`, `API key`.
pub fn secret_label(kind: IntegrationType) -> &'static str {
    kind.manifest().secret.label
}

fn type_field(
    key: &str,
    label: &str,
    kind: &str,
    placeholder: Option<&str>,
    help: &str,
    part: &str,
) -> TypeField {
    TypeField {
        key: key.to_string(),
        label: label.to_string(),
        kind: kind.to_string(),
        placeholder: placeholder.map(str::to_string),
        help: help.to_string(),
        part: part.to_string(),
    }
}

/// Every type this version knows, with the metadata providers, as data.
pub fn kinds() -> Vec<IntegrationKind> {
    kinds_in(crate::engines::manifests::ALL)
}

/// These types, each as its manifest states it, then the metadata providers.
pub fn kinds_in(types: &[&Manifest]) -> Vec<IntegrationKind> {
    let mut out: Vec<IntegrationKind> = types.iter().map(|m| kind_of(m)).collect();
    for (id, label, description, reads, field, secret) in [
        (
            "tmdb",
            "TMDB",
            "Titles, people, collections, artwork, trailers, ratings and where to watch",
            &[
                "Titles, seasons and episodes",
                "People and credits",
                "Collections",
                "Artwork, trailers and where to watch",
            ][..],
            "token",
            "Read access token",
        ),
        (
            "tvdb",
            "TVDB",
            "Episode order and numbering",
            &["Series and seasons"][..],
            "key",
            "API key",
        ),
    ] {
        out.push(IntegrationKind {
            kind: id.to_string(),
            label: label.to_string(),
            group: "metadata".to_string(),
            description: description.to_string(),
            max: Some(1),
            available: true,
            reads: reads.iter().map(|r| r.to_string()).collect(),
            writes: Vec::new(),
            selects_connected: false,
            fields: vec![type_field(
                field,
                secret,
                "secret",
                None,
                "Read from an environment variable",
                "connection",
            )],
        });
    }
    out
}

/// One type's entry, from its manifest.
fn kind_of(m: &Manifest) -> IntegrationKind {
    let mut fields = vec![type_field(
        "address",
        "Address",
        "url",
        Some(m.default_address),
        "As reached from the server",
        "connection",
    )];
    if m.takes_user {
        fields.push(type_field(
            "username",
            "Username",
            "text",
            None,
            "Empty for a client that needs no sign-in",
            "connection",
        ));
    }
    fields.push(type_field(
        m.secret.key,
        m.secret.label,
        "secret",
        None,
        m.secret.help.unwrap_or("Read from an environment variable"),
        "connection",
    ));
    if !m.passes.is_empty() {
        fields.push(type_field(
            "syncEvery",
            "Sync interval",
            "duration",
            None,
            "Set in the environment, per integration type",
            "schedule",
        ));
    }
    IntegrationKind {
        kind: m.type_id.to_string(),
        label: m.label.to_string(),
        group: m.group.id().to_string(),
        description: m.description.to_string(),
        max: m.max_instances.map(u32::from),
        available: m.read(),
        reads: m.reads.iter().map(|r| r.to_string()).collect(),
        writes: m.actions.iter().map(|a| a.label.to_string()).collect(),
        fields,
        selects_connected: IntegrationType::parse(m.type_id)
            .is_some_and(IntegrationType::external_manager),
    }
}

/// An integration's address as shown: without a user, a password or a query
/// (`core::config::redact_url`), and Plex's without its token.
pub(super) fn integration_address(i: &Integration) -> Option<String> {
    if i.kind == IntegrationType::Plex {
        crate::core::config::visible_plex_url(i.url.as_deref(), i.secret.as_deref())
    } else {
        i.url.as_deref().map(crate::core::config::redact_url)
    }
}

/// The numbers among what an integration's passes counted.
fn numbers(counts: &Value) -> Value {
    match counts.as_object() {
        Some(map) => Value::Object(
            map.iter()
                .filter(|(_, v)| v.is_number())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        None => Value::Object(Default::default()),
    }
}

/// One integration's panel, from its configuration, its view, its recorded state, its recent
/// checks and its jobs. Pure.
pub fn integration_panel(
    i: &Integration,
    view: IntegrationView,
    row: Option<&EngineStateRow>,
    checks: &[Check],
    jobs: Vec<String>,
    instance_path: Option<&str>,
) -> IntegrationPanel {
    let from_file = i.source == "instance file";
    let last_check = [
        row.and_then(|r| r.last_sync_at),
        checks.first().map(|c| c.at),
    ]
    .into_iter()
    .flatten()
    .max();
    IntegrationPanel {
        id: view.id,
        kind: view.kind,
        group: group_of(i.kind).to_string(),
        name: view.name,
        role: view.role,
        state: view.state.clone(),
        detail: view.detail,
        version: view.version,
        address: integration_address(i),
        source: if from_file { "file" } else { i.source }.to_string(),
        env: (i.source == "environment").then(|| i.url_var.clone()),
        file: if from_file {
            instance_path.map(str::to_string)
        } else {
            None
        },
        editable: false,
        configured: i.configured(),
        last_check,
        last_sync: row.and_then(|r| r.last_ok_at),
        latency_ms: row.and_then(|r| r.latency_ms),
        latency: row.map(|r| r.latency_history.clone()).unwrap_or_default(),
        counts: row
            .map(|r| numbers(&r.counts))
            .unwrap_or_else(|| Value::Object(Default::default())),
        reads: reads(i.kind),
        writes: view.actions.iter().map(|a| a.label.clone()).collect(),
        error: row
            .filter(|r| !r.ok)
            .and_then(|r| r.last_error.clone())
            .filter(|_| view.state == "down"),
        jobs,
        access: view.access,
        access_source: view.access_source,
        actions: view.actions,
    }
}

/// A metadata provider as an integration: configured by its variable, asked when a page needs
/// a record, so it has no jobs and no recorded state.
pub fn provider_panel(
    id: &str,
    name: &str,
    configured: bool,
    needs: Option<&str>,
    host: &str,
) -> IntegrationPanel {
    let kind = kinds().into_iter().find(|k| k.kind == id);
    IntegrationPanel {
        id: id.to_string(),
        kind: id.to_string(),
        group: "metadata".to_string(),
        name: name.to_string(),
        role: kind
            .as_ref()
            .map(|k| k.description.clone())
            .unwrap_or_default(),
        state: if configured { "ok" } else { "warn" }.to_string(),
        detail: if configured {
            "Configured".to_string()
        } else {
            match needs {
                Some(var) => format!("Not configured: {var} is not set"),
                None => "Not configured".to_string(),
            }
        },
        version: None,
        address: Some(format!("https://{host}")),
        source: if configured { "environment" } else { "default" }.to_string(),
        env: needs.map(str::to_string),
        file: None,
        editable: false,
        configured,
        last_check: None,
        last_sync: None,
        latency_ms: None,
        latency: Vec::new(),
        counts: Value::Object(Default::default()),
        reads: kind.map(|k| k.reads).unwrap_or_default(),
        writes: Vec::new(),
        error: None,
        jobs: Vec::new(),
        // A provider is asked for records and nothing else.
        access: "read".to_string(),
        access_source: "default".to_string(),
        actions: Vec::new(),
    }
}

/// The placement worker as an integration: configured by its socket's variable, asked for its
/// health by a ping and, once the owner switches `place` on, for an import's placements.
pub fn placement_panel(
    access: &crate::engines::access::AccessState,
    socket: &str,
) -> IntegrationPanel {
    let actions = access.action_views();
    IntegrationPanel {
        id: crate::engines::access::PLACEMENT.to_string(),
        kind: crate::engines::access::PLACEMENT.to_string(),
        group: crate::engines::access::PLACEMENT.to_string(),
        name: "Placement worker".to_string(),
        role: "library placement".to_string(),
        state: "ok".to_string(),
        detail: "Configured".to_string(),
        version: None,
        address: Some(socket.to_string()),
        source: "environment".to_string(),
        env: Some("SINGULARR_PLACEMENT_SOCKET".to_string()),
        file: None,
        editable: false,
        configured: true,
        last_check: None,
        last_sync: None,
        latency_ms: None,
        latency: Vec::new(),
        counts: Value::Object(Default::default()),
        reads: Vec::new(),
        writes: actions.iter().map(|a| a.label.clone()).collect(),
        error: None,
        jobs: Vec::new(),
        access: access.access.as_str().to_string(),
        access_source: access.source.to_string(),
        actions,
    }
}

// Libraries --------------------------------------------------------------------------------------

/// One library, as the Settings page lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPanel {
    /// An editable Native library has a destination without a Plex scan folder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole_section_scan: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_defined: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_configure: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub configured: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sidebar_hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management: Option<crate::catalog::configuration::Mode>,
    pub id: String,
    pub name: String,
    /// `movie`, `show`, `music`, `homevideo`, `photo`, or `video` (a library of other videos).
    pub kind: String,
    /// The media server's section key; absent for a manager's own library.
    pub plex_key: Option<String>,
    /// The integration that manages it (a Radarr or Sonarr), when one does.
    pub manager: Option<String>,
    /// Its folders as its media server names them.
    pub locations: Vec<String>,
    /// Its folders as its manager names them; the server's folders when no manager does.
    pub roots: Vec<String>,
    /// Titles its manager lists (movies, shows), albums for music.
    pub titles: Option<i64>,
    /// Movies with a file, episodes with a file, albums.
    pub have: Option<i64>,
    /// Episodes of its shows, as the manager counts them.
    pub episodes: Option<i64>,
    pub albums: Option<i64>,
    pub tracks: Option<i64>,
    /// Bytes of its files.
    pub size: Option<i64>,
    /// The first profile the policy gives its manager, by the profile's id (`movies-hd`).
    pub profile: Option<String>,
    /// Every profile the policy gives its manager.
    pub profiles: Vec<String>,
    /// When what it holds was last read: the server's or the manager's last pass, or the last
    /// scan of its folders.
    pub scanned: Option<DateTime<Utc>>,
    /// Why the last scan of its folders failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_error: Option<String>,
    /// The folder whose short listing its last scan refused, with the counts: the scan was not
    /// applied, and the owner may apply it once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_refused: Option<crate::catalog::folders::ScanRefusal>,
    /// The folders of the movie scan for files no manager tracks that lie in or over its
    /// folders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_folders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LibraryPanels {
    #[serde(
        default,
        rename = "canCreate",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub can_create: bool,
    pub libraries: Vec<LibraryPanel>,
    /// The number of libraries.
    pub total: i64,
    /// The mount each kind of library takes its folders from, with where it comes from, and the
    /// movie scan's folders; for the owner and keys with the settings grant.
    #[serde(default)]
    pub mounts: Vec<crate::catalog::folders::LibraryMount>,
}

/// The profiles (lanes) the policy gives a manager, by id.
pub fn profiles_of(policy: &Policy, manager: &str) -> Vec<String> {
    let prefix = format!("{}:", manager.to_ascii_lowercase());
    policy
        .lanes
        .iter()
        .filter(|l| {
            l.arr_profiles
                .iter()
                .any(|p| p.to_ascii_lowercase().starts_with(&prefix))
        })
        .map(|l| l.id.clone())
        .collect()
}

/// What the libraries panel is made of besides the library rows.
pub struct LibraryFacts<'a> {
    pub holdings: &'a [LibraryHoldings],
    pub policy: &'a Policy,
    /// The server's albums and tracks, when it has music.
    pub albums: Option<(i64, i64, i64)>,
    /// The last pass that succeeded, by integration id.
    pub last_ok: &'a BTreeMap<String, DateTime<Utc>>,
}

/// The libraries: the Plex server's sections, each with what its manager holds; the managers'
/// own libraries when there are no sections, and those no section stands for. Pure.
pub fn libraries_panel(rows: &[Library], facts: &LibraryFacts<'_>) -> Vec<LibraryPanel> {
    let held = |id: &str| facts.holdings.iter().find(|h| h.library_id == id);
    let sections: Vec<&Library> = rows.iter().filter(|l| l.section_key.is_some()).collect();
    let music_sections = sections
        .iter()
        .filter(|l| l.kind.as_deref() == Some("music"))
        .count();
    let last = |id: Option<&str>| id.and_then(|i| facts.last_ok.get(i)).copied();
    let managed = |l: &Library, section: Option<&Library>| {
        let kind = section
            .and_then(|s| s.kind.clone())
            .or_else(|| l.kind.clone())
            .unwrap_or_default();
        let h = held(&l.id);
        let (have, episodes) = match kind.as_str() {
            "show" => (
                Some(h.map(|h| h.episode_files).unwrap_or(0)),
                Some(h.map(|h| h.episodes).unwrap_or(0)),
            ),
            _ => (Some(h.map(|h| h.with_file).unwrap_or(0)), None),
        };
        let manager = l.integration.clone().unwrap_or_else(|| l.id.clone());
        let profiles = profiles_of(facts.policy, &manager);
        LibraryPanel {
            whole_section_scan: false,
            owner_defined: false,
            can_configure: false,
            configured: false,
            sidebar_hidden: false,
            management: None,
            id: section
                .map(|s| s.id.clone())
                .unwrap_or_else(|| l.id.clone()),
            name: section
                .map(|s| s.name.clone())
                .unwrap_or_else(|| l.name.clone()),
            kind,
            plex_key: section.and_then(|s| s.section_key.clone()),
            locations: section.map(|s| s.locations.clone()).unwrap_or_default(),
            roots: l.root_folders.clone(),
            titles: Some(l.titles),
            have,
            episodes,
            albums: None,
            tracks: None,
            size: Some(l.size_bytes),
            profile: profiles.first().cloned(),
            profiles,
            scanned: last(Some(manager.as_str())),
            scan_error: None,
            scan_refused: None,
            scan_folders: Vec::new(),
            manager: Some(manager),
        }
    };
    let mut out = Vec::new();
    for s in &sections {
        let manager = s
            .managed_by
            .as_deref()
            .and_then(|m| rows.iter().find(|l| l.section_key.is_none() && l.id == m));
        match manager {
            Some(m) => {
                let mut lib = managed(m, Some(s));
                lib.scanned = lib.scanned.max(last(s.integration.as_deref()));
                out.push(lib);
            }
            None => {
                let kind = s.kind.clone().unwrap_or_default();
                let music = (kind == "music" && music_sections == 1)
                    .then_some(facts.albums)
                    .flatten();
                out.push(LibraryPanel {
                    whole_section_scan: false,
                    owner_defined: false,
                    can_configure: false,
                    configured: false,
                    sidebar_hidden: false,
                    management: None,
                    id: s.id.clone(),
                    name: s.name.clone(),
                    plex_key: s.section_key.clone(),
                    manager: s.managed_by.clone(),
                    locations: s.locations.clone(),
                    roots: s.locations.clone(),
                    titles: music.map(|(albums, _, _)| albums),
                    have: music.map(|(albums, _, _)| albums),
                    episodes: None,
                    albums: music.map(|(albums, _, _)| albums),
                    tracks: music.map(|(_, tracks, _)| tracks),
                    size: music.map(|(_, _, bytes)| bytes),
                    profile: None,
                    profiles: Vec::new(),
                    scanned: last(s.integration.as_deref()),
                    scan_error: None,
                    scan_refused: None,
                    scan_folders: Vec::new(),
                    kind,
                });
            }
        }
    }
    // A manager's own library that no section stands for keeps its titles in view.
    for l in rows.iter().filter(|l| l.section_key.is_none()) {
        let stood_for = sections
            .iter()
            .any(|s| s.managed_by.as_deref() == Some(l.id.as_str()));
        if !stood_for {
            out.push(managed(l, None));
        }
    }
    out
}

// People -----------------------------------------------------------------------------------------

/// Someone or something that signs in: the owner, a person the server is shared with (their
/// Seerr account), or a program with an API key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonView {
    pub id: String,
    pub name: String,
    /// `person` or `program`.
    pub kind: String,
    /// A role id: `owner`, `admin`, `member`, `guest`. Absent for a program without `admin`.
    pub role: Option<String>,
    /// `proxy` (the owner, through the sign-in proxy), `plex` (Singularr Requests), `key`.
    pub sign_in: Option<String>,
    /// The newest sign-in or use.
    pub last_seen: Option<DateTime<Utc>>,
    /// The newest request on Seerr.
    pub last_request: Option<DateTime<Utc>>,
    /// Requests on Seerr.
    pub requests: Option<i64>,
    /// Limits over a period: none in this version (the season gate is not a limit over time).
    #[schema(value_type = Option<Object>)]
    pub limits: Option<Value>,
    /// The season gate, when it applies: seasons of one show held at a time.
    pub season_gate: Option<i64>,
    /// Not known in this version (Seerr's permissions are not read).
    pub auto_approve: Option<bool>,
    /// What they may ask for from the portal.
    pub target: Option<String>,
    /// Since when they are known: not known in this version.
    pub since: Option<DateTime<Utc>>,
    /// What a program's key may do beyond reading.
    pub grants: Option<Vec<Grant>>,
    /// Where they come from: `configuration`, `seerr`, `keys`.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RoleView {
    pub id: String,
    pub label: String,
    pub description: String,
    /// Permission ids; `*` is every permission.
    pub permissions: Vec<String>,
    /// Roles are fixed in this version.
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PermissionView {
    pub id: String,
    pub label: String,
    pub group: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PeoplePanel {
    pub people: Vec<PersonView>,
    pub roles: Vec<RoleView>,
    pub permissions: Vec<PermissionView>,
}

/// Every permission a role can hold, as data a later version gives roles by hand.
pub const PERMISSIONS: &[(&str, &str, &str)] = &[
    ("portal.open", "Portal access", "Portal"),
    ("requests.create", "Request titles", "Requests"),
    ("requests.uhd", "Request 4K", "Requests"),
    ("requests.all", "View all requests", "Requests"),
    ("requests.approve", "Manage requests", "Requests"),
    ("workspace.open", "Workspace access", "Workspace"),
    (
        "library.edit",
        "Edit monitoring and quality profiles",
        "Workspace",
    ),
    ("activity.manage", "Manage downloads", "Workspace"),
    ("journal.read", "View journal", "Workspace"),
    ("rules.edit", "Edit rules", "Administration"),
    (
        "settings.edit",
        "Edit settings and integrations",
        "Administration",
    ),
    ("people.manage", "Manage people and roles", "Administration"),
    ("keys.manage", "Manage API keys", "Administration"),
];

pub fn permissions() -> Vec<PermissionView> {
    PERMISSIONS
        .iter()
        .map(|(id, label, group)| PermissionView {
            id: id.to_string(),
            label: label.to_string(),
            group: group.to_string(),
        })
        .collect()
}

/// The roles of this version. In this version the owner is whoever the configuration names,
/// the people the server is shared with are members, and no one is named admin or guest yet.
pub fn roles() -> Vec<RoleView> {
    let role = |id: &str, label: &str, description: &str, permissions: &[&str]| RoleView {
        id: id.to_string(),
        label: label.to_string(),
        description: description.to_string(),
        permissions: permissions.iter().map(|p| p.to_string()).collect(),
        editable: false,
    };
    vec![
        role(
            "owner",
            "Owner",
            "Full access, including people, roles and API keys",
            &["*"],
        ),
        role(
            "admin",
            "Admin",
            "Requests, rules, settings and integrations",
            &[
                "workspace.open",
                "requests.create",
                "requests.uhd",
                "requests.all",
                "requests.approve",
                "library.edit",
                "activity.manage",
                "rules.edit",
                "settings.edit",
                "journal.read",
                "portal.open",
            ],
        ),
        role(
            "member",
            "Member",
            "Portal access and requests",
            &["portal.open", "requests.create"],
        ),
        role(
            "guest",
            "Guest",
            "Portal access without requests",
            &["portal.open"],
        ),
    ]
}

// Jobs -------------------------------------------------------------------------------------------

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

/// A job's words: its label, and what it reads in a few words.
fn job_words(pass: &str, of: &str) -> (String, String) {
    let (label, reads) = match pass {
        "titles" => (
            format!("{of} titles and files"),
            "Titles, and the files of changed titles",
        ),
        "queue" => (
            format!("{of} download queue"),
            "Queue items and their status",
        ),
        "history" => (
            format!("{of} grab history"),
            "Grabs, to match downloads to their manager",
        ),
        "downloads" => (
            format!("{of} downloads"),
            "Downloads, their manager and stuck state",
        ),
        "server" => (
            format!("{of} libraries, ratings and plays"),
            "Libraries, items, ratings, plays, editions and music",
        ),
        "requests" => (
            format!("{of} requests"),
            "Requests, accounts and discover lists",
        ),
        "ratings" => (
            format!("{of} publisher ratings"),
            "Rotten Tomatoes and other available scores for movies, shows and Discover",
        ),
        "processing" => (
            format!("{of} processing runs"),
            "Status, runs, files and events",
        ),
        "processing-rules" => ("Processing rules".to_string(), "New imports and rule sends"),
        "sessions" => (
            format!("{of} sessions"),
            "Now playing, players and delivery",
        ),
        "plays" => (format!("{of} play history"), "Plays, people and devices"),
        "music" => (
            "Music library scan".to_string(),
            "Artists, albums, covers and formats",
        ),
        "home-movies" => (
            "Video library scan".to_string(),
            "Home videos and other videos",
        ),
        "movie-folders" => ("Movie folder scan".to_string(), "Files no manager tracks"),
        "locations" => (
            "Location database".to_string(),
            "DB-IP City Lite, monthly while the download is on",
        ),
        "guides" => (
            "Guide catalog".to_string(),
            "TRaSH Guides, daily while the download is on",
        ),
        "tidy" => (
            "Play housekeeping".to_string(),
            "Title links, retention, kept addresses",
        ),
        other => (other.replace(['-', '_'], " "), ""),
    };
    (label, reads.to_string())
}

/// An integration's name, as a job's label says it: its id when the configuration has none.
pub fn integration_name(config: &Config, id: &str) -> String {
    config
        .integration(id)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// Schedules persist text. Only the two reports written here by Singularr
/// give their final UTC date a meaning. Never infer a day from the run time.
fn job_deadline(pass: &str, failed: bool, text: &str) -> Option<JobDeadline> {
    let line = text.strip_suffix(" UTC")?;
    let (stamp, format) = match pass {
        "guides" if failed => (
            line.strip_prefix("GitHub's limit of calls from this address is used up until ")?,
            "%Y-%m-%d %H:%M:%S",
        ),
        "ratings" => {
            let (summary, stamp) = line.rsplit_once(" · Ratings reads paused until ")?;
            if failed {
                summary.strip_prefix("Publisher ratings not read: ")?;
            } else {
                let (count, _) = summary.split_once(" with scores · ")?;
                count.parse::<u64>().ok()?;
            }
            (stamp, "%Y-%m-%d %H:%M")
        }
        _ => return None,
    };
    let at = chrono::NaiveDateTime::parse_from_str(stamp, format)
        .ok()?
        .and_utc();
    if at.format(format).to_string() != stamp {
        return None;
    }
    Some(JobDeadline {
        label: line.strip_suffix(stamp)?.trim_end().to_string(),
        at,
    })
}

/// One schedule of the job runtime as the Jobs page shows it, named by the pass its loop had and
/// the name of the integration it reads (`of`, empty for a job of no integration). Pure.
pub fn schedule_view(s: &ScheduleState, pass: &str, of: &str) -> JobView {
    let (label, description) = job_words(pass, of);
    let failed = s.last_error.is_some();
    // Keep the short failure description for both the text and the dated view.
    let last_detail = if failed {
        s.last_error
            .as_deref()
            .map(|e| short_reason(e).unwrap_or(e).to_string())
    } else {
        s.last_detail.clone()
    };
    JobView {
        id: s.key.clone(),
        label,
        description,
        integration: s.integration.clone(),
        every: s.every.as_secs(),
        last_run: s.last_run_at,
        last_result: s
            .last_run_at
            .map(|_| if failed { "failed" } else { "ok" }.to_string()),
        last_deadline: last_detail
            .as_deref()
            .and_then(|text| job_deadline(pass, failed, text)),
        last_detail,
        took: s.last_took_ms.map(i64::from),
        next_run: s.open.is_none().then_some(s.next_run_at),
        running: s.open.as_deref() == Some("running"),
        can_run: s.open.is_none(),
        runs: u64::try_from(s.runs).unwrap_or(0),
    }
}

// System -----------------------------------------------------------------------------------------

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
    pub backup_history: Option<crate::backup::BackupHistory>,
}

pub fn check(id: &str, label: &str, state: &str, detail: impl Into<String>) -> CheckView {
    CheckView {
        id: id.to_string(),
        label: label.to_string(),
        state: state.to_string(),
        detail: detail.into(),
    }
}

pub fn choice(id: &str, label: &str, needs: &str) -> ServiceChoice {
    ServiceChoice {
        id: id.to_string(),
        label: label.to_string(),
        needs: needs.to_string(),
    }
}

/// The worst of some states: `down` over `warn` over `ok`.
pub fn worst<'a>(states: impl IntoIterator<Item = &'a str>) -> &'static str {
    let mut out = "ok";
    for s in states {
        match s {
            "down" => return "down",
            "warn" => out = "warn",
            _ => {}
        }
    }
    out
}

/// The checks a configuration gives on its own: its warnings and the edge token.
pub fn config_checks(config: &Config) -> Vec<CheckView> {
    config_checks_with(config, None)
}

/// [`config_checks`] with a warning the configuration alone cannot give
/// ([`crate::settings::path_warning`]).
pub fn config_checks_with(config: &Config, more: Option<String>) -> Vec<CheckView> {
    let warnings: Vec<String> = config.warnings.iter().cloned().chain(more).collect();
    let mut out = vec![if warnings.is_empty() {
        check("configuration", "Configuration", "ok", "No warnings")
    } else {
        check(
            "configuration",
            "Configuration",
            "warn",
            warnings.join("; "),
        )
    }];
    out.push(
        match (
            config.bootstrap.edge_token_set,
            config.bootstrap.edge_token_placeholder,
        ) {
            (true, _) => check("edge-token", "Edge token", "ok", "Set"),
            (false, true) => check("edge-token", "Edge token", "down", "Still the placeholder"),
            // With no trusted proxy no identity header is honored, so no token is missing.
            (false, false) if config.bootstrap.trusted_proxies.is_none() => check(
                "edge-token",
                "Edge token",
                "ok",
                "Not set; no trusted proxy",
            ),
            // A listed proxy without a token: its identity headers are refused (r9-2).
            (false, false) => check(
                "edge-token",
                "Edge token",
                "down",
                "Not set; identity headers from the trusted proxy are refused",
            ),
        },
    );
    out
}

#[cfg(test)]
mod tests;
