//! One typed configuration, read once at startup.
//!
//! Every variable the program reads is listed here and in the README. A value that is empty or
//! still the placeholder `CHANGEME` counts as unset, so a fresh `.env` starts without calling
//! an engine with a wrong key.
//!
//! The connections are **integrations**: typed (`plex`, `radarr`, `sonarr`,
//! the download clients `qbittorrent`, `transmission`, `deluge`, `sabnzbd` and `nzbget`,
//! `prowlarr`, `jackett`, `tdarr`, `seerr`, `tautulli`), any number per type, each with an id, a display name,
//! an address and a secret. The code names no instance. A simple install lists them in the
//! environment, one per type (`RADARR_URL` and `RADARR_API_KEY`); a larger one lists them in
//! the instance file named by `SINGULARR_INSTANCE` (`singularr.toml`), which names each secret's
//! variable and never holds a secret itself. The workspace names and public addresses are configuration too.
//!
//! What Singularr may do with each action of an integration can be fixed here too:
//! `<TYPE>_ACCESS` in the environment form, `access` on the integration in the instance file.
//! Each takes `read`, `act` (every action of the type) or a comma list of action ids. Left out,
//! each action has what the owner saved in the interface, else `read`.
//!
//! The bootstrap is the platform's (`singularr_platform::config`): the database, the instance
//! file's path, the owners and the edge, the time limit of a call and the face. Its names keep
//! their paths here. The parsing knows no manifest of its own: it reads each type's facts from
//! the table it is handed ([`Manifests`]). The engines hold the table and the constructors that
//! pass it (`Config::from`, `Config::with_instance`).

use super::outbound::Grant;
pub use singularr_platform::config::{
    Bootstrap, ConfigError, Env, Face, NOT_AN_ADDRESS, PLACEHOLDER, ProcessEnv, redact_url,
};
use singularr_platform::config::{seconds, set};
use singularr_sdk::manifest::Manifest;
use std::fmt;
use std::path::Path;
use std::time::Duration;

/// The kinds of integration this version knows. Each has a manifest (`engines::manifests`). The
/// parsing reads it from the table it is handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IntegrationType {
    Plex,
    /// A Jellyfin server, read through its HTTP API with an API key.
    Jellyfin,
    /// An Emby server, read through its HTTP API with an API key.
    Emby,
    Radarr,
    Sonarr,
    Qbittorrent,
    Transmission,
    Deluge,
    Sabnzbd,
    Nzbget,
    Prowlarr,
    /// Jackett: an indexer manager as Prowlarr is, for torrents alone.
    Jackett,
    Tdarr,
    /// A service that stages files for a worker and imports what the worker made. Retired.
    Bridge,
    Seerr,
    /// Tautulli: the media server's plays, kept for years, with durations and delivery.
    Tautulli,
    /// Bazarr, Maintainerr and Cleanuparr do one of Singularr's own jobs beside it.
    Bazarr,
    Maintainerr,
    Cleanuparr,
}

impl IntegrationType {
    pub const ALL: &[IntegrationType] = &[
        IntegrationType::Plex,
        IntegrationType::Jellyfin,
        IntegrationType::Emby,
        IntegrationType::Radarr,
        IntegrationType::Sonarr,
        IntegrationType::Qbittorrent,
        IntegrationType::Transmission,
        IntegrationType::Deluge,
        IntegrationType::Sabnzbd,
        IntegrationType::Nzbget,
        IntegrationType::Prowlarr,
        IntegrationType::Jackett,
        IntegrationType::Tdarr,
        IntegrationType::Bridge,
        IntegrationType::Seerr,
        IntegrationType::Tautulli,
        IntegrationType::Bazarr,
        IntegrationType::Maintainerr,
        IntegrationType::Cleanuparr,
    ];

    /// The type's id, as the instance file and the API name it. Its manifest names it too
    /// (`engines::manifests` holds the two to one id).
    pub fn as_str(self) -> &'static str {
        match self {
            IntegrationType::Plex => "plex",
            IntegrationType::Jellyfin => "jellyfin",
            IntegrationType::Emby => "emby",
            IntegrationType::Radarr => "radarr",
            IntegrationType::Sonarr => "sonarr",
            IntegrationType::Qbittorrent => "qbittorrent",
            IntegrationType::Transmission => "transmission",
            IntegrationType::Deluge => "deluge",
            IntegrationType::Sabnzbd => "sabnzbd",
            IntegrationType::Nzbget => "nzbget",
            IntegrationType::Prowlarr => "prowlarr",
            IntegrationType::Jackett => "jackett",
            IntegrationType::Tdarr => "tdarr",
            IntegrationType::Bridge => "bridge",
            IntegrationType::Seerr => "seerr",
            IntegrationType::Tautulli => "tautulli",
            IntegrationType::Bazarr => "bazarr",
            IntegrationType::Maintainerr => "maintainerr",
            IntegrationType::Cleanuparr => "cleanuparr",
        }
    }

    pub fn parse(text: &str) -> Option<IntegrationType> {
        let t = text.trim().to_ascii_lowercase();
        IntegrationType::ALL
            .iter()
            .copied()
            .find(|k| k.as_str() == t)
            .or_else(|| (t == "qbit").then_some(IntegrationType::Qbittorrent))
    }

    /// The managers: services that keep a library of their own and search, grab and import for
    /// it. A configured one selects the Connected path. Seerr is not one: it takes requests and
    /// gives ratings on either path.
    pub fn external_manager(self) -> bool {
        matches!(self, Self::Radarr | Self::Sonarr)
    }

    /// The indexer managers: services with indexers of their own, all searched through them.
    pub fn manages_indexers(self) -> bool {
        matches!(self, Self::Prowlarr | Self::Jackett)
    }

    /// Whether a search can ask this source live: `direct`, the indexers added here, or the
    /// type of an indexer manager.
    pub fn live_source(word: &str) -> bool {
        word == "direct"
            || Self::ALL
                .iter()
                .any(|k| k.manages_indexers() && k.as_str() == word)
    }

    /// The download client of this type, for a type that is one.
    pub fn client(self) -> Option<ClientKind> {
        ClientKind::ALL
            .into_iter()
            .find(|c| c.integration() == self)
    }

    /// The media server types: the servers that hold the libraries and play them.
    pub fn serves_media(self) -> bool {
        MediaServerKind::of(self).is_some()
    }
}

/// What the start says while nothing fetches downloads.
pub const NO_DOWNLOAD_CLIENT: &str = "No download client";

/// Where the parsing finds each type's manifest: the engines' table
/// (`engines::manifests::MANIFESTS`).
#[derive(Clone, Copy)]
pub struct Manifests(pub fn(IntegrationType) -> &'static Manifest);

impl Manifests {
    /// The manifest of a type.
    pub fn of(self, kind: IntegrationType) -> &'static Manifest {
        (self.0)(kind)
    }
}

/// One configured connection. The secret is never printed: the printout says whether it is
/// set and from which variable.
#[derive(Clone, PartialEq, Eq)]
pub struct Integration {
    /// Lower case letters, digits and `-`; unique. The environment form uses the type name.
    pub id: String,
    pub kind: IntegrationType,
    pub name: String,
    pub role: String,
    /// The base address, without a trailing `/`.
    pub url: Option<String>,
    /// Where people open the service's web app, for the links to its items (Jellyfin, Emby) and
    /// to its own screen (Tdarr): `<PREFIX>_WEB_URL` or the instance file's `web_url`. `None`: at
    /// `url`.
    pub web_url: Option<String>,
    /// The sign-in name (qBittorrent, Transmission, NZBGet).
    pub user: Option<String>,
    pub secret: Option<String>,
    /// The variable the secret is read from.
    pub secret_var: String,
    /// The variable of the address, for messages: `RADARR_URL`, or the instance file.
    pub url_var: String,
    /// What the environment or the instance file says Singularr may do with it. `None`: neither
    /// says, and the access is the one saved in the interface, else `read`.
    pub access: Option<Grant>,
    /// What says so, for messages: the variable of the environment form (`BRIDGE_ACCESS`), or
    /// the integration's `access` in the instance file.
    pub access_var: String,
    /// `environment` or `instance file`.
    pub source: &'static str,
    /// Its type runs without a secret (its manifest's `secret.optional`): an address alone is a
    /// usable integration.
    pub secret_optional: bool,
    /// Opt-in from an instance file. The endpoint and read-only access stay fixed.
    pub workspace_key: Option<WorkspaceKey>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct WorkspaceKey {
    pub name_editable: bool,
    pub revision: i64,
}

impl Integration {
    fn usable_url(&self) -> bool {
        self.url.is_some()
            && (self.kind != IntegrationType::Plex
                || visible_plex_url(self.url.as_deref(), self.secret.as_deref()).is_some())
    }

    /// Address and (where the type needs one) secret are set, so the integration is asked.
    pub fn configured(&self) -> bool {
        self.usable_url() && (self.secret.is_some() || self.secret_optional)
    }

    pub fn configured_manager(&self) -> bool {
        self.kind.external_manager() && self.configured()
    }

    /// Why an integration is not configured, in words. `None` when it is.
    pub fn missing(&self) -> Option<String> {
        if self.url.is_none() {
            Some(format!("{} is not set", self.url_var))
        } else if !self.usable_url() {
            Some("Use a Plex base address without credentials, a query or a fragment".into())
        } else if self.secret.is_none() && !self.secret_optional {
            Some(if self.workspace_key.is_some() {
                "Set the API key in Manage and restart Singularr".to_owned()
            } else {
                format!("{} is not set", self.secret_var)
            })
        } else {
            None
        }
    }
}

pub(crate) fn integration_warnings(path: &str, entries: &[Integration]) -> Vec<String> {
    let mut warnings = Vec::new();
    if path == "connected" && !entries.iter().any(Integration::configured_manager) {
        warnings.push(
            "SINGULARR_MANAGEMENT_PATH is connected, but neither Radarr nor Sonarr is configured: \
             the Connected stack needs one for the catalog, search and import"
                .into(),
        );
    }
    for i in entries {
        if let Some(why) = i.missing() {
            warnings.push(format!(
                "Integration {} ({}) not configured: {why}",
                i.id,
                i.kind.as_str()
            ));
        }
    }
    warnings
}

pub use singularr_connector_managers::ArrKind;

/// One Radarr or Sonarr integration, as the arr adapter takes it. `url` and `api_key` are both
/// set or the engine is not configured.
#[derive(Clone, PartialEq, Eq)]
pub struct ArrConfig {
    /// The integration id, which is the engine id everywhere.
    pub id: String,
    pub kind: ArrKind,
    /// The library this integration manages. Until libraries come from the media server it is
    /// the integration's own library, with the integration's id.
    pub library: String,
    pub url: Option<String>,
    pub api_key: Option<String>,
}

impl ArrConfig {
    pub fn configured(&self) -> bool {
        self.url.is_some() && self.api_key.is_some()
    }
}

/// The kinds of media server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaServerKind {
    Plex,
    Jellyfin,
    Emby,
}

impl MediaServerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaServerKind::Plex => "plex",
            MediaServerKind::Jellyfin => "jellyfin",
            MediaServerKind::Emby => "emby",
        }
    }

    /// The media server kind of an integration type. `None` for a type that is no media server.
    pub fn of(kind: IntegrationType) -> Option<MediaServerKind> {
        match kind {
            IntegrationType::Plex => Some(MediaServerKind::Plex),
            IntegrationType::Jellyfin => Some(MediaServerKind::Jellyfin),
            IntegrationType::Emby => Some(MediaServerKind::Emby),
            _ => None,
        }
    }
}

/// One media server integration (a Plex, Jellyfin or Emby server), as its adapter takes it:
/// its address and its secret (Plex's token, the API key of Jellyfin and Emby).
#[derive(Clone, PartialEq, Eq)]
pub struct MediaServerConfig {
    pub id: String,
    pub kind: MediaServerKind,
    pub url: Option<String>,
    pub secret: Option<String>,
    /// Where people open a Jellyfin or Emby server's web app, when that is not `url`: the
    /// address of the links to its items.
    pub web_url: Option<String>,
}

