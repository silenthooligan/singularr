//! The panels of the Settings page, in the shapes of the client's samples (`web/data/
//! integrations.json`, `integrations/<id>.json`, `libraries.json`, `people.json`, `jobs.json`,
//! `system.json`): types, the integration types and groups as data, and the pure functions that
//! build the answers. The routes are in `api::config`.

use crate::catalog::model::Library;
use crate::catalog::store::LibraryHoldings;
use crate::core::checks::Check;
use crate::core::config::{Config, Integration, IntegrationType, redact_url};
use crate::core::model::Grant;
use crate::core::outbound::short_reason;
use crate::core::runtime::ScheduleState;
use crate::engines::access::{
    AI, AI_NAME, OPENSUBTITLES, OPENSUBTITLES_NAME, WHISPER, WHISPER_NAME,
};
use crate::engines::model::IntegrationView;
use crate::engines::store::EngineStateRow;
use crate::metadata::model::ProviderInfo;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use singularr_core::Policy;
pub use singularr_platform::api::administration::{
    CacheView, JobDeadline, JobView, JobsPanel, Started,
};
use singularr_sdk::manifest::{Group, Manifest, Maturity};
use std::collections::BTreeMap;

// Integrations -----------------------------------------------------------------------------------

pub use singularr_platform::api::integrations::{
    AccessWord, CheckEntry, IntegrationDetail, IntegrationGroup, IntegrationKind, IntegrationPanel,
    IntegrationPanels, IntegrationPatch, IntegrationTest, TypeField,
};

/// Whether this version imports a completed download into a Native library itself. False
/// until Native import lands: on the Native path a completed download stays in the download
/// client.
pub const NATIVE_IMPORT: bool = false;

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

/// Every type a page offers, with the metadata providers, as data. A retired type is left out.
pub fn kinds() -> Vec<IntegrationKind> {
    let offered: Vec<&Manifest> = crate::engines::manifests::ALL
        .iter()
        .copied()
        .filter(|m| m.maturity != Maturity::Retired)
        .collect();
    kinds_in(&offered)
}