impl MediaServerConfig {
    /// An address eligible for both adapter construction and outbound registration. Reject
    /// a legacy Plex URL carrying credentials before its prefix can appear in a rule or log.
    pub(crate) fn endpoint(&self) -> Option<String> {
        if self.kind == MediaServerKind::Plex {
            visible_plex_url(self.url.as_deref(), self.secret.as_deref())
        } else {
            self.url.clone()
        }
    }

    pub fn configured(&self) -> bool {
        self.secret.is_some() && self.endpoint().is_some()
    }
}

/// The kinds of download client: three for torrents, two for usenet downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientKind {
    Qbittorrent,
    Transmission,
    Deluge,
    Sabnzbd,
    Nzbget,
}

impl ClientKind {
    pub const ALL: [ClientKind; 5] = [
        ClientKind::Qbittorrent,
        ClientKind::Transmission,
        ClientKind::Deluge,
        ClientKind::Sabnzbd,
        ClientKind::Nzbget,
    ];

    pub fn integration(self) -> IntegrationType {
        match self {
            ClientKind::Qbittorrent => IntegrationType::Qbittorrent,
            ClientKind::Transmission => IntegrationType::Transmission,
            ClientKind::Deluge => IntegrationType::Deluge,
            ClientKind::Sabnzbd => IntegrationType::Sabnzbd,
            ClientKind::Nzbget => IntegrationType::Nzbget,
        }
    }

    pub fn as_str(self) -> &'static str {
        self.integration().as_str()
    }

    /// It downloads from usenet servers (SABnzbd, NZBGet).
    pub fn usenet(self) -> bool {
        matches!(self, ClientKind::Sabnzbd | ClientKind::Nzbget)
    }
}

/// One download client integration, as its adapter takes it. Whether it is asked is the
/// engines' (`engines::clients`), as its type's manifest says.
#[derive(Clone, PartialEq, Eq)]
pub struct DownloadClientConfig {
    /// The integration id.
    pub id: String,
    pub kind: ClientKind,
    pub url: Option<String>,
    /// The sign-in name, for a client that takes one.
    pub user: Option<String>,
    /// Its password, or SABnzbd's API key.
    pub secret: Option<String>,
}

/// The Seerr integration the requests are read from.
#[derive(Clone, PartialEq, Eq)]
pub struct SeerrConfig {
    pub id: String,
    pub url: String,
    pub api_key: Option<String>,
}

impl SeerrConfig {
    pub fn configured(&self) -> bool {
        self.api_key.is_some()
    }
}

/// The kinds of processing integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessorKind {
    Tdarr,
    Bridge,
}

impl ProcessorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProcessorKind::Tdarr => "tdarr",
            ProcessorKind::Bridge => "bridge",
        }
    }
}

/// One processing integration (a Tdarr, a bridge in front of one), as its adapter takes it.
#[derive(Clone, PartialEq, Eq)]
pub struct ProcessorConfig {
    /// The integration id.
    pub id: String,
    pub kind: ProcessorKind,
    pub url: Option<String>,
    /// The service's key, when it asks for one: Tdarr's for every call, the bridge's for the
    /// calls that change something.
    pub api_key: Option<String>,
}

impl ProcessorConfig {
    pub fn configured(&self) -> bool {
        self.url.is_some()
    }
}

/// The Tautulli integration plays are imported from: its address and its key. The key travels
/// in the query string of every call, so it is never printed and never put in an error.
#[derive(Clone, PartialEq, Eq)]
pub struct TautulliConfig {
    pub id: String,
    pub url: Option<String>,
    pub api_key: Option<String>,
}

impl TautulliConfig {
    pub fn configured(&self) -> bool {
        self.url.is_some() && self.api_key.is_some()
    }
}

/// The request rules Singularr shows on each request. They mirror seerr-bridge (the season
/// gate) and Maintainerr (the friend-request cleanup); Singularr applies neither in stage 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRulesConfig {
    /// The owner's Seerr accounts, by Seerr user id, from `SINGULARR_REQUEST_OWNERS` (`1`).
    /// They are exempt from both rules. Ids, not names, as seerr-bridge's
    /// `SEERR_EXEMPT_USER_IDS`: a user can change their own display name.
    pub owners: Vec<i64>,
    /// Seasons of one show a friend may hold at a time (seerr-bridge `SEERR_MAX_SEASONS`).
    pub max_seasons: usize,
    /// Whether the season gate and the cleanup act (`SINGULARR_REQUEST_SEASON_GATE`).
    pub season_gate: bool,
}

/// The names and public addresses of this installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The workspace's name (`SINGULARR_WORKSPACE_NAME`). Default `Singularr`.
    pub name: String,
    /// The portal's name (`SINGULARR_PORTAL_NAME`). Default `Singularr Requests`.
    pub portal: String,
    /// The workspace's public address (`SINGULARR_OWNER_URL`), linked for the owner on the
    /// portal.
    pub url: Option<String>,
    /// The portal's public address (`SINGULARR_REQUESTS_PUBLIC_URL`).
    pub portal_url: Option<String>,
    /// Where the workspace's Sign out leads (`SINGULARR_SIGN_OUT_URL`): the sign-out address of
    /// the proxy that signs people in. Unset: the workspace offers no Sign out.
    pub sign_out_url: Option<String>,
}

/// A mount a kind of library takes its folders from (music, home videos, other videos): where it
/// is mounted in the container, whether the environment names it, and how often the libraries of
/// the kind are scanned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderConfig {
    pub root: String,
    /// The environment names the folder; else it is the default.
    pub from_environment: bool,
    pub interval: Duration,
}

/// The variables shown where they are used rather than as settings: each kind's mount on the
/// libraries of the kind, the movie scan's folders on the movie libraries that hold them, and the
/// completed downloads folder on each download client.
pub const SHOWN_WHERE_USED: [&str; 8] = [
    "SINGULARR_NATIVE_MOVIE_ROOT",
    "SINGULARR_NATIVE_SHOW_ROOT",
    "SINGULARR_NATIVE_DOWNLOAD_ROOT",
    "SINGULARR_NATIVE_IMPORT_ROOT",
    "SINGULARR_MUSIC_ROOT",
    "SINGULARR_HOME_MOVIES_ROOT",
    "SINGULARR_VIDEOS_ROOT",
    "SINGULARR_MOVIE_ROOTS",
];

/// The movie folders the catalog's read-only scan looks in for files no engine tracks (other
/// editions already on disk): the roots, as the engines name them and as they are mounted,
/// and how often. No roots: the scan is off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieFoldersConfig {
    pub roots: Vec<String>,
    pub interval: Duration,
}

/// The mounts the libraries Singularr runs take their folders from, movies and shows each on one or
/// several, and the folders imports read: the one finished downloads lie in, and any further ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeStorageRoots {
    pub movies: Vec<String>,
    pub shows: Vec<String>,
    pub downloads: Option<String>,
    pub imports: Vec<String>,
}

impl NativeStorageRoots {
    /// The mounts of a library of this kind.
    pub fn of(&self, kind: &str) -> &[String] {
        match kind {
            "movie" => &self.movies,
            "show" => &self.shows,
            _ => &[],
        }
    }

    /// The folders an import may read, the finished downloads' first.
    pub fn given(&self) -> Vec<String> {
        self.downloads
            .iter()
            .chain(&self.imports)
            .cloned()
            .collect()
    }
}

/// A local container directory, never a network URL or an authority with credentials.
pub(super) fn storage_path(value: &str) -> bool {
    value.starts_with('/')
        && !value.starts_with("//")
        && !value.contains("://")
        && value.split('/').any(|part| !part.is_empty())
        && !value.split('/').any(|part| matches!(part, "." | ".."))
        && !value.chars().any(char::is_control)
}

fn native_root(env: &dyn Env, key: &'static str) -> Result<Option<String>, ConfigError> {
    let Some(value) = set(env, key) else {
        return Ok(None);
    };
    if !storage_path(&value) {
        return Err(ConfigError::Invalid(
            key,
            "use an absolute folder path inside the workspace container".into(),
        ));
    }
    Ok(Some(value.trim_end_matches('/').to_owned()))
}

/// Mounts of one kind of library, separated by commas. None lies in another: a folder has one mount.
fn native_roots(env: &dyn Env, key: &'static str) -> Result<Vec<String>, ConfigError> {
    let mut roots: Vec<String> = Vec::new();
    for value in set(env, key).unwrap_or_default().split(',') {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if !storage_path(value) {
            return Err(ConfigError::Invalid(
                key,
                "use absolute folder paths inside the workspace container, separated by commas"
                    .into(),
            ));
        }
        let root = value.trim_end_matches('/').to_owned();
        let within = |inner: &str, outer: &str| {
            inner
                .strip_prefix(outer)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if roots.iter().any(|r| within(r, &root) || within(&root, r)) {
            return Err(ConfigError::Invalid(
                key,
                "name each folder once, and none that lies in another".into(),
            ));
        }
        roots.push(root);
    }
    Ok(roots)
}

/// The further folders an import may read. None is the finished downloads' folder or holds it: that
/// one is given already.
fn import_roots(env: &dyn Env) -> Result<Vec<String>, ConfigError> {
    const KEY: &str = "SINGULARR_NATIVE_IMPORT_ROOT";
    let roots = native_roots(env, KEY)?;
    let downloads = native_root(env, "SINGULARR_NATIVE_DOWNLOAD_ROOT")?;
    if let Some(downloads) = downloads
        && roots
            .iter()
            .any(|r| Path::new(r).starts_with(&downloads) || Path::new(&downloads).starts_with(r))
    {
        return Err(ConfigError::Invalid(
            KEY,
            "name no folder that is, holds or lies in the finished downloads' folder".into(),
        ));
    }
    Ok(roots)
}

/// How often each engine is asked. The engines are shared production services, so the
/// defaults are slow on purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConfig {
    pub enabled: bool,
    pub titles: Duration,
    pub files_full: Duration,
    pub files_concurrency: usize,
    pub queue: Duration,
    /// Every download client: its downloads.
    pub downloads: Duration,
    pub history: Duration,
    pub history_max_pages: u32,
    pub jitter: Duration,
    /// Every request on the Seerr integration.
    pub requests: Duration,
    /// Each media server: sections, items, music.
    pub server: Duration,
    /// The processing services: their jobs and their state.
    pub processing: Duration,
}

/// Search: built in (PostgreSQL) always; Meilisearch in front of it when an address and a
/// key are both set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchConfig {
    /// `SINGULARR_SEARCH_URL`: the Meilisearch address, without a trailing `/`.
    pub url: Option<String>,
    /// `SINGULARR_SEARCH_KEY`: a Meilisearch key that may write documents and settings.
    pub key: Option<String>,
    /// `SINGULARR_SEARCH_PREFIX`, default `singularr_`: every index name starts with it.
    pub prefix: String,
    /// `SINGULARR_SEARCH_INDEX_SECS`, default 900, floor 60: the full index pass.
    pub interval: Duration,
}

impl SearchConfig {
    pub(crate) fn prefix_warning(&self) -> Option<&'static str> {
        let p = &self.prefix;
        let valid = !p.is_empty()
            && p.len() <= 64
            && p.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'));
        (!valid).then_some("SINGULARR_SEARCH_PREFIX must be 1 to 64 ASCII letters, digits, hyphens or underscores. Built-in search is in use.")
    }

    /// The Meilisearch address and key, when both are set.
    pub fn meilisearch(&self) -> Option<(&str, &str)> {
        self.prefix_warning()
            .is_none()
            .then_some((self.url.as_deref()?, self.key.as_deref()?))
    }
}

/// Locations (`core::geoip`): a database file of the operator's, or the monthly download of
/// DB-IP's City Lite into the data directory. The download is on unless turned off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeoIpConfig {
    /// `SINGULARR_GEOIP_PATH`: a MaxMind DB file to place addresses with. Set, nothing is
    /// downloaded.
    pub path: Option<String>,
    /// `SINGULARR_GEOIP_DOWNLOAD`: `on` downloads the database, `off` does not. Unset, the
    /// setting in Settings decides, on by default.
    pub download: Option<bool>,
    /// `SINGULARR_DATA_DIR`, default `/data`: where Singularr keeps the files it downloads.
    pub data_dir: String,
}

impl GeoIpConfig {
    /// The database may be downloaded: no file of the operator's is named and the environment
    /// does not turn the download off. Whether it is, the download setting says
    /// (`plays::locations`), on unless the owner turns it off.
    pub fn may_download(&self) -> bool {
        self.path.is_none() && self.download != Some(false)
    }
}

/// The guide catalog (`guides`): TRaSH Guides read from GitHub, or a folder of the operator's
/// in the same layout. The download is on unless turned off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidesConfig {
    /// `SINGULARR_GUIDES_PATH`: a folder that holds `metadata.json` at its root. Set, nothing
    /// is downloaded. The folder a pass reads is [`GuidesConfig::reads_folder`].
    pub folder: Option<String>,
    /// `SINGULARR_GUIDES_DOWNLOAD`: `on` downloads the catalog, `off` does not. Unset, the
    /// setting in Settings decides, on by default.
    pub download: Option<bool>,
    /// `SINGULARR_GUIDES_REPOSITORY`: the owner and the repository on GitHub.
    pub repository: String,
    /// `SINGULARR_GUIDES_BRANCH`: the branch whose commit is read.
    pub branch: String,
    /// A setting of the catalog's place does not hold: a repository that is no owner and
    /// repository, a branch that is no branch name, a folder that is no absolute path of a
    /// folder that is there. One warning names it. Nothing is downloaded and no folder is read:
    /// the catalog is off until the setting is mended, for the pass, the routes and the
    /// allowlist alike.
    pub off: bool,
}

impl GuidesConfig {
    pub const REPOSITORY: &'static str = "TRaSH-Guides/Guides";
    pub const BRANCH: &'static str = "master";

    /// The catalog may be downloaded: no folder is named, the environment does not turn the
    /// download off and every setting of its place holds. Whether it is, the download setting
    /// says (`guides::reads`), on unless the owner turns it off.
    pub fn may_download(&self) -> bool {
        !self.off && self.folder.is_none() && self.download != Some(false)
    }

    /// The folder a pass reads in place of the download. None where no folder is named. None
    /// too where a setting of the catalog's place does not hold.
    pub fn reads_folder(&self) -> Option<&str> {
        if self.off {
            None
        } else {
            self.folder.as_deref()
        }
    }

    /// Why a folder named for the catalog cannot be one. None: it is an absolute path of a
    /// folder that is there.
    fn bad_folder(path: &str) -> Option<&'static str> {
        let path = std::path::Path::new(path);
        if !path.is_absolute() {
            return Some("is no absolute path");
        }
        match std::fs::metadata(path) {
            Ok(found) if found.is_dir() => None,
            Ok(_) => Some("is no folder"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some("is not there"),
            Err(_) => Some("cannot be read"),
        }
    }
}

/// The portal's database role, kept by the full process at each start (`requests::role`).
#[derive(Clone, PartialEq, Eq)]
pub struct PortalRoleConfig {
    /// `SINGULARR_REQUESTS_DB_ROLE`: the role's name. Unset, the login of
    /// `SINGULARR_REQUESTS_DATABASE_URL` when no password is set, else the role
    /// `deploy/requests-role.sql` names.
    pub role: Option<String>,
    /// `SINGULARR_REQUESTS_DB_PASSWORD`: the role's password, the one in the portal's
    /// `SINGULARR_REQUESTS_DATABASE_URL`. Unset, a role that already serves the site keeps its
    /// password and gets the grants of this version.
    pub password: Option<String>,
}

/// The login a database address signs in as, when it names one that is a plain role name.
fn login_of(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (login, _) = authority.rsplit_once('@')?;
    let name = login.split(':').next()?;
    plain_role_name(name).then(|| name.to_string())
}

/// The variable that says where the request site listens inside the full process, or `off`.
pub const REQUESTS_LISTEN_VAR: &str = "SINGULARR_REQUESTS_LISTEN";

/// Where the request site listens inside the full process when [`REQUESTS_LISTEN_VAR`] is not
/// set.
pub const REQUESTS_LISTEN: &str = "0.0.0.0:3001";

/// The request site inside the full process: the routes of Singularr Requests on a port of their
/// own, so one container serves the workspace and the site. The address a visitor comes by
/// decides at the proxy in front which port they reach; no header chooses between the two here.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RequestsSite {
    /// The site has no address (`SINGULARR_REQUESTS_PUBLIC_URL`), or [`REQUESTS_LISTEN_VAR`] is
    /// `off`.
    Off,
    /// The site has an address and this process no database login for it
    /// (`SINGULARR_REQUESTS_DB_PASSWORD`, `SINGULARR_REQUESTS_DATABASE_URL`): a process of its own
    /// serves it (`SINGULARR_FACE=requests`), or none does.
    NoLogin,
    /// This process serves it.
    Here(SiteConfig),
}

/// What the request site inside the full process is served with.
#[derive(Clone, PartialEq, Eq)]
pub struct SiteConfig {
    /// Where it listens ([`REQUESTS_LISTEN_VAR`], [`REQUESTS_LISTEN`] when it is not set).
    pub listen: std::net::SocketAddr,
    /// Its public origin (`SINGULARR_REQUESTS_PUBLIC_URL`), no path.
    pub public_url: String,
    pub login: SiteLogin,
    /// `SINGULARR_REQUESTS_SESSION_SECRET`. Unset, the secret derived from the installation's
    /// key.
    pub session_secret: Option<String>,
    /// `SINGULARR_REQUESTS_TRUSTED_PROXY_IPS`. Unset, the workspace's proxies
    /// (`SINGULARR_TRUSTED_PROXY_IPS`): one proxy in front of both is the common setup. On the
    /// site a listed proxy names the client its limits count, and nobody's identity.
    pub trusted_proxies: Vec<std::net::IpAddr>,
    pub db_max_connections: u32,
}

/// The request site's database login inside the full process. Never the owner's: the site reads
/// its views and makes its inserts as the role of `deploy/requests-role.sql`, here too.
#[derive(Clone, PartialEq, Eq)]
pub enum SiteLogin {
    /// `SINGULARR_REQUESTS_DATABASE_URL`, as given.
    Url(String),
    /// The portal's role at the database of `DATABASE_URL`, with
    /// `SINGULARR_REQUESTS_DB_PASSWORD`: the role the full process keeps at each start. `role`
    /// unset: the role the script names.
    Role {
        role: Option<String>,
        password: String,
    },
}

/// No password is shown.
impl fmt::Debug for SiteLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SiteLogin::Url(url) => write!(f, "Url({})", redact_url(url)),
            SiteLogin::Role { role, .. } => write!(f, "Role({role:?})"),
        }
    }
}

/// No secret is shown.
impl fmt::Debug for SiteConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SiteConfig")
            .field("listen", &self.listen)
            .field("public_url", &self.public_url)
            .field("login", &self.login)
            .field(
                "session_secret",
                &self.session_secret.as_ref().map(|_| "set"),
            )
            .field("trusted_proxies", &self.trusted_proxies)
            .field("db_max_connections", &self.db_max_connections)
            .finish()
    }
}

impl SiteConfig {
    /// The site's configuration as its routes take it, with the session secret to use. Its
    /// database address is the given one, or empty with the role's login: the pool is made from
    /// [`SiteLogin`].
    pub fn face(&self, config: &Config, session_secret: String) -> RequestsFaceConfig {
        RequestsFaceConfig {
            watch_region: config.watch_region.clone(),
            database_url: match &self.login {
                SiteLogin::Url(url) => url.clone(),
                SiteLogin::Role { .. } => String::new(),
            },
            session_secret,
            tmdb_token: config.tmdb_token.clone(),
            public_url: self.public_url.clone(),
            db_max_connections: self.db_max_connections,
            http_timeout: config.bootstrap.http_timeout,
            trusted_proxies: self.trusted_proxies.clone(),
            warnings: Vec::new(),
        }
    }
}

/// The request site's public origin: `https://` and a host with no path, or a local `http://`
/// address. `Err`: what is wrong with the one given.
fn site_origin(given: &str) -> Result<String, String> {
    let public_url = given.trim_end_matches('/').to_string();
    let local = ["http://localhost", "http://127.0.0.1"]
        .iter()
        .any(|p| public_url == *p || public_url.starts_with(&format!("{p}:")));
    let host = public_url
        .strip_prefix("https://")
        .filter(|h| !h.is_empty() && !h.contains(['/', '?', '#', '@', ' ']));
    if host.is_none() && !local {
        return Err(format!(
            "`{public_url}` is not an https:// origin without a path"
        ));
    }
    Ok(public_url)
}

/// The proxies in front of the request site ([`FACE_PROXIES_VAR`]); an entry that is no address
/// is a warning. `None`: the variable is not set.
fn site_proxies(env: &dyn Env, warnings: &mut Vec<String>) -> Option<Vec<std::net::IpAddr>> {
    let listed = set(env, FACE_PROXIES_VAR)?;
    for entry in listed.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        if entry.parse::<std::net::IpAddr>().is_err() {
            warnings.push(format!(
                "{FACE_PROXIES_VAR} holds `{entry}`, which is no address: it is left out"
            ));
        }
    }
    Some(singularr_platform::identity::parse_trusted(&listed))
}

/// The most connections the request site's pool holds (`SINGULARR_REQUESTS_DB_MAX_CONNECTIONS`).
fn site_db_max(env: &dyn Env) -> u32 {
    set(env, "SINGULARR_REQUESTS_DB_MAX_CONNECTIONS")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(5)
        .clamp(2, 10)
}

/// The request site inside the full process ([`RequestsSite`]). `public_url`: the site's
/// address as the workspace has it; `owner_proxies`: `SINGULARR_TRUSTED_PROXY_IPS` as written.
/// A value written in an upgrade's old settings never stops the start: the site is then not
/// served here, with a warning. [`REQUESTS_LISTEN_VAR`] is new with the site and must be an
/// address or `off`.
fn requests_site(
    env: &dyn Env,
    public_url: Option<&str>,
    role: &PortalRoleConfig,
    owner_proxies: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<RequestsSite, ConfigError> {
    let listen = set(env, REQUESTS_LISTEN_VAR);
    if listen
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("off"))
    {
        return Ok(RequestsSite::Off);
    }
    let listen = listen
        .as_deref()
        .unwrap_or(REQUESTS_LISTEN)
        .parse::<std::net::SocketAddr>()
        .map_err(|e| {
            ConfigError::Invalid(
                REQUESTS_LISTEN_VAR,
                format!("it is not an address such as {REQUESTS_LISTEN}, or off: {e}"),
            )
        })?;
    let Some(public_url) = public_url else {
        if set(env, REQUESTS_LISTEN_VAR).is_some() {
            warnings.push(format!(
                "{REQUESTS_LISTEN_VAR} is set and the request site has no address (SINGULARR_REQUESTS_PUBLIC_URL): it is not served"
            ));
        }
        return Ok(RequestsSite::Off);
    };
    let public_url = match site_origin(public_url) {
        Ok(origin) => origin,
        Err(why) => {
            warnings.push(format!(
                "SINGULARR_REQUESTS_PUBLIC_URL: {why}. The request site is not served by this process"
            ));
            return Ok(RequestsSite::Off);
        }
    };
    let login = match (
        set(env, "SINGULARR_REQUESTS_DATABASE_URL"),
        role.password.as_ref(),
    ) {
        (Some(url), _) => SiteLogin::Url(url),
        (None, Some(password)) => SiteLogin::Role {
            role: role.role.clone(),
            password: password.clone(),
        },
        (None, None) => return Ok(RequestsSite::NoLogin),
    };
    let session_secret = match set(env, "SINGULARR_REQUESTS_SESSION_SECRET") {
        Some(given) if given.chars().count() < 32 => {
            warnings.push(
                "SINGULARR_REQUESTS_SESSION_SECRET is shorter than 32 characters: the secret derived from the installation's key is used instead"
                    .to_string(),
            );
            None
        }
        given => given,
    };
    let trusted_proxies = site_proxies(env, warnings).unwrap_or_else(|| {
        singularr_platform::identity::parse_trusted(owner_proxies.unwrap_or_default())
    });
    Ok(RequestsSite::Here(SiteConfig {
        listen,
        public_url,
        login,
        session_secret,
        trusted_proxies,
        db_max_connections: site_db_max(env),
    }))
}