/// These types, each as its manifest states it, then the metadata providers.
pub fn kinds_in(types: &[&Manifest]) -> Vec<IntegrationKind> {
    let mut out: Vec<IntegrationKind> = types.iter().map(|m| kind_of(m)).collect();
    let groups = |id: &str| match id {
        OPENSUBTITLES => Group::Subtitles,
        WHISPER => Group::Speech,
        AI => Group::Ai,
        _ => Group::Metadata,
    };
    for (id, label, description, reads, writes, field, secret) in [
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
            &[][..],
            "token",
            "Read access token",
        ),
        (
            "tvdb",
            "TVDB",
            "Episode order and numbering",
            &["Series and seasons"][..],
            &[][..],
            "key",
            "API key",
        ),
        (
            OPENSUBTITLES,
            OPENSUBTITLES_NAME,
            "Missing subtitles for library videos",
            &["Subtitles by title, episode and file"][..],
            &["Download subtitles within the account's daily allowance"][..],
            "key",
            "API key",
        ),
        (
            WHISPER,
            WHISPER_NAME,
            "Subtitles made from a video's sound",
            &["The language spoken in a video"][..],
            &["Make subtitles from a video's sound"][..],
            "address",
            "Address",
        ),
        (
            AI,
            AI_NAME,
            "Subtitles translated by a language model",
            &["Models"][..],
            &["Translate subtitles into another language"][..],
            "address",
            "Address",
        ),
    ] {
        out.push(IntegrationKind {
            kind: id.to_string(),
            label: label.to_string(),
            group: groups(id).id().to_string(),
            description: description.to_string(),
            max: Some(1),
            available: true,
            reads: reads.iter().map(|r| r.to_string()).collect(),
            writes: writes.iter().map(|w: &&str| w.to_string()).collect(),
            selects_connected: false,
            fields: vec![type_field(
                field,
                secret,
                if field == "address" { "url" } else { "secret" },
                None,
                if groups(id) == Group::Metadata {
                    "Read from an environment variable"
                } else {
                    ""
                },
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
/// a record, so it has no sync jobs. Only an explicit test establishes health.
pub fn provider_panel(
    id: &str,
    name: &str,
    configured: bool,
    needs: Option<&str>,
    host: &str,
    checks: &[Check],
) -> IntegrationPanel {
    let kind = kinds().into_iter().find(|k| k.kind == id);
    let checks = if configured { checks } else { &[] };
    let last = checks.first();
    let (state, detail) = match last {
        Some(c) if c.ok => ("ok", "Connection verified".to_string()),
        Some(_) => ("down", "Connection test failed".to_string()),
        // The API keeps its existing three states. A configured provider without a check
        // has no last_check and the desktop displays Configured, not a health verdict.
        None if configured => ("ok", "Configured".to_string()),
        None => (
            "warn",
            needs.map_or_else(
                || "Not configured".to_string(),
                |var| format!("Not configured: {var} is not set"),
            ),
        ),
    };
    IntegrationPanel {
        id: id.to_string(),
        kind: id.to_string(),
        group: kind
            .as_ref()
            .map_or(Group::Metadata.id().to_string(), |k| k.group.clone()),
        name: name.to_string(),
        role: kind
            .as_ref()
            .map(|k| k.description.clone())
            .unwrap_or_default(),
        state: state.to_string(),
        detail,
        version: None,
        address: Some(format!("https://{host}")),
        source: if configured { "environment" } else { "default" }.to_string(),
        env: needs.map(str::to_string),
        file: None,
        editable: false,
        configured,
        last_check: last.map(|c| c.at),
        last_sync: None,
        latency_ms: last.and_then(|c| i32::try_from(c.ms).ok()),
        latency: checks
            .iter()
            .rev()
            .filter_map(|c| i32::try_from(c.ms).ok())
            .collect(),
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

/// A service the owner brings, as an integration: OpenSubtitles.com, the Whisper service or the AI
/// service. It is a provider that also has an action, and it can be connected on the page unless the
/// environment names it.
pub fn service_panel(
    config: &Config,
    id: &str,
    access: &crate::engines::access::AccessState,
    checks: &[Check],
) -> IntegrationPanel {
    let (name, address) = match id {
        OPENSUBTITLES => (
            OPENSUBTITLES_NAME,
            (config.opensubtitles.missing().is_none())
                .then(|| format!("https://{}", singularr_sdk::subtitles::OPENSUBTITLES_HOST)),
        ),
        WHISPER => (
            WHISPER_NAME,
            config.whisper.as_ref().map(|w| redact_url(&w.url)),
        ),
        _ => (AI_NAME, config.ai.as_ref().map(|a| redact_url(&a.url))),
    };
    let connected = address.is_some();
    let pinned = crate::engines::service_connection::pinned(config, id);
    let actions = access.action_views();
    let mut panel = IntegrationPanel {
        writes: actions.iter().map(|a| a.label.clone()).collect(),
        access: access.access.as_str().to_string(),
        access_source: access.source.to_string(),
        actions,
        ..provider_panel(id, name, connected, None, "", checks)
    };
    panel.address = address;
    panel.editable = !pinned;
    if pinned {
        panel.source = "environment".to_string();
        panel.env = config
            .opensubtitles
            .missing()
            .filter(|_| id == OPENSUBTITLES)
            .map(str::to_string);
        if let Some(var) = &panel.env {
            panel.detail = format!("Not configured: {var} is not set");
        }
    } else if connected {
        panel.source = "saved".to_string();
    } else {
        panel.source = "default".to_string();
        panel.detail = "Not connected".to_string();
    }
    panel
}

/// TMDB or TVDB as an integration. Its key is saved on the page, unless the environment names it.
pub fn metadata_panel(
    config: &Config,
    source: &ProviderInfo,
    checks: &[Check],
) -> IntegrationPanel {
    let pinned = crate::engines::service_connection::pinned(config, &source.id);
    let needs = source.needs.as_deref().filter(|_| pinned);
    let connected = source.configured;
    let mut panel = provider_panel(
        &source.id,
        &source.name,
        connected,
        needs,
        &source.host,
        checks,
    );
    panel.editable = !pinned;
    if !pinned && connected {
        panel.source = "saved".to_string();
    } else if !connected {
        panel.detail = "Not connected".to_string();
    }
    panel
}

// Libraries --------------------------------------------------------------------------------------

/// One library, as the Settings page lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPanel {
    /// The catalog's underlying server section, independent of an owner's display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_library: Option<String>,
    /// The library id of the assigned manager in the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_library: Option<String>,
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
    /// Folders of a movie or show library Singularr reads whose title it does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unnamed: Option<i64>,
    /// Videos of such a library that could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<i64>,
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
    /// Archived libraries that can come back; for those who may configure libraries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archived: Vec<super::defined_libraries::ArchivedLibrary>,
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
            source_library: section.map(|s| s.id.clone()),
            manager_library: Some(l.id.clone()),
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
            unnamed: None,
            unread: None,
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
                    source_library: Some(s.id.clone()),
                    manager_library: None,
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
                    unnamed: None,
                    unread: None,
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
    ("portal.open", "Request site access", "Request site"),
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
        "check" => (format!("{of} check"), "Whether it answers, and its version"),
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
        "library-files" => (
            "Library folder scan".to_string(),
            "Movie and show files, and what each one holds",
        ),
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

pub use singularr_platform::api::integrations::{
    CheckView, ServiceChoice, ServiceView, SystemLinks, SystemPaths, SystemView,
};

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