#[derive(Clone)]
pub struct Config {
    /// The platform's part: the database, the instance file, the owners and the edge, the time
    /// limit of a call.
    pub bootstrap: Bootstrap,
    pub policy_path: String,
    /// `SINGULARR_POLICY` is set: the installation pins its policy in a file, so the policy's
    /// source is the file until it is imported (`system.policySource`).
    pub policy_pinned: bool,
    /// `SINGULARR_FLOWS`: the folder that pins the processing flows (`<key>.toml`) beside the
    /// processing controller's files (`_controller.toml` and the library template it names).
    /// `None`: no folder, and the flows' source is the saved model.
    pub flows_path: Option<String>,
    /// The step runner's rules, built to WebAssembly: a file the image carries. The plugin a person
    /// installs in Tdarr is made from it.
    pub step_runner: String,
    /// Private socket for the separately mounted placement service.
    pub placement_socket: Option<String>,
    /// `rules/editions.toml` in the image: the closed list of editions.
    pub editions_path: String,
    pub workspace: Workspace,
    /// Every integration, configured or not, in the order of the instance file and then the
    /// environment.
    pub integrations: Vec<Integration>,
    /// The startup path, inferred from installed managers unless the operator pins it.
    pub management_path: &'static str,
    /// The environment names it: a manager connected on the page leaves it as it is.
    pub management_path_fixed: bool,
    /// The Radarr and Sonarr integrations, as the arr adapter takes them.
    pub arrs: Vec<ArrConfig>,
    /// The media servers, in the configuration's order: the first integration of each media
    /// server type (this version reads one Plex, one Jellyfin and one Emby server).
    pub media_servers: Vec<MediaServerConfig>,
    /// The download client integrations (qBittorrent, Transmission, Deluge, SABnzbd, NZBGet),
    /// every one of them.
    pub downloads: Vec<DownloadClientConfig>,
    /// The first Seerr integration (this version reads requests from one), when there is one.
    pub seerr: Vec<SeerrConfig>,
    /// The processing integrations (Tdarr, Bridge), every one of them.
    pub processors: Vec<ProcessorConfig>,
    /// The first Tautulli integration (plays are imported from one), when there is one.
    pub tautulli: Option<TautulliConfig>,
    pub request_rules: RequestRulesConfig,
    pub music: FolderConfig,
    pub home_movies: FolderConfig,
    /// The mount of the other video libraries; scanned with the home videos.
    pub videos: FolderConfig,
    pub movie_folders: MovieFoldersConfig,
    /// Explicit import folders in the workspace's own mount namespace.
    pub native_storage: NativeStorageRoots,
    /// How often the folders of the movie and show libraries Singularr manages are read
    /// (`SINGULARR_LIBRARY_SCAN_SECS`).
    pub library_scan: Duration,
    pub tmdb_token: Option<String>,
    pub tvdb_key: Option<String>,
    /// The account of OpenSubtitles.com, or a key of its own. Without either no subtitle is looked for.
    pub opensubtitles: SubtitleAccount,
    /// A Whisper service the owner runs, which writes down what is spoken in a video.
    pub whisper: Option<WhisperService>,
    /// A language model the owner brings, which translates subtitles.
    pub ai: Option<AiService>,
    /// The services the owner connected on the page, by id: one of the three above, or an
    /// integration of that type. The others are the environment's, or not connected.
    pub saved_services: Vec<&'static str>,
    /// The saved services that cannot be used now: a key that no longer opens, an address another
    /// connection has. What came from them stays.
    pub resting_services: Vec<&'static str>,
    /// What the environment lets the connections without a type of their own do.
    pub own_access: Vec<OwnAccess>,
    /// The two-letter region for release dates, ratings and where to watch
    /// (`SINGULARR_WATCH_REGION`, default `US`).
    pub watch_region: String,
    /// Plex's web app, where a title's Plex link opens (`SINGULARR_PLEX_WEB_URL`, default
    /// `https://app.plex.tv/desktop`). The link adds the server's machine identifier and the
    /// item's key.
    pub plex_web_url: String,
    /// Optional deployment key for encrypted owner-managed credentials. Never printed.
    pub connection_key: Option<String>,
    pub search: SearchConfig,
    pub geoip: GeoIpConfig,
    pub guides: GuidesConfig,
    pub portal_role: PortalRoleConfig,
    /// The request site inside this process.
    pub requests_site: RequestsSite,
    pub sync: SyncConfig,
    /// Names of variables whose value was unusable, with the reason. Printed at startup.
    pub warnings: Vec<String>,
}

/// What OpenSubtitles.com is called with: an account that signs in, a key of its own, or both. Never
/// printed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SubtitleAccount {
    /// None: the program's own ([`SubtitleAccount::PROGRAM`]).
    pub key: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
}

impl SubtitleAccount {
    /// Names this program at OpenSubtitles.com, as every call has to. It gives nobody's account
    /// away: how much may be downloaded is what the signed-in account has.
    const PROGRAM: &'static str = "BDEiY5rBq8lIdWfiuQOsSWqsmMjWR5eO";

    pub fn key(&self) -> &str {
        self.key.as_deref().unwrap_or(Self::PROGRAM)
    }

    /// Whether an account signs in. A key of its own serves without one, within what the key has.
    pub fn signs_in(&self) -> bool {
        self.user.is_some() || self.password.is_some()
    }

    /// The first variable that is not set. None: it can be called.
    pub fn missing(&self) -> Option<&'static str> {
        if self.key.is_some() && !self.signs_in() {
            return None;
        }
        [
            (&self.user, "SINGULARR_OPENSUBTITLES_USER"),
            (&self.password, "SINGULARR_OPENSUBTITLES_PASSWORD"),
        ]
        .into_iter()
        .find_map(|(value, name)| value.is_none().then_some(name))
    }
}

impl std::fmt::Debug for SubtitleAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.missing().is_none() {
            "SubtitleAccount(set)"
        } else {
            "SubtitleAccount(not set)"
        })
    }
}

/// What a connection without a type of its own may do, as its variable says
/// (`SINGULARR_PLACEMENT_ACCESS`): the owner's switches in Settings then only show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnAccess {
    /// The connection's id: `placement`.
    pub id: &'static str,
    pub var: &'static str,
    pub grant: Grant,
}

const OWN_ACCESS: [(&str, &str); 4] = [
    ("placement", "SINGULARR_PLACEMENT_ACCESS"),
    ("opensubtitles", "SINGULARR_OPENSUBTITLES_ACCESS"),
    ("whisper", "SINGULARR_WHISPER_ACCESS"),
    ("ai", "SINGULARR_AI_ACCESS"),
];

/// A word that is no `read`, `act` or list of ids gives no more than reading.
fn own_access(env: &dyn Env, warnings: &mut Vec<String>) -> Vec<OwnAccess> {
    let given = |(id, var)| {
        let word = set(env, var)?;
        let grant = Grant::parse(&word).unwrap_or_else(|| {
            warnings.push(format!(
                "{var}={word:?} is neither read nor act nor a list of actions; read-only applies"
            ));
            Grant::Read
        });
        Some(OwnAccess { id, var, grant })
    };
    OWN_ACCESS.into_iter().filter_map(given).collect()
}

/// Where a Whisper service is reached (`SINGULARR_WHISPER_URL`), and what one with OpenAI's interface
/// may want: a key (`SINGULARR_WHISPER_API_KEY`) and the model (`SINGULARR_WHISPER_MODEL`).
#[derive(Clone, PartialEq, Eq)]
pub struct WhisperService {
    /// Without the `/v1` some write at its end.
    pub url: String,
    pub key: Option<String>,
    pub model: String,
}

/// The name OpenAI gave its model. Most services with one model of their own take it.
pub const WHISPER_MODEL: &str = "whisper-1";

impl std::fmt::Debug for WhisperService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "WhisperService({}, {})",
            redact_url(&self.url),
            self.model
        )
    }
}

/// The address of a service with OpenAI's paths, without the `/v1` some write at its end.
fn service_url(
    env: &dyn Env,
    var: &str,
    without: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let url = base_url(&set(env, var)?);
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        warnings.push(format!("{var} is no http or https address: {without}"));
        return None;
    }
    Some(url.strip_suffix("/v1").unwrap_or(&url).to_string())
}

/// The same address as the owner gives it on the page. None: it cannot be one.
pub(crate) fn given_service_url(input: &str) -> Option<String> {
    let url = plex_base_url(input)?;
    Some(url.strip_suffix("/v1").unwrap_or(&url).to_string())
}

fn whisper(env: &dyn Env, warnings: &mut Vec<String>) -> Option<WhisperService> {
    let without = "no subtitle is made";
    Some(WhisperService {
        url: service_url(env, "SINGULARR_WHISPER_URL", without, warnings)?,
        key: set(env, "SINGULARR_WHISPER_API_KEY"),
        model: set(env, "SINGULARR_WHISPER_MODEL").unwrap_or_else(|| WHISPER_MODEL.to_string()),
    })
}

/// Where a language model is reached (`SINGULARR_AI_URL`), its key (`SINGULARR_AI_API_KEY`) and its
/// name (`SINGULARR_AI_MODEL`). None: the service has one, and says its name.
#[derive(Clone, PartialEq, Eq)]
pub struct AiService {
    pub url: String,
    pub key: Option<String>,
    pub model: Option<String>,
}

impl std::fmt::Debug for AiService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AiService({}, {:?})", redact_url(&self.url), self.model)
    }
}

fn ai(env: &dyn Env, warnings: &mut Vec<String>) -> Option<AiService> {
    let without = "no subtitle is translated";
    Some(AiService {
        url: service_url(env, "SINGULARR_AI_URL", without, warnings)?,
        key: set(env, "SINGULARR_AI_API_KEY"),
        model: set(env, "SINGULARR_AI_MODEL"),
    })
}

/// The variables of the full process that Singularr Requests refuses to start with: its
/// database login, the instance file, every integration secret of the environment form, the
/// edge token and the owner list. It refuses any other variable named like a secret too
/// ([`named_like_a_secret`]).
pub const NOT_FOR_THE_FACE: &[&str] = &[
    "DATABASE_URL",
    "SINGULARR_INSTANCE",
    "SINGULARR_CONNECTION_KEY",
    "PLEX_TOKEN",
    "JELLYFIN_API_KEY",
    "EMBY_API_KEY",
    "RADARR_API_KEY",
    "SONARR_API_KEY",
    "QBIT_USER",
    "QBIT_PASS",
    "TRANSMISSION_USER",
    "TRANSMISSION_PASS",
    "DELUGE_PASS",
    "SABNZBD_API_KEY",
    "NZBGET_USER",
    "NZBGET_PASS",
    "PROWLARR_API_KEY",
    "TDARR_API_KEY",
    "BRIDGE_API_KEY",
    "SEERR_API_KEY",
    "PLEXSEERR_API_KEY",
    "TAUTULLI_API_KEY",
    "BAZARR_API_KEY",
    "MAINTAINERR_API_KEY",
    "CLEANUPARR_API_KEY",
    "SINGULARR_TVDB_KEY",
    "SINGULARR_OPENSUBTITLES_API_KEY",
    "SINGULARR_OPENSUBTITLES_USER",
    "SINGULARR_OPENSUBTITLES_PASSWORD",
    "SINGULARR_WHISPER_URL",
    "SINGULARR_WHISPER_API_KEY",
    "SINGULARR_AI_URL",
    "SINGULARR_AI_API_KEY",
    "SINGULARR_SEARCH_KEY",
    "SINGULARR_EDGE_TOKEN",
    "SINGULARR_OWNER_EMAILS",
];

/// The one variable named like a secret that Singularr Requests reads: the TMDB read token.
const FACE_TOKEN: &str = "SINGULARR_TMDB_TOKEN";

/// A variable named like a secret: an API key, a token or a password, the endings every
/// integration's secret has (`RADARR_4K_API_KEY`, `PLEX_TOKEN`, `QBIT_PASS`). Singularr Requests
/// refuses to start with one set, the TMDB read token alone excepted. A secret of the full
/// process reaches it under no such name, a file integration's included.
pub fn named_like_a_secret(name: &str) -> bool {
    name != FACE_TOKEN
        && ["_API_KEY", "_TOKEN", "_PASS"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// The variable that lists the proxies in front of Singularr Requests whose `X-Forwarded-For`
/// names the client its limits count.
pub const FACE_PROXIES_VAR: &str = "SINGULARR_REQUESTS_TRUSTED_PROXY_IPS";

/// The whole environment of Singularr Requests: its database login (the role of `deploy/requests-role.sql`),
/// its session secret, the TMDB read token and its public address. Nothing else.
#[derive(Clone)]
pub struct RequestsFaceConfig {
    pub watch_region: String,
    pub database_url: String,
    pub session_secret: String,
    pub tmdb_token: Option<String>,
    /// The portal's public origin (`SINGULARR_REQUESTS_PUBLIC_URL`): the Plex sign-in comes
    /// back here and every absolute link starts with it. No path.
    pub public_url: String,
    pub db_max_connections: u32,
    pub http_timeout: Duration,
    /// The proxies in front of the portal (`SINGULARR_REQUESTS_TRUSTED_PROXY_IPS`): from one
    /// of them the limits count the address it put last in `X-Forwarded-For`, from any other
    /// peer the peer. Unset, every peer counts as itself.
    pub trusted_proxies: Vec<std::net::IpAddr>,
    /// Values that could not be used, each with what was done instead. Logged at the start.
    pub warnings: Vec<String>,
}

fn watch_region(env: &dyn Env) -> String {
    set(env, "SINGULARR_WATCH_REGION")
        .map(|r| r.to_ascii_uppercase())
        .filter(|r| r.len() == 2 && r.bytes().all(|c| c.is_ascii_uppercase()))
        .unwrap_or_else(|| "US".to_string())
}

impl RequestsFaceConfig {
    pub fn from_env() -> Result<RequestsFaceConfig, ConfigError> {
        RequestsFaceConfig::from(&ProcessEnv)
    }

    pub fn from(env: &dyn Env) -> Result<RequestsFaceConfig, ConfigError> {
        let mut present: Vec<String> = NOT_FOR_THE_FACE
            .iter()
            .copied()
            .filter(|name| set(env, name).is_some())
            .map(str::to_string)
            .collect();
        let mut named: Vec<String> = env
            .names()
            .into_iter()
            .filter(|name| {
                named_like_a_secret(name) && !present.contains(name) && set(env, name).is_some()
            })
            .collect();
        named.sort();
        present.extend(named);
        if !present.is_empty() {
            return Err(ConfigError::NotForTheFace(present.join(", ")));
        }
        let database_url = set(env, "SINGULARR_REQUESTS_DATABASE_URL")
            .ok_or(ConfigError::Missing("SINGULARR_REQUESTS_DATABASE_URL"))?;
        let session_secret = set(env, "SINGULARR_REQUESTS_SESSION_SECRET")
            .ok_or(ConfigError::Missing("SINGULARR_REQUESTS_SESSION_SECRET"))?;
        if session_secret.chars().count() < 32 {
            return Err(ConfigError::Invalid(
                "SINGULARR_REQUESTS_SESSION_SECRET",
                "it must be at least 32 characters (openssl rand -hex 32)".to_string(),
            ));
        }
        let public_url = site_origin(
            &set(env, "SINGULARR_REQUESTS_PUBLIC_URL")
                .ok_or(ConfigError::Missing("SINGULARR_REQUESTS_PUBLIC_URL"))?,
        )
        .map_err(|why| ConfigError::Invalid("SINGULARR_REQUESTS_PUBLIC_URL", why))?;
        let mut warnings = Vec::new();
        let trusted_proxies = site_proxies(env, &mut warnings).unwrap_or_default();
        let http_timeout = seconds(env, "SINGULARR_HTTP_TIMEOUT_SECS", 15, 5, &mut warnings);
        Ok(RequestsFaceConfig {
            database_url,
            session_secret,
            watch_region: watch_region(env),
            tmdb_token: set(env, "SINGULARR_TMDB_TOKEN"),
            public_url,
            db_max_connections: site_db_max(env),
            http_timeout,
            trusted_proxies,
            warnings,
        })
    }
}

/// The startup printout of the portal. No secret appears in it.
impl fmt::Display for RequestsFaceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Singularr Requests configuration")?;
        writeln!(
            f,
            "  SINGULARR_REQUESTS_DATABASE_URL   {}",
            redact_url(&self.database_url)
        )?;
        writeln!(
            f,
            "  SINGULARR_REQUESTS_SESSION_SECRET {}",
            secret(&Some(self.session_secret.clone()))
        )?;
        writeln!(
            f,
            "  SINGULARR_TMDB_TOKEN              {}",
            secret(&self.tmdb_token)
        )?;
        writeln!(
            f,
            "  SINGULARR_WATCH_REGION            {}",
            self.watch_region
        )?;
        let proxies: Vec<String> = self.trusted_proxies.iter().map(|p| p.to_string()).collect();
        writeln!(
            f,
            "  {FACE_PROXIES_VAR} {}",
            if proxies.is_empty() {
                "(none: each peer is a client)".to_string()
            } else {
                proxies.join(", ")
            }
        )?;
        write!(
            f,
            "  SINGULARR_REQUESTS_PUBLIC_URL     {}",
            redact_url(&self.public_url)
        )
    }
}

/// A saved endpoint is an HTTP(S) base address. Local Plex servers and reverse proxy prefixes
/// are supported. Secrets belong in the token field, never in userinfo, a query or fragment.
/// Cloud metadata, link-local, multicast and unspecified addresses cannot be Plex endpoints.
pub(crate) fn plex_base_url(input: &str) -> Option<String> {
    let input = input.trim();
    if input.len() > 2048
        || input
            .chars()
            .any(|c| c.is_control() || c == '\\' || c == '@')
    {
        return None;
    }
    let url = reqwest::Url::parse(input).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url
            .path()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._~-".contains(&b))
    {
        return None;
    }
    let host = url
        .host_str()?
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    if matches!(
        host,
        "metadata.google.internal" | "instance-data.ec2.internal" | "metadata.azure.internal"
    ) || host
        .parse::<std::net::IpAddr>()
        .is_ok_and(forbidden_plex_ip)
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_owned())
}

pub(crate) fn forbidden_plex_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.octets() == [100, 100, 100, 200]
        }
        std::net::IpAddr::V6(ip) => {
            ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip == std::net::Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| forbidden_plex_ip(std::net::IpAddr::V4(v4)))
        }
    }
}

/// Safe address for logs and public views. Even a syntactically valid proxy prefix can
/// contain the configured token. They stay deployment-owned but are ineligible for transport.
pub(crate) fn visible_plex_url(input: Option<&str>, token: Option<&str>) -> Option<String> {
    let input = input?;
    let url = plex_base_url(input)?;
    if token.is_some_and(|secret| {
        !secret.is_empty() && (input.contains(secret) || url.contains(secret))
    }) {
        return None;
    }
    Some(url)
}

/// An address without its trailing `/`.
fn base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// The instance file as written. Unknown keys are refused, so a typo is an error and not a
/// silently missing integration.
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct InstanceFile {
    #[serde(default)]
    workspace: FileWorkspace,
    #[serde(default, rename = "integration")]
    integrations: Vec<FileIntegration>,
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileWorkspace {
    name: Option<String>,
    portal: Option<String>,
    url: Option<String>,
    portal_url: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIntegration {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    role: Option<String>,
    url: Option<String>,
    /// Where people open a Jellyfin or Emby server's web app.
    web_url: Option<String>,
    user: Option<String>,
    #[serde(default)]
    workspace_key: bool,
    /// The name of the environment variable that holds the secret.
    secret: Option<String>,
    /// What Singularr may do with it: `read` or `act`.
    access: Option<String>,
}

/// A valid integration id: 1 to 32 of `a-z`, `0-9` and `-`, starting with a letter or digit.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A valid variable name: upper case letters, digits and `_`, starting with a letter.
fn valid_var(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The action ids a grant names that the type does not declare.
fn unknown_actions(m: &Manifest, grant: &Grant) -> Vec<String> {
    match grant {
        Grant::Actions(ids) => ids
            .iter()
            .filter(|id| !m.actions.iter().any(|a| a.id == id.as_str()))
            .cloned()
            .collect(),
        _ => Vec::new(),
    }
}

/// The variable a file integration's secret is read from by default: `RADARR_4K_API_KEY` for
/// the id `radarr-4k`.
fn default_secret_var(id: &str, m: &Manifest) -> String {
    format!(
        "{}_{}",
        id.to_ascii_uppercase().replace('-', "_"),
        m.secret.env_suffix
    )
}

/// Read the instance file's text into the workspace names and the integrations it lists.
fn parse_instance(
    env: &dyn Env,
    path: &str,
    text: &str,
    manifests: Manifests,
) -> Result<(FileWorkspace, Vec<Integration>), ConfigError> {
    let bad = |message: String| ConfigError::Instance {
        path: path.to_string(),
        message,
    };
    let file: InstanceFile = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
    let mut out: Vec<Integration> = Vec::new();
    for entry in file.integrations {
        let id = entry.id.trim().to_string();
        if !valid_id(&id) {
            return Err(bad(format!(
                "integration id `{id}` is not 1 to 32 of a-z, 0-9 and -"
            )));
        }
        if out.iter().any(|i| i.id == id) {
            return Err(bad(format!("integration id `{id}` is listed twice")));
        }
        let kind = IntegrationType::parse(&entry.kind).ok_or_else(|| {
            bad(format!(
                "integration `{id}` has type `{}`; the types are {}",
                entry.kind,
                IntegrationType::ALL
                    .iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
        let m = manifests.of(kind);
        let url = entry.url.as_deref().map(base_url).filter(|u| !u.is_empty());
        if let Some(u) = &url
            && !(u.starts_with("http://") || u.starts_with("https://"))
        {
            return Err(bad(format!(
                "integration `{id}` has the address `{u}`, which is not http:// or https://"
            )));
        }
        let web_url = entry
            .web_url
            .as_deref()
            .map(base_url)
            .filter(|u| !u.is_empty());
        if let Some(u) = &web_url {
            if !m.web_url {
                return Err(bad(format!(
                    "integration `{id}`: `web_url` is unsupported for {}",
                    m.name
                )));
            }
            if !(u.starts_with("http://") || u.starts_with("https://")) {
                return Err(bad(format!(
                    "integration `{id}`: the web address `{u}` is not http:// or https://"
                )));
            }
        }
        let workspace_key = if entry.workspace_key {
            if !kind.external_manager()
                || entry.secret.is_some()
                || entry.access.as_deref() != Some("read")
                || url.as_deref().is_none_or(|u| {
                    reqwest::Url::parse(u).is_err()
                        || u.contains(['?', '#', '@', '\\'])
                        || u.chars().any(char::is_whitespace)
                })
            {
                return Err(bad(format!(
                    "integration {id} needs Radarr or Sonarr, a fixed base URL, access = \"read\" and no secret variable to use workspace_key"
                )));
            }
            Some(WorkspaceKey {
                name_editable: entry.name.is_none(),
                revision: 0,
            })
        } else {
            None
        };
        let secret_var = match entry.secret.map(|s| s.trim().to_string()) {
            Some(var) if valid_var(&var) => var,
            Some(_) => {
                return Err(bad(format!(
                    "integration `{id}`: `secret` names the environment variable that holds the secret (upper case, digits and _), never the secret itself"
                )));
            }
            None => default_secret_var(&id, m),
        };
        if workspace_key.is_some() && set(env, &secret_var).is_some() {
            return Err(bad(format!(
                "integration {id} cannot have both a deployment key and a workspace key"
            )));
        }
        // A word that is none of them is an error, as a typo anywhere in the file is: a
        // permission is never guessed. So is an action the type does not declare.
        let access = match entry.access.as_deref().map(str::trim) {
            None => None,
            Some(word) => {
                let ids: Vec<&str> = m.actions.iter().map(|a| a.id).collect();
                let takes = if ids.is_empty() {
                    format!("`read` or `act` ({} has no action)", m.name)
                } else {
                    format!(
                        "`read`, `act` or a list of {}'s actions ({})",
                        m.name,
                        ids.join(", ")
                    )
                };
                let grant = Grant::parse(word)
                    .filter(|grant| unknown_actions(m, grant).is_empty())
                    .ok_or_else(|| {
                        bad(format!(
                            "integration `{id}`: `access` takes {takes}. `{word}` is none of them."
                        ))
                    })?;
                Some(grant)
            }
        };
        out.push(Integration {
            name: entry
                .name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| m.name.to_string()),
            role: entry
                .role
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| m.role.to_string()),
            url,
            web_url,
            user: entry.user.filter(|u| !u.trim().is_empty()),
            secret: set(env, &secret_var),
            url_var: format!("the `url` of integration {id}"),
            secret_var,
            access,
            access_var: format!("the `access` of integration {id}"),
            id,
            kind,
            source: "instance file",
            workspace_key,
            secret_optional: m.secret.optional,
        });
    }
    Ok((file.workspace, out))
}

/// An address as two integrations are compared by: without a trailing `/`, in lower case.
fn same_address(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// The environment form: at most one integration per type, present when its address or its
/// secret is set. The id is the type's name.
fn env_integrations(
    env: &dyn Env,
    taken: &[Integration],
    warnings: &mut Vec<String>,
    manifests: Manifests,
) -> Vec<Integration> {
    let mut out = Vec::new();
    for &kind in IntegrationType::ALL {
        let m = manifests.of(kind);
        let suffix = m.secret.env_suffix;
        let Some(prefix) = m.env_prefixes.iter().copied().find(|p| {
            set(env, &format!("{p}_URL")).is_some()
                || set(env, &format!("{p}_{suffix}")).is_some()
                || (m.takes_user && set(env, &format!("{p}_USER")).is_some())
        }) else {
            continue;
        };
        let id = kind.as_str().to_string();
        if taken.iter().any(|i| i.id == id) {
            warnings.push(format!(
                "{prefix}_URL is ignored: the instance file has the id `{id}`"
            ));
            continue;
        }
        let secret_var = format!("{prefix}_{suffix}");
        // A word that is not `read`, `act` or a list of the type's actions gives no more than
        // reading, whatever was saved in the interface: a permission is never guessed. An id the
        // type does not declare is left out.
        let access_var = format!("{prefix}_ACCESS");
        let access = set(env, &access_var).map(|word| {
            let neither = |warnings: &mut Vec<String>| {
                warnings.push(format!(
                    "{access_var}={word:?} is neither read nor act nor a list of {}'s actions; read-only applies",
                    m.name
                ));
                Grant::Read
            };
            match Grant::parse(&word) {
                Some(Grant::Actions(ids)) => {
                    let known: Vec<String> = ids
                        .iter()
                        .filter(|id| m.actions.iter().any(|a| a.id == id.as_str()))
                        .cloned()
                        .collect();
                    if known.is_empty() {
                        neither(warnings)
                    } else {
                        if known.len() < ids.len() {
                            let unknown: Vec<&str> = ids
                                .iter()
                                .filter(|id| !known.contains(id))
                                .map(String::as_str)
                                .collect();
                            warnings.push(format!(
                                "{access_var}={word:?} names actions {} does not have ({}); they are left out",
                                m.name,
                                unknown.join(", ")
                            ));
                        }
                        Grant::Actions(known)
                    }
                }
                Some(grant) => grant,
                None => neither(warnings),
            }
        });
        // Where people open a Jellyfin or Emby server's web app, when that is not the address
        // Singularr reads it at.
        let web_var = format!("{prefix}_WEB_URL");
        let web_url = match set(env, &web_var).map(|u| base_url(&u)) {
            Some(_) if !m.web_url => None,
            Some(u) if u.starts_with("http://") || u.starts_with("https://") => Some(u),
            Some(_) => {
                warnings.push(format!(
                    "{web_var} is not an http:// or https:// address; item links open at {prefix}_URL"
                ));
                None
            }
            None => None,
        };
        out.push(Integration {
            name: set(env, &format!("{prefix}_NAME")).unwrap_or_else(|| m.name.to_string()),
            role: m.role.to_string(),
            url: set(env, &format!("{prefix}_URL")).map(|u| base_url(&u)),
            web_url,
            user: if m.takes_user {
                set(env, &format!("{prefix}_USER"))
            } else {
                None
            },
            secret: set(env, &secret_var),
            url_var: format!("{prefix}_URL"),
            secret_var,
            access,
            access_var,
            id,
            kind,
            source: "environment",
            workspace_key: None,
            secret_optional: m.secret.optional,
        });
    }
    out
}

/// Reserve every opt-in address even while a credential is missing or pending restart.
pub(crate) fn workspace_addresses_distinct(entries: &[Integration]) -> bool {
    entries
        .iter()
        .filter(|i| i.workspace_key.is_some())
        .all(|i| {
            i.url.as_deref().is_some_and(|base| {
                entries.iter().all(|other| {
                    i.id == other.id
                        || other.url.as_deref().is_none_or(|url| {
                            !singularr_sdk::http::same_integration_base(base, url)
                        })
                })
            })
        })
}

impl Config {
    /// The configuration of this environment, with the instance file it names, read with these
    /// manifests. The program and its tests call `Config::from` (`engines::manifests`).
    pub fn read(env: &dyn Env, manifests: Manifests) -> Result<Config, ConfigError> {
        match set(env, "SINGULARR_INSTANCE") {
            None => Config::parse(env, None, manifests),
            Some(path) => {
                let text = std::fs::read_to_string(&path).map_err(|e| ConfigError::Instance {
                    path: path.clone(),
                    message: e.to_string(),
                })?;
                Config::parse(env, Some((&path, &text)), manifests)
            }
        }
    }

    /// The configuration of this environment and this instance file text (path, text), read
    /// with these manifests. The bootstrap comes first: its warnings lead the list.
    pub fn parse(
        env: &dyn Env,
        instance: Option<(&str, &str)>,
        manifests: Manifests,
    ) -> Result<Config, ConfigError> {
        let mut warnings = Vec::new();
        let bootstrap = Bootstrap::from(env, instance.map(|(path, _)| path), &mut warnings)?;

        let (file_workspace, mut integrations) = match instance {
            Some((path, text)) => parse_instance(env, path, text, manifests)?,
            None => (FileWorkspace::default(), Vec::new()),
        };
        let from_env = env_integrations(env, &integrations, &mut warnings, manifests);
        integrations.extend(from_env);
        if !workspace_addresses_distinct(&integrations) {
            return Err(ConfigError::Invalid(
                "workspace_key",
                "each workspace manager needs a unique base address, including pending integrations".into(),
            ));
        }
        let manager = integrations.iter().find(|i| i.configured_manager());
        let management_path = match set(env, "SINGULARR_MANAGEMENT_PATH").as_deref() {
            Some("native")
                if manager.is_some() || integrations.iter().any(|i| i.workspace_key.is_some()) =>
            {
                return Err(ConfigError::Invalid(
                    "SINGULARR_MANAGEMENT_PATH",
                    "native conflicts with a configured manager; choose connected or remove the manager configuration".into(),
                ));
            }
            Some("native") => "native",
            Some("connected") => "connected",
            Some(_) => {
                return Err(ConfigError::Invalid(
                    "SINGULARR_MANAGEMENT_PATH",
                    "choose native or connected".into(),
                ));
            }
            None if manager.is_some() => "connected",
            None => "native",
        };
        warnings.extend(integration_warnings(management_path, &integrations));

        let arrs: Vec<ArrConfig> = integrations
            .iter()
            .filter_map(|i| {
                let kind = match i.kind {
                    IntegrationType::Radarr => ArrKind::Radarr,
                    IntegrationType::Sonarr => ArrKind::Sonarr,
                    _ => return None,
                };
                Some(ArrConfig {
                    id: i.id.clone(),
                    kind,
                    library: i.id.clone(),
                    url: i.url.clone(),
                    api_key: i.secret.clone(),
                })
            })
            .collect();
        let of = |kind: IntegrationType| integrations.iter().filter(move |i| i.kind == kind);
        // One server of each media server type is read: the first of its type, in the
        // configuration's order.
        for kind in IntegrationType::ALL
            .iter()
            .copied()
            .filter(|k| k.serves_media())
        {
            if of(kind).count() > 1 {
                warnings.push(format!(
                    "More than one {} integration; the first is used",
                    manifests.of(kind).name
                ));
            }
        }
        let mut media_servers: Vec<MediaServerConfig> = Vec::new();
        for i in &integrations {
            let Some(kind) = MediaServerKind::of(i.kind) else {
                continue;
            };
            if media_servers.iter().any(|m| m.kind == kind) {
                continue;
            }
            media_servers.push(MediaServerConfig {
                id: i.id.clone(),
                kind,
                url: i.url.clone(),
                secret: i.secret.clone(),
                web_url: i.web_url.clone(),
            });
        }
        // Every download client is read, of every type: torrents and usenet downloads side by
        // side. Two integrations at one address would read one client twice and store each of
        // its downloads twice. The first is read.
        let mut downloads: Vec<DownloadClientConfig> = Vec::new();
        for i in &integrations {
            let Some(kind) = i.kind.client() else {
                continue;
            };
            let address = i.url.as_deref().map(same_address);
            let first = address.as_ref().and_then(|a| {
                downloads
                    .iter()
                    .find(|d| d.url.as_deref().map(same_address).as_ref() == Some(a))
            });
            if let Some(first) = first {
                let name = |id: &str| {
                    integrations
                        .iter()
                        .find(|o| o.id == id)
                        .map_or_else(|| id.to_string(), |o| o.name.clone())
                };
                warnings.push(format!(
                    "{} has the address of {}: it is not read",
                    i.name,
                    name(&first.id)
                ));
                continue;
            }
            downloads.push(DownloadClientConfig {
                id: i.id.clone(),
                kind,
                url: i.url.clone(),
                user: i.user.clone().filter(|_| manifests.of(i.kind).takes_user),
                secret: i.secret.clone(),
            });
        }
        if downloads.is_empty() {
            warnings.push(NO_DOWNLOAD_CLIENT.to_string());
        }
        if of(IntegrationType::Seerr).count() > 1 {
            warnings
                .push("More than one Seerr integration; requests come from the first".to_string());
        }
        let seerr: Vec<SeerrConfig> = of(IntegrationType::Seerr)
            .filter_map(|i| {
                Some(SeerrConfig {
                    id: i.id.clone(),
                    url: i.url.clone()?,
                    api_key: i.secret.clone(),
                })
            })
            .take(1)
            .collect();
        let seerr_ids: Vec<String> = of(IntegrationType::Seerr).map(|i| i.id.clone()).collect();
        let processors: Vec<ProcessorConfig> = integrations
            .iter()
            .filter_map(|i| {
                let kind = match i.kind {
                    IntegrationType::Tdarr => ProcessorKind::Tdarr,
                    IntegrationType::Bridge => ProcessorKind::Bridge,
                    _ => return None,
                };
                Some(ProcessorConfig {
                    id: i.id.clone(),
                    kind,
                    url: i.url.clone(),
                    api_key: i.secret.clone(),
                })
            })
            .collect();
        if of(IntegrationType::Tautulli).count() > 1 {
            warnings
                .push("More than one Tautulli integration; plays come from the first".to_string());
        }
        let tautulli = of(IntegrationType::Tautulli)
            .next()
            .map(|i| TautulliConfig {
                id: i.id.clone(),
                url: i.url.clone(),
                api_key: i.secret.clone(),
            });

        let names = |name: &str, default: &str| -> Vec<String> {
            let mut list: Vec<String> = set(env, name)
                .unwrap_or_else(|| default.to_string())
                .split(',')
                .map(|n| n.trim().to_lowercase())
                .filter(|n| !n.is_empty())
                .collect();
            list.sort();
            list.dedup();
            list
        };
        // Seerr user ids. The older form `site:id` is read too: `plex:` and the id of a Seerr
        // integration name the one request site; `jellyfin:` named a second Seerr site, which
        // this version does not read.
        let mut owners: Vec<i64> = Vec::new();
        for entry in names("SINGULARR_REQUEST_OWNERS", "1") {
            let (prefix, id) = match entry.split_once(':') {
                Some((p, id)) => (Some(p.trim()), id.trim()),
                None => (None, entry.as_str()),
            };
            let known = |p: &str| p == "plex" || seerr_ids.iter().any(|s| s == p);
            match (prefix, id.parse::<i64>().ok().filter(|n| *n > 0)) {
                (Some("jellyfin"), _) => warnings.push(format!(
                    "SINGULARR_REQUEST_OWNERS entry `{entry}` ignored: no second request site is read"
                )),
                (None, Some(n)) => owners.push(n),
                (Some(p), Some(n)) if known(p) => owners.push(n),
                _ => warnings.push(format!(
                    "SINGULARR_REQUEST_OWNERS entry `{entry}` ignored: not a Seerr user ID"
                )),
            }
        }
        owners.sort_unstable();
        owners.dedup();
        let season_gate = match set(env, "SINGULARR_REQUEST_SEASON_GATE") {
            Some(v) => !matches!(
                v.to_ascii_lowercase().as_str(),
                "false" | "0" | "no" | "off"
            ),
            // The older form named the request sites the gate acted on.
            None => match set(env, "SINGULARR_REQUEST_GATED_SITES") {
                None => true,
                Some(_) => names("SINGULARR_REQUEST_GATED_SITES", "")
                    .iter()
                    .any(|s| s == "plex" || seerr_ids.contains(s)),
            },
        };
        let request_rules = RequestRulesConfig {
            owners,
            max_seasons: set(env, "SINGULARR_REQUEST_MAX_SEASONS")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(2)
                .clamp(1, 100),
            season_gate,
        };
        let folder =
            |root: &str, default: &str, secs: &str, warnings: &mut Vec<String>| FolderConfig {
                root: set(env, root).unwrap_or_else(|| default.to_string()),
                from_environment: set(env, root).is_some(),
                interval: seconds(env, secs, 21_600, 600, warnings),
            };
        let music = folder(
            "SINGULARR_MUSIC_ROOT",
            "/media/music",
            "SINGULARR_MUSIC_SCAN_SECS",
            &mut warnings,
        );
        let home_movies = folder(
            "SINGULARR_HOME_MOVIES_ROOT",
            "/media/homemovies",
            "SINGULARR_HOME_MOVIES_SCAN_SECS",
            &mut warnings,
        );
        // Other videos are scanned with the home videos, by the one job of both.
        let videos = FolderConfig {
            root: set(env, "SINGULARR_VIDEOS_ROOT").unwrap_or_else(|| "/media/videos".to_string()),
            from_environment: set(env, "SINGULARR_VIDEOS_ROOT").is_some(),
            interval: home_movies.interval,
        };
        // The roots the Radarr integrations keep movies under, mounted read-only at the same
        // paths, so an engine's folder is a path in the container as it stands.
        let movie_folders = MovieFoldersConfig {
            roots: set(env, "SINGULARR_MOVIE_ROOTS")
                .unwrap_or_default()
                .split(',')
                .map(|r| r.trim().trim_end_matches('/').to_string())
                .filter(|r| r.starts_with('/') && r.len() > 1)
                .collect(),
            interval: seconds(env, "SINGULARR_MOVIE_SCAN_SECS", 21_600, 600, &mut warnings),
        };
        let library_scan = seconds(env, "SINGULARR_LIBRARY_SCAN_SECS", 3600, 600, &mut warnings);

        let address = |var: &str, file: Option<String>| {
            set(env, var)
                .or(file.map(|u| u.trim().to_string()).filter(|u| !u.is_empty()))
                .map(|u| base_url(&u))
        };
        let text = |var: &str, file: Option<String>, default: &str| {
            set(env, var)
                .or(file.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()))
                .unwrap_or_else(|| default.to_string())
        };
        let workspace = Workspace {
            name: text("SINGULARR_WORKSPACE_NAME", file_workspace.name, "Singularr"),
            portal: text(
                "SINGULARR_PORTAL_NAME",
                file_workspace.portal,
                "Singularr Requests",
            ),
            url: address("SINGULARR_OWNER_URL", file_workspace.url),
            portal_url: address("SINGULARR_REQUESTS_PUBLIC_URL", file_workspace.portal_url),
            sign_out_url: set(env, "SINGULARR_SIGN_OUT_URL"),
        };

        let prefix = env
            .get("SINGULARR_SEARCH_PREFIX")
            .unwrap_or_else(|| "singularr_".to_string());
        let search = SearchConfig {
            url: set(env, "SINGULARR_SEARCH_URL").and_then(|u| {
                if u.starts_with("http://") || u.starts_with("https://") {
                    Some(base_url(&u))
                } else {
                    warnings.push(
                        "SINGULARR_SEARCH_URL is not an http:// or https:// address; built-in search in use"
                            .to_string(),
                    );
                    None
                }
            }),
            key: set(env, "SINGULARR_SEARCH_KEY"),
            prefix,
            interval: seconds(env, "SINGULARR_SEARCH_INDEX_SECS", 900, 60, &mut warnings),
        };
        if let Some(warning) = search.prefix_warning() {
            warnings.push(warning.to_string());
        }
        let geoip = GeoIpConfig {
            path: set(env, "SINGULARR_GEOIP_PATH"),
            download: set(env, "SINGULARR_GEOIP_DOWNLOAD").map(|v| {
                match v.to_ascii_lowercase().as_str() {
                    "on" | "true" | "yes" | "1" => true,
                    "off" | "false" | "no" | "0" => false,
                    other => {
                        warnings.push(format!(
                            "SINGULARR_GEOIP_DOWNLOAD={other:?} is neither on nor off; the location database is not downloaded"
                        ));
                        false
                    }
                }
            }),
            data_dir: set(env, "SINGULARR_DATA_DIR").unwrap_or_else(|| "/data".to_string()),
        };
        let guides = {
            let download = set(env, "SINGULARR_GUIDES_DOWNLOAD").map(|v| {
                match v.to_ascii_lowercase().as_str() {
                    "on" | "true" | "yes" | "1" => true,
                    "off" | "false" | "no" | "0" => false,
                    other => {
                        warnings.push(format!(
                            "SINGULARR_GUIDES_DOWNLOAD={other:?} is neither on nor off; the guide catalog is not downloaded"
                        ));
                        false
                    }
                }
            });
            // The addresses asked are built from the repository and the branch: each part is
            // letters, digits, `.`, `_` and `-`. Anything else turns the catalog off: nothing
            // is asked at a place the operator did not name.
            let mut off = false;
            let part = singularr_core::guide::layout::is_segment;
            let repository = match set(env, "SINGULARR_GUIDES_REPOSITORY") {
                None => GuidesConfig::REPOSITORY.to_string(),
                Some(r)
                    if r.split_once('/')
                        .is_some_and(|(owner, name)| part(owner) && part(name)) =>
                {
                    r
                }
                Some(r) => {
                    warnings.push(format!(
                        "SINGULARR_GUIDES_REPOSITORY={r:?} is not an owner and a repository (owner/repository); the guide catalog is not downloaded"
                    ));
                    off = true;
                    GuidesConfig::REPOSITORY.to_string()
                }
            };
            let branch = match set(env, "SINGULARR_GUIDES_BRANCH") {
                None => GuidesConfig::BRANCH.to_string(),
                Some(b) if part(&b) => b,
                Some(b) => {
                    warnings.push(format!(
                        "SINGULARR_GUIDES_BRANCH={b:?} is not one branch name of letters, digits, `.`, `_` and `-`; the guide catalog is not downloaded"
                    ));
                    off = true;
                    GuidesConfig::BRANCH.to_string()
                }
            };
            // A folder is looked at once, here: a relative path, a path that is not there and
            // a file are each one warning. The catalog is then off: no pass fails on it hourly.
            let folder = set(env, "SINGULARR_GUIDES_PATH");
            if let Some(path) = &folder
                && let Some(why) = GuidesConfig::bad_folder(path)
            {
                warnings.push(format!(
                    "SINGULARR_GUIDES_PATH={path:?} {why}; the guide catalog is not read"
                ));
                off = true;
            }
            GuidesConfig {
                folder,
                download,
                repository,
                branch,
                off,
            }
        };
        let portal_password = set(env, "SINGULARR_REQUESTS_DB_PASSWORD");
        let portal_role = PortalRoleConfig {
            role: match set(env, "SINGULARR_REQUESTS_DB_ROLE") {
                Some(name) if !plain_role_name(&name) => {
                    return Err(ConfigError::Invalid(
                        "SINGULARR_REQUESTS_DB_ROLE",
                        format!(
                            "`{name}` is not a role name of lowercase letters, digits and _ (at most 63, the first no digit)"
                        ),
                    ));
                }
                Some(name) => Some(name),
                None if portal_password.is_none() => {
                    set(env, "SINGULARR_REQUESTS_DATABASE_URL").and_then(|url| login_of(&url))
                }
                None => None,
            },
            password: portal_password,
        };
        let sync = SyncConfig {
            enabled: set(env, "SINGULARR_SYNC_ENABLED")
                .map(|v| {
                    !matches!(
                        v.to_ascii_lowercase().as_str(),
                        "false" | "0" | "no" | "off"
                    )
                })
                .unwrap_or(true),
            titles: seconds(env, "SINGULARR_SYNC_TITLES_SECS", 900, 60, &mut warnings),
            files_full: seconds(
                env,
                "SINGULARR_SYNC_FILES_FULL_SECS",
                21_600,
                600,
                &mut warnings,
            ),
            files_concurrency: set(env, "SINGULARR_SYNC_FILES_CONCURRENCY")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(2)
                .clamp(1, 4),
            queue: seconds(env, "SINGULARR_SYNC_QUEUE_SECS", 60, 15, &mut warnings),
            // `SINGULARR_SYNC_QBIT_SECS` is the older name and keeps working.
            downloads: seconds(
                env,
                if set(env, "SINGULARR_SYNC_DOWNLOADS_SECS").is_some() {
                    "SINGULARR_SYNC_DOWNLOADS_SECS"
                } else {
                    "SINGULARR_SYNC_QBIT_SECS"
                },
                30,
                10,
                &mut warnings,
            ),
            history: seconds(env, "SINGULARR_SYNC_HISTORY_SECS", 900, 60, &mut warnings),
            history_max_pages: set(env, "SINGULARR_SYNC_HISTORY_MAX_PAGES")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(40)
                .clamp(1, 400),
            jitter: seconds(env, "SINGULARR_SYNC_JITTER_SECS", 20, 0, &mut warnings),
            requests: seconds(env, "SINGULARR_SYNC_REQUESTS_SECS", 300, 60, &mut warnings),
            server: seconds(env, "SINGULARR_SYNC_SERVER_SECS", 3600, 300, &mut warnings),
            processing: seconds(env, "SINGULARR_SYNC_PROCESSING_SECS", 60, 15, &mut warnings),
        };

        let whisper = whisper(env, &mut warnings);
        let ai = ai(env, &mut warnings);
        let own_access = own_access(env, &mut warnings);
        let requests_site = requests_site(
            env,
            workspace.portal_url.as_deref(),
            &portal_role,
            bootstrap.trusted_proxies.as_deref(),
            &mut warnings,
        )?;

        Ok(Config {
            bootstrap,
            policy_path: set(env, "SINGULARR_POLICY")
                .unwrap_or_else(|| "/app/rules/policy.toml".to_string()),
            policy_pinned: set(env, "SINGULARR_POLICY").is_some(),
            flows_path: set(env, "SINGULARR_FLOWS"),
            step_runner: "/app/step-runner.wasm".to_string(),
            placement_socket: set(env, "SINGULARR_PLACEMENT_SOCKET"),
            editions_path: set(env, "SINGULARR_EDITIONS")
                .unwrap_or_else(|| "/app/rules/editions.toml".to_string()),
            workspace,
            management_path,
            management_path_fixed: set(env, "SINGULARR_MANAGEMENT_PATH").is_some(),
            integrations,
            arrs,
            media_servers,
            downloads,
            seerr,
            processors,
            tautulli,
            request_rules,
            music,
            home_movies,
            videos,
            movie_folders,
            native_storage: NativeStorageRoots {
                movies: native_roots(env, "SINGULARR_NATIVE_MOVIE_ROOT")?,
                shows: native_roots(env, "SINGULARR_NATIVE_SHOW_ROOT")?,
                downloads: native_root(env, "SINGULARR_NATIVE_DOWNLOAD_ROOT")?,
                imports: import_roots(env)?,
            },
            library_scan,
            tmdb_token: set(env, "SINGULARR_TMDB_TOKEN"),
            tvdb_key: set(env, "SINGULARR_TVDB_KEY"),
            opensubtitles: SubtitleAccount {
                key: set(env, "SINGULARR_OPENSUBTITLES_API_KEY"),
                user: set(env, "SINGULARR_OPENSUBTITLES_USER"),
                password: set(env, "SINGULARR_OPENSUBTITLES_PASSWORD"),
            },
            whisper,
            ai,
            saved_services: Vec::new(),
            resting_services: Vec::new(),
            own_access,
            watch_region: watch_region(env),
            connection_key: set(env, "SINGULARR_CONNECTION_KEY"),
            plex_web_url: set(env, "SINGULARR_PLEX_WEB_URL")
                .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                .map(|u| base_url(&u))
                .unwrap_or_else(|| "https://app.plex.tv/desktop".to_string()),
            search,
            geoip,
            guides,
            portal_role,
            requests_site,
            sync,
            warnings,
        })
    }

    pub fn arr(&self, id: &str) -> Option<&ArrConfig> {
        self.arrs.iter().find(|a| a.id.eq_ignore_ascii_case(id))
    }

    pub fn integration(&self, id: &str) -> Option<&Integration> {
        self.integrations.iter().find(|i| i.id == id)
    }

    /// The first configured media server, by its id: the first the engines read. Its albums and
    /// artists have the short ids (`album-<key>`) a server's had before more than one was read.
    pub fn first_media_server(&self) -> Option<&str> {
        self.media_servers
            .iter()
            .find(|m| m.configured())
            .map(|m| m.id.as_str())
    }

    /// The ids of every listed integration, configured or not.
    pub fn integration_ids(&self) -> Vec<String> {
        self.integrations.iter().map(|i| i.id.clone()).collect()
    }
}

/// A role name that needs no quotes in SQL as far as its characters go: lowercase letters,
/// digits and `_`, at most 63, the first no digit (`SINGULARR_REQUESTS_DB_ROLE`).
pub fn plain_role_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn secret(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("set ({} characters)", s.chars().count()),
        None => "unset".to_string(),
    }
}

/// The startup printout. No secret appears in it: keys, passwords and tokens are shown as
/// set or unset, and the database password is replaced.
impl fmt::Display for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Singularr configuration")?;
        writeln!(
            f,
            "  DATABASE_URL                   {}",
            redact_url(&self.bootstrap.database_url)
        )?;
        writeln!(
            f,
            "  SINGULARR_DB_MAX_CONNECTIONS   {}",
            self.bootstrap.db_max_connections
        )?;
        writeln!(
            f,
            "  SINGULARR_REQUESTS_DB_ROLE     {}",
            self.portal_role
                .role
                .as_deref()
                .unwrap_or("unset (the role of deploy/requests-role.sql)")
        )?;
        writeln!(
            f,
            "  SINGULARR_REQUESTS_DB_PASSWORD {}",
            secret(&self.portal_role.password)
        )?;
        writeln!(
            f,
            "  {REQUESTS_LISTEN_VAR}      {}",
            match &self.requests_site {
                RequestsSite::Off => "off (the request site is not served)".to_string(),
                RequestsSite::NoLogin =>
                    "not served by this process (it has no database login for the site)".to_string(),
                RequestsSite::Here(site) => format!(
                    "{} (the request site, for {})",
                    site.listen,
                    redact_url(&site.public_url)
                ),
            }
        )?;
        writeln!(f, "  SINGULARR_POLICY               {}", self.policy_path)?;
        writeln!(f, "  SINGULARR_EDITIONS             {}", self.editions_path)?;
        writeln!(
            f,
            "  SINGULARR_FLOWS                {}",
            self.flows_path.as_deref().unwrap_or("unset")
        )?;
        writeln!(
            f,
            "  SINGULARR_INSTANCE             {}",
            self.bootstrap.instance_path.as_deref().unwrap_or("unset")
        )?;
        let w = &self.workspace;
        writeln!(
            f,
            "  workspace                      {} at {}",
            w.name,
            w.url
                .as_deref()
                .map_or_else(|| "no public address".to_string(), redact_url)
        )?;
        writeln!(
            f,
            "  portal                         {} at {}",
            w.portal,
            w.portal_url
                .as_deref()
                .map_or_else(|| "no public address".to_string(), redact_url)
        )?;
        writeln!(
            f,
            "  SINGULARR_SIGN_OUT_URL         {}",
            w.sign_out_url
                .as_deref()
                .map_or_else(|| "unset".to_string(), redact_url)
        )?;
        if self.integrations.is_empty() {
            writeln!(f, "  integrations                   none")?;
        }
        for i in &self.integrations {
            let key = format!("{} {}", i.secret_var, secret(&i.secret));
            // What the configuration says Singularr may do with it, when it says.
            let access = match &i.access {
                Some(grant) => format!(", access {}", grant.as_text()),
                None => String::new(),
            };
            let printable = |url: &Option<String>| match (i.kind, url.as_deref()) {
                (IntegrationType::Plex, Some(value)) => {
                    visible_plex_url(Some(value), i.secret.as_deref())
                        .or_else(|| Some("(withheld)".to_owned()))
                }
                (_, value) => value.map(redact_url),
            };
            let web = printable(&i.web_url)
                .map(|web| format!(", web app at {web}"))
                .unwrap_or_default();
            writeln!(
                f,
                "  integration {:<16} {} \"{}\" at {} ({}{}, {key}{access}{web}; from the {})",
                i.id,
                i.kind.as_str(),
                i.name,
                printable(&i.url).as_deref().unwrap_or("unset"),
                if i.user.is_some() { "user set, " } else { "" },
                i.role,
                i.source
            )?;
        }
        let r = &self.request_rules;
        writeln!(
            f,
            "  SINGULARR_REQUEST_OWNERS       {}",
            r.owners
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",")
        )?;
        writeln!(f, "  SINGULARR_REQUEST_MAX_SEASONS  {}", r.max_seasons)?;
        writeln!(
            f,
            "  SINGULARR_REQUEST_SEASON_GATE  {}",
            if r.season_gate { "on" } else { "off" }
        )?;
        writeln!(
            f,
            "  SINGULARR_MUSIC_ROOT           {} (scanned every {} s)",
            self.music.root,
            self.music.interval.as_secs()
        )?;
        writeln!(
            f,
            "  SINGULARR_HOME_MOVIES_ROOT     {} (scanned every {} s)",
            self.home_movies.root,
            self.home_movies.interval.as_secs()
        )?;
        writeln!(f, "  SINGULARR_VIDEOS_ROOT          {}", self.videos.root)?;
        writeln!(
            f,
            "  SINGULARR_MOVIE_ROOTS          {} (scanned every {} s)",
            if self.movie_folders.roots.is_empty() {
                "none, the scan is off".to_string()
            } else {
                self.movie_folders.roots.join(",")
            },
            self.movie_folders.interval.as_secs()
        )?;
        writeln!(
            f,
            "  SINGULARR_TMDB_TOKEN           {}",
            secret(&self.tmdb_token)
        )?;
        writeln!(
            f,
            "  SINGULARR_TVDB_KEY             {}",
            secret(&self.tvdb_key)
        )?;
        for (name, value) in [
            ("API_KEY ", &self.opensubtitles.key),
            ("USER    ", &self.opensubtitles.user),
            ("PASSWORD", &self.opensubtitles.password),
        ] {
            writeln!(f, "  SINGULARR_OPENSUBTITLES_{name} {}", secret(value))?;
        }
        writeln!(
            f,
            "  SINGULARR_WHISPER_URL          {}",
            self.whisper
                .as_ref()
                .map_or("not set".into(), |w| redact_url(&w.url))
        )?;
        writeln!(
            f,
            "  SINGULARR_AI_URL               {}",
            self.ai
                .as_ref()
                .map_or("not set".into(), |a| redact_url(&a.url))
        )?;
        writeln!(f, "  SINGULARR_WATCH_REGION         {}", self.watch_region)?;
        writeln!(
            f,
            "  SINGULARR_PLEX_WEB_URL         {}",
            redact_url(&self.plex_web_url)
        )?;
        writeln!(
            f,
            "  SINGULARR_SEARCH_URL           {}",
            self.search
                .url
                .as_deref()
                .map(redact_url)
                .unwrap_or_else(|| "unset (built-in search)".to_string())
        )?;
        writeln!(
            f,
            "  SINGULARR_SEARCH_KEY           {}",
            secret(&self.search.key)
        )?;
        writeln!(f, "  SINGULARR_SEARCH_PREFIX        {}", self.search.prefix)?;
        writeln!(
            f,
            "  SINGULARR_SEARCH_INDEX_SECS    {}",
            self.search.interval.as_secs()
        )?;
        writeln!(
            f,
            "  SINGULARR_GEOIP_PATH           {}",
            self.geoip.path.as_deref().unwrap_or("unset")
        )?;
        writeln!(
            f,
            "  SINGULARR_GEOIP_DOWNLOAD       {}",
            match self.geoip.download {
                Some(true) => "on",
                Some(false) => "off",
                None => "unset (Settings, on by default)",
            }
        )?;
        writeln!(
            f,
            "  SINGULARR_DATA_DIR             {}",
            self.geoip.data_dir
        )?;
        writeln!(
            f,
            "  SINGULARR_GUIDES_DOWNLOAD      {}",
            match self.guides.download {
                Some(true) => "on",
                Some(false) => "off",
                None => "unset (Settings, on by default)",
            }
        )?;
        writeln!(
            f,
            "  SINGULARR_GUIDES_REPOSITORY    {}",
            self.guides.repository
        )?;
        writeln!(f, "  SINGULARR_GUIDES_BRANCH        {}", self.guides.branch)?;
        writeln!(
            f,
            "  SINGULARR_GUIDES_PATH          {}",
            self.guides.folder.as_deref().unwrap_or("unset")
        )?;
        writeln!(
            f,
            "  SINGULARR_OWNER_EMAILS         {} address(es)",
            self.bootstrap
                .owner_emails
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .count()
        )?;
        writeln!(
            f,
            "  SINGULARR_EDGE_TOKEN           {}",
            match (
                self.bootstrap.edge_token_set,
                self.bootstrap.edge_token_placeholder
            ) {
                (true, _) => "set",
                (false, true) => "still the placeholder",
                (false, false) => "unset",
            }
        )?;
        writeln!(
            f,
            "  SINGULARR_TRUSTED_PROXY_IPS    {}",
            self.bootstrap.trusted_proxies.as_deref().unwrap_or("unset")
        )?;
        writeln!(
            f,
            "  SINGULARR_METRICS_TOKEN        {}",
            if self.bootstrap.metrics_token_placeholder {
                "still the placeholder".to_string()
            } else {
                secret(&self.bootstrap.metrics_token)
            }
        )?;
        let s = &self.sync;
        writeln!(f, "  SINGULARR_SYNC_ENABLED         {}", s.enabled)?;
        writeln!(f, "  SINGULARR_SYNC_TITLES_SECS     {}", s.titles.as_secs())?;
        writeln!(
            f,
            "  SINGULARR_SYNC_FILES_FULL_SECS {}",
            s.files_full.as_secs()
        )?;
        writeln!(
            f,
            "  SINGULARR_SYNC_FILES_CONCURRENCY {}",
            s.files_concurrency
        )?;
        writeln!(f, "  SINGULARR_SYNC_QUEUE_SECS      {}", s.queue.as_secs())?;
        writeln!(
            f,
            "  SINGULARR_SYNC_DOWNLOADS_SECS  {}",
            s.downloads.as_secs()
        )?;
        writeln!(
            f,
            "  SINGULARR_SYNC_HISTORY_SECS    {}",
            s.history.as_secs()
        )?;
        writeln!(
            f,
            "  SINGULARR_SYNC_HISTORY_MAX_PAGES {}",
            s.history_max_pages
        )?;
        writeln!(f, "  SINGULARR_SYNC_JITTER_SECS     {}", s.jitter.as_secs())?;
        writeln!(
            f,
            "  SINGULARR_SYNC_REQUESTS_SECS   {}",
            s.requests.as_secs()
        )?;
        writeln!(f, "  SINGULARR_SYNC_SERVER_SECS     {}", s.server.as_secs())?;
        writeln!(
            f,
            "  SINGULARR_SYNC_PROCESSING_SECS {}",
            s.processing.as_secs()
        )?;
        write!(
            f,
            "  SINGULARR_HTTP_TIMEOUT_SECS    {}",
            self.bootstrap.http_timeout.as_secs()
        )?;
        for w in &self.warnings {
            write!(f, "\n  warning: {w}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
