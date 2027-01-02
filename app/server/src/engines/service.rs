//! The configured engines and integrations, their recorded health, and the shadow parse with
//! an arr.

use super::access::{AccessBook, AccessState};
use super::arr;
use super::clients;
use super::jellyfin::{self, Dialect};
use super::model::{EngineStatus, IntegrationView, ShadowParseRequest, ShadowParseResponse};
use super::plex;
use super::seerr;
use super::store;
use super::tautulli::{self, Tautulli};
use super::{
    DownloadClient, FoundRelease, LibraryEngine, MediaServer, PlayHistory, Processor, RequestSite,
};
use crate::catalog::model::ArrReading;
use crate::core::config::{
    ArrKind, Config, Integration, IntegrationType, MediaServerConfig, MediaServerKind,
};
use crate::core::error::{AppError, AppResult};
use crate::core::geoip::{self, GeoIp};
use crate::core::journal::{Journal, JournalTx, event};
use crate::core::observe;
use crate::core::outbound::{Allowlist, Calls, Outbound, OutboundError};
use crate::core::units;
use crate::guides::source as guides;
use crate::policy::{ActivePolicy, first_lane_of_arr};
use crate::releases::service::{differences, reading_of};
use serde_json::json;
use singularr_connector_servers::{self as servers, LibraryServer};
use singularr_sdk::upkeep::Upkeep;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// An engine that is listed in the configuration, reachable or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineSlot {
    pub id: String,
    /// The integration type: `radarr`, `sonarr`, a download client's (`qbittorrent`,
    /// `sabnzbd`, ...), `seerr`, `plex`, a processing service's, `tautulli`.
    pub kind: String,
    pub library: Option<String>,
    pub configured: bool,
}

/// True for the kinds of engine that are arrs.
fn is_arr(kind: &str) -> bool {
    kind == ArrKind::Radarr.as_str() || kind == ArrKind::Sonarr.as_str()
}

/// Every engine this run talks to.
pub struct EngineSet {
    pub placement_socket: Option<std::path::PathBuf>,
    pub(crate) recording_mounts: crate::homemovies::facts::Mounts,
    pub arrs: Vec<Arc<dyn LibraryEngine>>,
    pub(crate) folder_clients: std::collections::HashMap<String, arr::ArrClient>,
    /// Every download client that is configured, torrents and usenet alike.
    pub download_clients: Vec<Arc<dyn DownloadClient>>,
    /// The Seerr integration requests are read from, when it is configured.
    pub request_sites: Vec<Arc<dyn RequestSite>>,
    /// The media servers that are configured (Plex, Jellyfin, Emby), in the configuration's
    /// order.
    pub media_servers: Vec<Arc<dyn MediaServer>>,
    /// The same servers as the library of an import reads and scans them.
    pub library_servers: Vec<Arc<dyn LibraryServer>>,
    /// The processing services that are configured: workers and bridges.
    pub processors: Vec<Arc<dyn Processor>>,
    /// The play history plays are imported from (Tautulli), when it is configured.
    pub play_history: Option<Arc<dyn PlayHistory>>,
    pub feeds: super::feeds::Sources,
    pub(crate) preflight: super::storage::LastPreflight,
    pub(crate) request_preflight: super::storage::LastPreflight,
    pub(crate) listings: super::storage::ListingProofs,
    /// The key the links of releases are sealed with.
    pub sealer: super::feeds::Sealer,
    pub indexers: Vec<Arc<dyn singularr_sdk::indexers::IndexerSource>>,
    /// Where missing subtitles are looked for and made, when either is set.
    pub subtitles: Option<crate::subtitles::Subtitles>,
    /// The services that do one of Singularr's own jobs beside it. They are read, never changed.
    pub upkeeps: Vec<Arc<dyn Upkeep>>,
    /// The way out they all take. A service is tried over it before it is saved.
    pub(crate) out: Option<Outbound>,
    pub slots: Vec<EngineSlot>,
    /// What Singularr may do with each integration: read it, or read it and act on it.
    pub access: AccessBook,
    /// Matching owner replicas share the generation in force for new requests.
    pub(crate) request_run: std::sync::OnceLock<String>,
    /// The titles a manager searches for now.
    pub searches: Searches,
    /// The location database the statistics place addresses with: the plays' loop of locations
    /// puts a file in use, the routes read it.
    pub geoip: GeoIp,
}

/// How long the releases a search found can be grabbed by their names here: the managers keep
/// what an interactive search found about as long.
pub const FOUND_KEPT: Duration = Duration::from_secs(30 * 60);

/// The titles a manager is searching for now, each by a key of the caller's (`title:12`), so a
/// second search of a title is refused while the first runs (a search asks every indexer); and
/// what the last search of each title found, so a grab names a release that search listed.
#[derive(Debug, Default)]
pub struct Searches {
    held: Mutex<HashSet<String>>,
    found: Mutex<HashMap<String, LastSearch>>,
}

#[derive(Debug)]
struct LastSearch {
    at: Instant,
    scope: (Option<i32>, Option<i32>),
    releases: Vec<FoundRelease>,
}

/// The titles of one search, held until it is dropped.
#[derive(Debug)]
pub struct SearchHold<'a> {
    set: &'a Searches,
    keys: Vec<String>,
}

impl Searches {
    /// Hold these titles for a search. `None` when one of them is held by another search; then
    /// none is held.
    pub fn hold(&self, keys: &[String]) -> Option<SearchHold<'_>> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if keys.iter().any(|k| held.contains(k)) {
            return None;
        }
        held.extend(keys.iter().cloned());
        Some(SearchHold {
            set: self,
            keys: keys.to_vec(),
        })
    }

    /// Whether a search holds this title now.
    pub fn running(&self, key: &str) -> bool {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key)
    }

    /// Keep what a search of a title found, in place of what the one before found. Searches
    /// older than [`FOUND_KEPT`] are let go.
    pub fn keep(&self, key: &str, found: Vec<FoundRelease>) {
        self.keep_scope(key, (None, None), found);
    }

    pub(crate) fn keep_scope(
        &self,
        key: &str,
        scope: (Option<i32>, Option<i32>),
        releases: Vec<FoundRelease>,
    ) {
        let mut kept = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|_, last| last.at.elapsed() < FOUND_KEPT);
        kept.insert(
            key.to_string(),
            LastSearch {
                at: Instant::now(),
                scope,
                releases,
            },
        );
    }

    /// Read the bounded comparison sample without extending the grab window.
    pub(crate) fn sample(
        &self,
        key: &str,
        scope: (Option<i32>, Option<i32>),
    ) -> Option<(u64, Vec<FoundRelease>)> {
        let kept = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        let last = kept.get(key)?;
        let age = last.at.elapsed();
        (last.scope == scope && age < FOUND_KEPT).then(|| {
            (
                age.as_secs(),
                last.releases.iter().take(20).cloned().collect(),
            )
        })
    }

    /// The release the last search of a title found under this guid and indexer, while it is
    /// kept.
    pub fn found(&self, key: &str, guid: &str, indexer_id: i64) -> Option<FoundRelease> {
        let kept = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        let last = kept.get(key)?;
        if last.at.elapsed() >= FOUND_KEPT {
            return None;
        }
        last.releases
            .iter()
            .find(|r| r.guid == guid && r.indexer_id == indexer_id)
            .cloned()
    }
}

impl Drop for SearchHold<'_> {
    fn drop(&mut self) {
        let mut held = self.set.held.lock().unwrap_or_else(PoisonError::into_inner);
        for k in &self.keys {
            held.remove(k);
        }
    }
}

/// Each server's registration supplies its root, allowed calls and constructor.
fn media_registration(kind: MediaServerKind) -> &'static servers::Registration {
    match kind {
        MediaServerKind::Plex => &servers::PLEX,
        MediaServerKind::Jellyfin => &servers::JELLYFIN,
        MediaServerKind::Emby => &servers::EMBY,
    }
}

fn media_server_calls(m: &MediaServerConfig, url: &str) -> (String, Calls) {
    let registration = media_registration(m.kind);
    ((registration.root)(url), (registration.calls)())
}

struct ConfiguredServer<'a>(&'a MediaServerConfig, &'a Outbound);

impl servers::Endpoints for ConfiguredServer<'_> {
    fn plex(&self) -> Option<Arc<dyn servers::PlexEndpoint>> {
        Some(Arc::new(plex::Configured::new(self.0, self.1.clone())?))
    }
    fn alternate(&self, dialect: Dialect) -> Option<Arc<dyn servers::ActEndpoint>> {
        Some(Arc::new(jellyfin::Configured::new(
            self.0,
            dialect,
            self.1.clone(),
        )?))
    }
}

fn media_server(
    m: &MediaServerConfig,
    config: &Config,
    out: &Outbound,
    libraries: &mut Vec<Arc<dyn LibraryServer>>,
) -> Option<Arc<dyn MediaServer>> {
    let web = if m.kind == MediaServerKind::Plex {
        config.plex_web_url.as_str()
    } else {
        m.web_url.as_deref().or(m.url.as_deref())?
    };
    let server =
        (media_registration(m.kind).connect)(m.id.clone(), web, &ConfiguredServer(m, out))?;
    libraries.push(server.library());
    Some(server.reader())
}

/// The addresses that are taken: those of the allowlist, and of every integration that is listed and
/// still awaits its key or has no adapter.
pub(crate) fn reserved(config: &Config) -> Result<Allowlist, OutboundError> {
    let mut reserved = allowlist(config)?;
    for i in &config.integrations {
        if let Some(base) = &i.url {
            reserved.allow_engine(&i.id, base, &[])?;
        }
    }
    Ok(reserved)
}

/// The outbound allowlist for a configuration: the metadata providers, plus the origin of
/// every configured integration Singularr reads, each with the calls beyond GET its adapter
/// declares. A download client takes the reads its adapter lists, the add of a release and, for
/// a torrent client, the removal of one (Transmission, Deluge and NZBGet take no GET at all: one
/// path carries every call, told apart by its body); a Seerr integration reads and can submit a
/// request; a media server takes the GETs its adapter
/// declares and nothing else; a manager takes GET and its acts (search, grab, import, remove);
/// a processing service takes what its adapter lists (a worker's record store in its reading
/// modes, its acts). Every act passes only while that integration's access is `act`.
pub fn allowlist(config: &Config) -> Result<Allowlist, OutboundError> {
    let mut allow = Allowlist::with_metadata_providers();
    for a in config.arrs.iter().filter(|a| a.configured()) {
        if let Some(url) = &a.url {
            allow.allow_integration(&a.id, url, (arr::registration(a.kind).calls)())?;
        }
    }
    for c in config.downloads.iter().filter(|c| c.configured()) {
        if let Some(url) = &c.url {
            allow.allow_integration(&c.id, url, clients::calls(c.kind))?;
        }
    }
    for i in config
        .integrations
        .iter()
        .filter(|i| i.kind.manages_indexers() && i.configured())
    {
        if let Some(url) = &i.url {
            let calls = if i.kind == IntegrationType::Jackett {
                singularr_connector_jackett::REGISTRATION.calls
            } else {
                singularr_connector_prowlarr::REGISTRATION.calls
            };
            allow.allow_integration(&i.id, url, calls())?;
        }
    }
    for i in config.integrations.iter().filter(|i| i.configured()) {
        if let (Some(service), Some(url)) = (super::upkeep::registration(i.kind), &i.url) {
            allow.allow_integration(&i.id, url, service.calls())?;
        }
    }
    for site in config.seerr.iter().filter(|s| s.configured()) {
        allow.allow_integration(&site.id, &site.url, (seerr::REGISTRATION.calls)())?;
    }
    for m in config.media_servers.iter().filter(|m| m.secret.is_some()) {
        if let Some(url) = m.endpoint() {
            let (root, calls) = media_server_calls(m, &url);
            allow.allow_integration(&m.id, &root, calls)?;
        }
    }
    // Tautulli takes GETs of its API with the commands that read, and nothing else: its API
    // takes the commands that change or delete things as GETs too.
    if let Some(t) = config.tautulli.as_ref().filter(|t| t.configured())
        && let Some(url) = &t.url
    {
        allow.allow_integration(
            &t.id,
            url,
            (singularr_connector_tautulli::REGISTRATION.calls)(),
        )?;
    }
    for p in &config.processors {
        if let Some(url) = &p.url {
            let calls = (super::processors::registration(p.kind).calls)();
            allow.allow_integration(&p.id, url, calls)?;
        }
    }
    if super::access::subtitles(config).is_some() {
        allow.allow_subtitles();
    }
    if let Some(service) = &config.whisper
        && super::access::whisper(config).is_some()
    {
        allow.allow_integration(
            super::access::WHISPER,
            &service.url,
            singularr_sdk::whisper::calls(),
        )?;
    }
    if let Some(service) = &config.ai
        && super::access::ai(config).is_some()
    {
        use singularr_sdk::ai::{CHAT_BELOW, calls, calls_beside};
        // One server can be both services.
        let both = config
            .whisper
            .as_ref()
            .is_some_and(|w| w.url == service.url && super::access::whisper(config).is_some());
        let (at, calls) = if both {
            (format!("{}{CHAT_BELOW}", service.url), calls_beside())
        } else {
            (service.url.clone(), calls())
        };
        allow.allow_integration(super::access::AI, &at, calls)?;
    }
    // Singularr's own search index, when one is configured: not an engine, so it takes writes.
    if let Some((url, _)) = config.search.meilisearch() {
        allow.allow_service("meilisearch", url)?;
    }
    // The location database's monthly file: GET of that one file and nothing else. No address
    // is sent there. It is listed unless the operator names a file of their own or the
    // environment turns the download off. Listed, the switch in Settings turns it off and on without a
    // restart. Nothing is sent while the download is off (`plays::locations`).
    if config.geoip.may_download() {
        allow.allow_integration(geoip::LABEL, geoip::ORIGIN, geoip::calls())?;
    }
    // The guide catalog: the commit of the configured branch and that commit's listing on
    // GitHub's API, then files by that commit's id. A file's address by a branch's name is no
    // listed call. The two addresses are listed unless a folder is named or the environment
    // turns the download off. Listed, the switch in Settings turns it off and on without a
    // restart. Nothing is sent while the download is off (`guides::pass`).
    if config.guides.may_download() {
        allow.allow_integration(
            guides::LABEL,
            &guides::api_address(&config.guides),
            guides::api_calls(&config.guides.branch),
        )?;
        allow.allow_integration(
            guides::LABEL,
            &guides::raw_address(&config.guides),
            guides::raw_calls(),
        )?;
    }
    // Each integration is called by its type's profile.
    for i in &config.integrations {
        allow.set_profile(&i.id, i.kind.manifest().http);
    }
    // The guide catalog's two hosts by their own. Its label and the location database's hold a
    // colon: no integration's id can be either. No integration takes this profile or shares a
    // pause with them.
    allow.set_profile(guides::LABEL, guides::PROFILE);
    Ok(allow)
}

impl EngineSet {
    pub fn from_config(config: &Config, out: &Outbound) -> EngineSet {
        let mut arrs: Vec<Arc<dyn LibraryEngine>> = Vec::new();
        let mut slots = Vec::new();
        for arr in &config.arrs {
            let client = arr::adapter(arr, out);
            slots.push(EngineSlot {
                id: arr.id.clone(),
                kind: arr.kind.as_str().to_string(),
                library: Some(arr.library.clone()),
                configured: client.is_some(),
            });
            if let Some(engine) = client {
                arrs.push(engine);
            }
        }
        let mut download_clients: Vec<Arc<dyn DownloadClient>> = Vec::new();
        for c in &config.downloads {
            let adapter = clients::adapter(c, out);
            slots.push(EngineSlot {
                id: c.id.clone(),
                kind: c.kind.as_str().to_string(),
                library: None,
                configured: adapter.is_some(),
            });
            download_clients.extend(adapter);
        }
        let mut request_sites: Vec<Arc<dyn RequestSite>> = Vec::new();
        for site in &config.seerr {
            let client = seerr::connect(site, out.clone());
            slots.push(EngineSlot {
                id: site.id.clone(),
                kind: seerr::KIND.to_string(),
                library: None,
                configured: client.is_some(),
            });
            if let Some(client) = client {
                request_sites.push(client);
            }
        }
        let mut media_servers: Vec<Arc<dyn MediaServer>> = Vec::new();
        let mut library_servers = Vec::new();
        for m in &config.media_servers {
            let server = media_server(m, config, out, &mut library_servers);
            slots.push(EngineSlot {
                id: m.id.clone(),
                kind: m.kind.as_str().to_string(),
                library: None,
                configured: server.is_some(),
            });
            media_servers.extend(server);
        }
        let mut processors: Vec<Arc<dyn Processor>> = Vec::new();
        for p in &config.processors {
            let adapter = super::processors::connect(p, out);
            slots.push(EngineSlot {
                id: p.id.clone(),
                kind: p.kind.as_str().to_string(),
                library: None,
                configured: adapter.is_some(),
            });
            processors.extend(adapter);
        }
        let play_history: Option<Arc<dyn PlayHistory>> = config.tautulli.as_ref().and_then(|t| {
            let history =
                Tautulli::new(t, out.clone()).map(|h| Arc::new(h) as Arc<dyn PlayHistory>);
            slots.push(EngineSlot {
                id: t.id.clone(),
                kind: tautulli::KIND.to_string(),
                library: None,
                configured: history.is_some(),
            });
            history
        });
        let mut indexers: Vec<Arc<dyn singularr_sdk::indexers::IndexerSource>> = Vec::new();
        for i in config
            .integrations
            .iter()
            .filter(|i| i.kind.manages_indexers())
        {
            let configured = i.configured();
            slots.push(EngineSlot {
                id: i.id.clone(),
                kind: i.kind.as_str().to_owned(),
                library: None,
                configured,
            });
            if let (Some(base), Some(key)) = (&i.url, &i.secret) {
                indexers.push(if i.kind == IntegrationType::Jackett {
                    // Jackett takes its key in the query alone.
                    let at = base.trim_end_matches('/');
                    Arc::new(
                        singularr_connector_jackett::REGISTRATION.connect(i.id.clone(), |path| {
                            out.feed_endpoint(format!("{at}{path}"), Some(key.clone()))
                        }),
                    )
                } else {
                    Arc::new(
                        singularr_connector_prowlarr::REGISTRATION.connect(i.id.clone(), |path| {
                            out.api_key_endpoint(&i.id, base, path, key)
                        }),
                    )
                });
            }
        }
        let mut upkeeps: Vec<Arc<dyn Upkeep>> = Vec::new();
        for i in &config.integrations {
            if super::upkeep::registration(i.kind).is_none() {
                continue;
            }
            slots.push(EngineSlot {
                id: i.id.clone(),
                kind: i.kind.as_str().to_owned(),
                library: None,
                configured: i.configured(),
            });
            upkeeps.extend(super::upkeep::connect(i, out));
        }
        let mut set = EngineSet::new(arrs, download_clients, slots)
            .with_request_sites(request_sites)
            .with_processors(processors);
        // The reserved id can also belong to a configured integration. Only
        // the actual worker may keep its permissions or receive placements.
        set.folder_clients = config
            .arrs
            .iter()
            .filter_map(|a| arr::connect(a, out.clone()).map(|client| (a.id.clone(), client)))
            .collect();
        set.recording_mounts = config.into();
        set.placement_socket = super::access::placement(config)
            .and(config.placement_socket.as_ref())
            .map(std::path::PathBuf::from);
        set.media_servers = media_servers;
        set.library_servers = library_servers;
        set.play_history = play_history;
        set.feeds = super::feeds::Sources::beside(indexers.clone());
        set.indexers = indexers;
        set.upkeeps = upkeeps;
        set.subtitles = crate::subtitles::Subtitles::connect(config, out);
        set.out = Some(out.clone());
        set.sealer = super::feeds::Sealer::of(config);
        // The book shares the switches of the allowlist the adapters call through, so what it
        // says is what `core::outbound` enforces.
        set.access = super::access::access_book(config, out.allowlist());
        set
    }

    /// A set of these managers and download clients (a list, or `None` and `Some` for none
    /// and one), with the slots of the configuration.
    pub fn new(
        arrs: Vec<Arc<dyn LibraryEngine>>,
        download_clients: impl IntoIterator<Item = Arc<dyn DownloadClient>>,
        slots: Vec<EngineSlot>,
    ) -> EngineSet {
        EngineSet {
            folder_clients: Default::default(),
            arrs,
            download_clients: download_clients.into_iter().collect(),
            request_sites: Vec::new(),
            media_servers: Vec::new(),
            library_servers: Vec::new(),
            processors: Vec::new(),
            play_history: None,
            indexers: Vec::new(),
            upkeeps: Vec::new(),
            subtitles: None,
            out: None,
            feeds: Default::default(),
            preflight: Default::default(),
            request_preflight: Default::default(),
            listings: Default::default(),
            sealer: Default::default(),
            slots,
            access: AccessBook::default(),
            request_run: std::sync::OnceLock::new(),
            searches: Searches::default(),
            geoip: GeoIp::default(),
            placement_socket: None,
            recording_mounts: Default::default(),
        }
    }

    /// The same set with these Seerr sites. Their slots are listed by the caller.
    pub fn with_request_sites(mut self, sites: Vec<Arc<dyn RequestSite>>) -> EngineSet {
        self.request_sites = sites;
        self
    }

    /// The same set with these processing services. Their slots are listed by the caller.
    pub fn with_processors(mut self, processors: Vec<Arc<dyn Processor>>) -> EngineSet {
        self.processors = processors;
        self
    }

    /// The service beside Singularr of an integration, when it is configured.
    pub fn upkeep(&self, id: &str) -> Option<&Arc<dyn Upkeep>> {
        self.upkeeps.iter().find(|u| u.id() == id)
    }

    /// The processing service of an integration, when it is configured.
    pub fn processor(&self, id: &str) -> Option<&Arc<dyn Processor>> {
        self.processors.iter().find(|p| p.id() == id)
    }

    /// The first media server: the one read where a record names no server of its own (the
    /// workspace's server name, a recording asked for without one).
    pub fn media_server(&self) -> Option<&Arc<dyn MediaServer>> {
        self.media_servers.first()
    }

    /// The media server of an integration, when it is configured.
    pub fn media_server_of(&self, id: &str) -> Option<&Arc<dyn MediaServer>> {
        self.media_servers.iter().find(|s| s.id() == id)
    }

    /// The same server as the library of an import uses it: its read-back and its scan.
    pub fn library_server(&self, id: &str) -> Option<&Arc<dyn LibraryServer>> {
        self.library_servers.iter().find(|s| s.id() == id)
    }

    /// The Plex server, when one is configured: the server a play history of Plex (Tautulli)
    /// tells of.
    pub fn plex_server(&self) -> Option<&Arc<dyn MediaServer>> {
        self.media_servers.iter().find(|s| s.kind() == plex::KIND)
    }

    /// The download client of an integration, when it is configured.
    pub fn download_client(&self, id: &str) -> Option<&Arc<dyn DownloadClient>> {
        self.download_clients.iter().find(|c| c.id() == id)
    }

    pub fn arr(&self, id: &str) -> Option<&Arc<dyn LibraryEngine>> {
        self.arrs
            .iter()
            .find(|a| a.engine().id.eq_ignore_ascii_case(id))
    }

    /// The Seerr integration that takes requests for this media server (`plex`), when it is
    /// configured.
    pub fn request_site(&self, site: &str) -> Option<&Arc<dyn RequestSite>> {
        self.request_sites
            .iter()
            .find(|s| s.site().eq_ignore_ascii_case(site))
    }

    /// Ids of the arrs in the configuration, configured or not.
    pub fn arr_ids(&self) -> Vec<String> {
        self.slots
            .iter()
            .filter(|s| is_arr(&s.kind))
            .map(|s| s.id.clone())
            .collect()
    }

    /// True when every arr integration of the configuration has an address and a key.
    pub fn every_arr_configured(&self) -> bool {
        let mut arrs = self.slots.iter().filter(|s| is_arr(&s.kind)).peekable();
        arrs.peek().is_some() && arrs.all(|s| s.configured)
    }

    pub fn slot(&self, id: &str) -> Option<&EngineSlot> {
        self.slots.iter().find(|s| s.id == id)
    }

    /// The passes the loops of this set report on, by integration: the names `lifecycle::sync`,
    /// `lifecycle::server`, `requests::sync`, `processing` and `plays` give them. With the sync
    /// off no loop runs.
    pub fn passes(&self, sync: bool) -> Vec<(String, &'static str)> {
        let mut out = Vec::new();
        if !sync {
            return out;
        }
        for arr in &self.arrs {
            let id = arr.engine().id.clone();
            out.extend(["titles", "queue", "history"].map(|p| (id.clone(), p)));
        }
        for client in &self.download_clients {
            out.push((client.id().to_string(), "downloads"));
        }
        for server in &self.media_servers {
            out.push((server.id().to_string(), "server"));
            if server.keeps_history() {
                out.push((server.id().to_string(), "plays"));
            }
        }
        for site in &self.request_sites {
            out.push((site.id().to_string(), "requests"));
        }
        for processor in &self.processors {
            out.push((processor.id().to_string(), "processing"));
        }
        if let Some(history) = &self.play_history {
            out.push((history.id().to_string(), "plays"));
        }
        for service in &self.upkeeps {
            out.push((service.id().to_string(), "check"));
        }
        out
    }

    /// Remove the pass rows of every pass this process does not run: at start, before the loops.
    pub async fn forget_other_passes(&self, pool: &PgPool, sync: bool) -> Result<u64, sqlx::Error> {
        let mut conn = pool.acquire().await?;
        store::keep_passes(&mut conn, &self.passes(sync)).await
    }

    /// Record how one pass of an engine went. The engine is up while every pass of it is: one
    /// failing pass keeps it down whatever the others say. When the engine changes between up
    /// and down, an `engine_up` or `engine_down` event is appended in the same transaction. The
    /// state before is read in that transaction. A restart is then no change.
    pub async fn report(
        &self,
        pool: &PgPool,
        journal: &Journal,
        engine: &str,
        pass: &'static str,
        outcome: Result<PassOk, String>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = journal.begin(pool).await?;
        let now_ok = self.report_in(&mut tx, engine, pass, &outcome).await?;
        tx.commit().await?;
        observe::engine_up(engine, now_ok);
        Ok(())
    }

    /// [`EngineSet::report`] in the caller's transaction: a job writes its pass's last data, the
    /// pass row and its own end in one commit. Returns whether the engine is up after it. The
    /// caller sets the gauge (`observe::engine_up`) once it committed.
    pub async fn report_in(
        &self,
        tx: &mut JournalTx,
        engine: &str,
        pass: &'static str,
        outcome: &Result<PassOk, String>,
    ) -> Result<bool, sqlx::Error> {
        let (kind, library) = self
            .slot(engine)
            .map(|s| (s.kind.clone(), s.library.clone()))
            .unwrap_or_else(|| (engine.to_string(), None));

        let before = store::was_ok(tx.conn(), engine).await?;
        match outcome {
            Ok(ok) => {
                let latency = i32::try_from(ok.took.as_millis()).unwrap_or(i32::MAX);
                store::record_ok(
                    tx.conn(),
                    engine,
                    &kind,
                    library.as_deref(),
                    ok.version.as_deref(),
                    latency,
                    &ok.counts,
                )
                .await?;
                store::record_pass_ok(tx.conn(), engine, pass, latency).await?;
            }
            Err(error) => {
                store::record_error(tx.conn(), engine, &kind, library.as_deref(), error).await?;
                store::record_pass_error(tx.conn(), engine, pass, error).await?;
            }
        }
        let now_ok = store::was_ok(tx.conn(), engine)
            .await?
            .unwrap_or(outcome.is_ok());
        // A turn comes from this pass: up only when it succeeded, down only when it failed.
        if before != Some(now_ok) {
            let (kind_of_event, body) = match outcome {
                Ok(ok) => (
                    "engine_up",
                    json!({ "engine": engine, "pass": pass, "version": ok.version, "first_contact": before.is_none() }),
                ),
                Err(error) => (
                    "engine_down",
                    json!({ "engine": engine, "pass": pass, "error": error, "first_contact": before.is_none() }),
                ),
            };
            tx.append_one(event(
                kind_of_event,
                "engine",
                engine,
                &format!("sync:{engine}"),
                body,
            ))
            .await?;
        }
        Ok(now_ok)
    }
}

/// What a successful pass tells the state table.
#[derive(Debug, Clone)]
pub struct PassOk {
    pub took: Duration,
    pub version: Option<String>,
    /// Merged into the engine's counts, for example `{"titles": 4470}`.
    pub counts: serde_json::Value,
}

impl PassOk {
    pub fn new(took: Duration, counts: serde_json::Value) -> Self {
        PassOk {
            took,
            version: None,
            counts,
        }
    }

    /// What the pass read, counts only: `4,470 titles`, `3 in queue`.
    pub fn summary(&self) -> String {
        counts_text(&self.counts)
    }
}

/// How a pass ended, for its job: what it read, or why it failed.
pub fn pass_result(outcome: &Result<PassOk, String>) -> Result<String, String> {
    outcome.as_ref().map(PassOk::summary).map_err(Clone::clone)
}

/// Every integration's recorded state: what its passes left and, for an indexer manager, what the
/// reads of its indexers say (`feeds::manager_states`). A row of its own comes first.
pub async fn states(pool: &PgPool) -> Result<Vec<store::EngineStateRow>, sqlx::Error> {
    let mut rows = store::list(pool).await?;
    for row in super::feeds::manager_states(pool).await? {
        if !rows.iter().any(|r| r.engine == row.engine) {
            rows.push(row);
        }
    }
    Ok(rows)
}

/// Every engine in the configuration with its recorded state.
pub async fn statuses(pool: &PgPool, set: &EngineSet) -> AppResult<Vec<EngineStatus>> {
    let rows = states(pool).await?;
    Ok(set
        .slots
        .iter()
        .map(|slot| {
            let row = rows.iter().find(|r| r.engine == slot.id);
            EngineStatus {
                engine: slot.id.clone(),
                kind: slot.kind.clone(),
                library: slot.library.clone(),
                configured: slot.configured,
                ok: slot.configured && row.is_some_and(|r| r.ok),
                version: row.and_then(|r| r.version.clone()),
                last_sync_at: row.and_then(|r| r.last_sync_at),
                last_ok_at: row.and_then(|r| r.last_ok_at),
                last_error: row.and_then(|r| r.last_error.clone()),
                latency_ms: row.and_then(|r| r.latency_ms),
                latency_ms_history: row.map(|r| r.latency_history.clone()).unwrap_or_default(),
                counts: row.map(|r| r.counts.clone()).unwrap_or_else(|| json!({})),
                failures: row.map(|r| r.failures).unwrap_or(0),
            }
        })
        .collect())
}

/// What a processing integration of this type is in the pipeline, configured or not: `bridge`
/// or `worker`. `None` for a type that processes nothing.
pub fn processing_role(kind: IntegrationType) -> Option<&'static str> {
    match kind {
        IntegrationType::Bridge => Some(super::bridge::ROLE),
        IntegrationType::Tdarr => Some(super::tdarr::ROLE),
        _ => None,
    }
}

/// The owner may grant or revoke on any replica. Refresh the named permission
/// before drawing the workspace or the integration controls, including the
/// action switch, its source and the workspace's read-only indicator.
pub(crate) async fn refresh_panel_access(
    pool: &PgPool,
    config: &Config,
    access: &AccessBook,
) -> Result<(), sqlx::Error> {
    if let Some(worker) = super::access::placement(config) {
        access.refresh_actions(pool, &worker.id).await?;
    }
    for site in &config.seerr {
        access.refresh_named(pool, &site.id, "request").await?;
    }
    Ok(())
}

/// Every integration of the configuration with its health and what Singularr may do with it:
/// what the workspace record lists.
pub async fn integrations(
    pool: &PgPool,
    config: &Config,
    access: &AccessBook,
) -> AppResult<Vec<IntegrationView>> {
    refresh_panel_access(pool, config, access).await?;
    let rows = states(pool).await?;
    Ok(config
        .integrations
        .iter()
        .map(|i| integration_view(i, rows.iter().find(|r| r.engine == i.id), &access.of(&i.id)))
        .collect())
}

/// One integration's view, from its configuration, its recorded state and what Singularr may do
/// with it. Pure.
pub fn integration_view(
    i: &Integration,
    row: Option<&store::EngineStateRow>,
    access: &AccessState,
) -> IntegrationView {
    let (state, detail) = if let Some(why) = i.missing() {
        ("warn", format!("Not configured: {why}"))
    } else if !i.kind.manifest().read() {
        ("warn", "Not supported".to_string())
    } else {
        match row {
            None => ("warn", "Not contacted".to_string()),
            Some(r) if r.ok => ("ok", counts_text(&r.counts)),
            Some(r) => ("down", down_reason(r.last_error.as_deref()).to_string()),
        }
    };
    IntegrationView {
        id: i.id.clone(),
        kind: i.kind.as_str().to_string(),
        name: i.name.clone(),
        role: i.role.clone(),
        state: state.to_string(),
        version: row.and_then(|r| r.version.clone()),
        detail,
        access: access.access.as_str().to_string(),
        access_source: access.source.to_string(),
        actions: access.action_views(),
    }
}

/// Why an integration is down, in a short sentence for a line a person reads: the words of the
/// way-out error its last failed pass recorded, else `Last call failed`. The error itself names a
/// host, a status or a path: it stays on the integration's record and in the log.
pub fn down_reason(error: Option<&str>) -> &'static str {
    error
        .and_then(crate::core::outbound::short_reason)
        .unwrap_or("Last call failed")
}

/// What the last passes counted, counts only (`docs/copy.md`): `4,470 titles, 3 in queue`.
/// The numbers named are those the manifests give words for (`manifests::count_words`). The
/// passes record more (`counts` keeps every one).
fn counts_text(counts: &serde_json::Value) -> String {
    let parts: Vec<String> = super::manifests::count_words()
        .iter()
        .filter_map(|w| {
            counts
                .get(w.key)
                .and_then(serde_json::Value::as_i64)
                .map(|n| units::counted(n, w.one, w.many))
        })
        .collect();
    if parts.is_empty() {
        "Online".to_string()
    } else {
        parts.join(", ")
    }
}

/// Read one name with Singularr and with an arr's own parser (a GET to the arr).
pub async fn shadow_parse(
    set: &EngineSet,
    active: &ActivePolicy,
    req: &ShadowParseRequest,
) -> AppResult<ShadowParseResponse> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(AppError::bad_request("`name` is empty."));
    }
    if name.len() > 1000 {
        return Err(AppError::bad_request("`name` is too long."));
    }
    let arr_id = req.arr.trim();
    let Some(slot) = set.slot(arr_id).filter(|s| is_arr(&s.kind)) else {
        return Err(AppError::bad_request(format!(
            "`arr` is one of {}, not `{arr_id}`.",
            set.arr_ids().join(", ")
        )));
    };
    let engine = set
        .arr(arr_id)
        .ok_or_else(|| AppError::Upstream(format!("{} is not configured.", slot.id)))?;
    let lane = req
        .lane
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .or_else(|| first_lane_of_arr(&active.policy, arr_id));
    // The error names a host, a status or a path: it goes to the log, the answer says it short.
    let arr_parse = engine.parse(name).await.map_err(|e| {
        tracing::warn!(manager = %slot.id, error = %e, "a manager's parse could not be read");
        AppError::Upstream(format!("Could not reach {}.", slot.id))
    })?;
    let (singularr, singularr_reading) = reading_of(active, name, lane.as_deref());
    let arr_reading = ArrReading {
        quality: arr_parse.quality.clone(),
        group: arr_parse.group.clone(),
        edition: arr_parse.edition.clone(),
        custom_formats: arr_parse.custom_formats.clone(),
        score: arr_parse.score,
    };
    Ok(ShadowParseResponse {
        name: name.to_string(),
        arr: arr_id.to_string(),
        lane,
        differs: differences(&arr_reading, &singularr_reading, &singularr),
        singularr,
        singularr_reading,
        arr_parse,
        arr_reading,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::{Access, Body, Method};
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn server_credentials_are_scoped_to_the_registered_server() {
        use crate::core::outbound::{Allowlist, recorded::Recorded};
        let settings = config();
        for kind in [
            MediaServerKind::Plex,
            MediaServerKind::Jellyfin,
            MediaServerKind::Emby,
        ] {
            let base = "http://192.0.2.111:8080/media";
            let config = MediaServerConfig {
                id: "selected".into(),
                kind,
                url: Some(base.into()),
                secret: Some("fixture".into()),
                web_url: None,
            };
            let recorded = Recorded::new();
            let mut rules = Allowlist::default();
            let (root, calls) = media_server_calls(&config, base);
            rules.allow_integration("other", &root, calls).unwrap();
            let out = Outbound::with_transport(rules, recorded.clone());
            let mut libraries = Vec::new();
            let server = media_server(&config, &settings, &out, &mut libraries).unwrap();
            assert!(server.identity().await.is_err());
            assert!(recorded.calls_sent().is_empty(), "{}", server.kind());
            let missing = MediaServerConfig {
                secret: None,
                ..config
            };
            assert!(media_server(&missing, &settings, &out, &mut libraries).is_none());
        }
    }

    #[tokio::test]
    async fn history_and_indexer_credentials_stay_at_the_configured_base() {
        use crate::core::outbound::{Allowlist, recorded::Recorded};
        let history = "http://192.0.2.101:8181/history";
        let search = "http://192.0.2.102:9696/search";
        let config = Config::from(&BTreeMap::from([
            (
                "DATABASE_URL",
                "postgres://singularr:x@127.0.0.1:1/singularr",
            ),
            ("TAUTULLI_URL", history),
            ("TAUTULLI_API_KEY", "fixture"),
            ("PROWLARR_URL", search),
            ("PROWLARR_API_KEY", "fixture"),
        ]))
        .unwrap();
        for same_label in [false, true] {
            let mut allow = Allowlist::default();
            for (id, url) in [("tautulli", history), ("prowlarr", search)] {
                allow
                    .allow_integration(
                        if same_label { id } else { "other" },
                        &format!("{url}/api"),
                        Default::default(),
                    )
                    .unwrap();
            }
            let recorded = Recorded::new();
            let out = Outbound::with_transport(allow, recorded.clone());
            let engines = EngineSet::from_config(&config, &out);
            assert!(
                engines
                    .play_history
                    .as_ref()
                    .unwrap()
                    .status()
                    .await
                    .is_err()
            );
            assert!(engines.indexers[0].inventory().await.is_err());
            assert!(
                recorded.calls_sent().is_empty(),
                "A credential was sent to another registration"
            );
        }
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/history/api/v2",
            200,
            r#"{"response":{"result":"success","data":{"tautulli_version":"v3"}}}"#,
        );
        recorded.answer(Method::Get, "/search/api/v1/", 200, "[]");
        let out = Outbound::with_transport(allowlist(&config).unwrap(), recorded.clone());
        let engines = EngineSet::from_config(&config, &out);
        assert_eq!(
            engines
                .play_history
                .as_ref()
                .unwrap()
                .status()
                .await
                .unwrap()
                .version
                .as_deref(),
            Some("v3")
        );
        engines.indexers[0].inventory().await.unwrap();
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 4);
        assert!(
            sent[0]
                .url
                .starts_with(&format!("{history}/api/v2?apikey=fixture&cmd="))
        );
        for req in &sent[1..] {
            assert!(
                req.url.starts_with(&format!("{search}/api/v1/")) && !req.url.contains("fixture")
            );
            assert!(
                req.headers
                    .iter()
                    .any(|(name, value)| name.eq_ignore_ascii_case("X-Api-Key")
                        && value == "fixture")
            );
        }
    }

    fn config() -> Config {
        Config::from(&BTreeMap::from([
            (
                "DATABASE_URL",
                "postgres://singularr:x@127.0.0.1:1/singularr",
            ),
            ("RADARR_URL", "http://10.0.0.61:7979"),
            ("RADARR_API_KEY", "k1"),
            ("SONARR_URL", "http://10.0.0.61:8989"),
            ("QBIT_URL", "http://10.0.0.62:8080"),
            ("SEERR_URL", "http://10.0.0.62:5055"),
            ("SEERR_API_KEY", "k3"),
        ]))
        .unwrap()
    }

    /// A second Radarr from the instance file: two integrations of one type.
    fn two_radarrs() -> Config {
        let file = "[[integration]]\nid = \"radarr-4k\"\ntype = \"radarr\"\nurl = \"http://10.0.0.61:7878\"\n";
        let env = BTreeMap::from([
            (
                "DATABASE_URL",
                "postgres://singularr:x@127.0.0.1:1/singularr",
            ),
            ("RADARR_URL", "http://10.0.0.61:7979"),
            ("RADARR_API_KEY", "k1"),
            ("RADARR_4K_API_KEY", "k2"),
        ]);
        Config::with_instance(&env, Some(("/x/instance.toml", file))).unwrap()
    }

    #[test]
    fn only_an_individual_request_grant_permits_a_mapped_seerr_movie() {
        let allow = allowlist(&config()).unwrap();
        let url = format!("{}/api/v1/request", config().seerr[0].url);
        let body = crate::core::outbound::Body::Json(
            serde_json::json!({"mediaId":42,"mediaType":"movie","userId":11,"is4k":false})
                .to_string(),
        );
        let switch = allow.switch("seerr").unwrap();
        assert!(allow.check_call(Method::Post, &url, &body).is_err());
        switch.set(crate::core::outbound::Access::Act);
        assert!(allow.check_call(Method::Post, &url, &body).is_err());
        switch.set_actions(["request"]);
        assert!(allow.check_call(Method::Post, &url, &body).is_ok());

        // Asking for a title does not allow changing who may ask, nor the other way round.
        let rights = format!(
            "{}/api/v1/user/11/settings/permissions",
            config().seerr[0].url
        );
        let fewer =
            crate::core::outbound::Body::Json(serde_json::json!({"permissions":0}).to_string());
        assert!(allow.check_call(Method::Post, &rights, &fewer).is_err());
        switch.set_actions(["pause-requests"]);
        assert!(allow.check_call(Method::Post, &rights, &fewer).is_ok());
        assert!(allow.check_call(Method::Post, &url, &body).is_err());
    }

    #[test]
    fn a_seerr_integration_requires_a_key_and_starts_read_only() {
        let allow = allowlist(&config()).unwrap();
        let rule = allow
            .hosts()
            .find(|(h, _)| h.as_str() == "http://10.0.0.62:5055")
            .map(|(_, r)| r.clone())
            .expect("the Seerr integration is listed");
        assert!(rule.read_only && rule.reads.is_empty());
        // A request in two shapes, and turning asking off: each its own permission.
        assert_eq!(rule.acts.len(), 4);
        assert!(
            rule.acts
                .iter()
                .all(|call| ["request", "pause-requests"].contains(&call.action))
        );
        assert!(!rule.access.allows("request") && !rule.access.allows("pause-requests"));
        assert_eq!(rule.label, "seerr");
        for method in [Method::Post, Method::Put, Method::Delete] {
            assert!(
                allow
                    .check(method, "http://10.0.0.62:5055/api/v1/request/1/approve")
                    .is_err()
            );
        }
        let out = Outbound::new(allow, Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config(), &out);
        assert_eq!(set.request_sites.len(), 1);
        assert!(set.request_site(seerr::SITE).is_some());
        let slot = set.slot("seerr").unwrap();
        assert_eq!(
            (slot.kind.as_str(), slot.library.as_deref(), slot.configured),
            ("seerr", None, true)
        );
        assert!(
            !set.arr_ids().iter().any(|id| id.ends_with("seerr")),
            "a Seerr integration is not an arr"
        );
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("SEERR_URL", "http://10.0.0.62:5055"),
        ]);
        let without_key = Config::from(&e).unwrap();
        assert!(
            !allowlist(&without_key)
                .unwrap()
                .hosts()
                .any(|(h, _)| h.as_str() == "http://10.0.0.62:5055"),
            "a Seerr integration without a key is not listed"
        );
    }

    #[test]
    fn the_allowlist_holds_the_configured_engines_read_only() {
        let allow = allowlist(&two_radarrs()).unwrap();
        let hosts: Vec<&String> = allow.hosts().map(|(h, _)| h).collect();
        assert!(hosts.iter().any(|h| h.as_str() == "http://10.0.0.61:7979"));
        assert!(hosts.iter().any(|h| h.as_str() == "http://10.0.0.61:7878"));
        let allow = allowlist(&config()).unwrap();
        let hosts: Vec<&String> = allow.hosts().map(|(h, _)| h).collect();
        assert!(hosts.iter().any(|h| h.as_str() == "http://10.0.0.62:8080"));
        assert!(
            !hosts.iter().any(|h| h.as_str() == "http://10.0.0.61:8989"),
            "an engine without a key is not listed"
        );
        assert!(
            allow.hosts().all(|(_, rule)| rule.read_only),
            "no integration is a free host"
        );
        for (origin, rule) in allow.hosts() {
            // Check the complete list of actions for each integration.
            // A movie's record takes the declared change alone; its bulk editor none.
            if rule.label.starts_with("radarr") {
                assert_eq!(
                    rule.acts
                        .iter()
                        .map(|c| (c.method, c.path.as_str()))
                        .collect::<Vec<_>>(),
                    vec![
                        (Method::Post, "/api/v3/release"),
                        (Method::Post, "/api/v3/command"),
                        (Method::Post, "/api/v3/command"),
                        (Method::Post, "/api/v3/command"),
                        (Method::Post, "/api/v3/command"), // title-scoped rescan after placement
                        (Method::Put, "/api/v3/indexer/bulk"), // its own searching, off and on
                        (Method::Delete, "/api/v3/queue/{id}"),
                        (Method::Post, "/api/v3/rootfolder"),
                        (Method::Put, "/api/v3/movie/{id}"),
                        (Method::Delete, "/api/v3/moviefile/{id}"),
                        (Method::Post, "/api/v3/history/failed/{id}"),
                    ],
                    "{origin}"
                );
                assert!(rule.never.iter().any(|p| p == "/api/v3/movie/editor"));
                assert!(rule.never.iter().any(|p| p == "/api/v3/moviefile/bulk"));
                assert!(!rule.access.allows("manage-folders"));
                assert!(!rule.access.allows("delete-file"));
                assert!(!rule.access.allows("mark-failed"));
                assert!(!rule.access.allows("pause-search"));
                assert_eq!(rule.access.get(), Access::Read, "{origin}");
            } else if rule.label == "qbittorrent" {
                // qBittorrent adds a release, deletes its grab's mark and removes a download,
                // read-only until the owner allows each.
                assert_eq!(
                    rule.acts
                        .iter()
                        .map(|c| (c.action, c.method, c.path.as_str()))
                        .collect::<Vec<_>>(),
                    vec![
                        // The release's file, and a magnet link as it is.
                        ("grab", Method::Post, "/api/v2/torrents/add"),
                        ("grab", Method::Post, "/api/v2/torrents/add"),
                        ("grab", Method::Post, "/api/v2/torrents/deleteTags"),
                        ("remove-download", Method::Post, "/api/v2/torrents/delete")
                    ],
                    "{origin}"
                );
                assert_eq!(rule.access.get(), Access::Read, "{origin}");
            } else if rule.label == "seerr" {
                assert_eq!(
                    rule.acts
                        .iter()
                        .map(|c| (c.action, c.method, c.path.as_str()))
                        .collect::<Vec<_>>(),
                    vec![
                        ("request", Method::Post, "/api/v1/request"),
                        ("request", Method::Post, "/api/v1/request"),
                        // Who may ask: a person's rights, and those of new accounts.
                        (
                            "pause-requests",
                            Method::Post,
                            "/api/v1/user/{id}/settings/permissions"
                        ),
                        ("pause-requests", Method::Post, "/api/v1/settings/main"),
                    ],
                    "{origin}"
                );
                assert_eq!(rule.access.get(), Access::Read, "{origin}");
                assert!(!rule.access.allows("request"));
                assert!(!rule.access.allows("pause-requests"));
            } else {
                assert!(rule.acts.is_empty(), "{origin} must take no act");
            }
            // Keep each internal download limited to its own paths.
            if rule.label == geoip::LABEL {
                assert_eq!(rule.gets.len(), 1, "{origin}");
            } else if rule.label == "qbittorrent" {
                assert_eq!(rule.gets.len(), 5, "{origin}");
            } else if rule.label == "singularr:tmdb-images" {
                assert_eq!(origin, "https://image.tmdb.org:443");
                let paths: Vec<_> = rule.gets.iter().map(|get| get.path.as_str()).collect();
                assert_eq!(paths, ["/t/p/w500/{any}", "/t/p/w1280/{any}"]);
            } else if rule.label == guides::LABEL || rule.label == singularr_sdk::title_lists::LABEL
            {
                assert!(!rule.gets.is_empty() && rule.reads.is_empty(), "{origin}");
            } else {
                assert!(rule.gets.is_empty(), "{origin}");
            }
            if rule.label != "qbittorrent" && rule.label != "tvdb" {
                assert!(
                    rule.reads.is_empty(),
                    "{origin} must take no POST that reads"
                );
            }
        }
        for size in ["w500", "w1280"] {
            let path = format!("https://image.tmdb.org/t/p/{size}/pier.jpg");
            assert_eq!(
                allow.check(Method::Get, &path).unwrap().1.label,
                "singularr:tmdb-images"
            );
            assert!(
                allow
                    .check(Method::Get, &format!("{path}?key=extra"))
                    .is_err()
            );
            for method in [Method::Post, Method::Put, Method::Delete] {
                assert!(allow.check(method, &path).is_err());
            }
        }
        assert!(
            allow
                .check(Method::Get, "https://image.tmdb.org/t/p/original/pier.jpg")
                .is_err()
        );
        // The guarantee, end to end on the real list: under read access no write reaches a
        // manager, and the download client takes none at all.
        for method in [Method::Post, Method::Put, Method::Delete] {
            for url in [
                "http://10.0.0.61:7979/api/v3/movie/1",
                "http://10.0.0.61:7979/api/v3/command",
                "http://10.0.0.61:7979/api/v3/release",
                "http://10.0.0.61:7979/api/v3/queue/7",
            ] {
                assert!(
                    allow.check(method, url).is_err(),
                    "{} {url}",
                    method.as_str()
                );
            }
            assert!(
                allow
                    .check(method, "http://10.0.0.62:8080/api/v2/torrents/delete")
                    .is_err()
            );
        }
    }

    /// A title's own record is read when its monitoring moves here. Nothing changes it: no write
    /// to a series is declared, and one to a movie waits for the owner's word.
    #[test]
    fn a_managers_single_title_is_read_and_never_written_under_read_access() {
        let env = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("RADARR_URL", "http://10.0.0.61:7979"),
            ("RADARR_API_KEY", "k1"),
            ("SONARR_URL", "http://10.0.0.61:8989"),
            ("SONARR_API_KEY", "k2"),
        ]);
        let allow = allowlist(&Config::from(&env).unwrap()).unwrap();
        for title in [
            "http://10.0.0.61:7979/api/v3/movie/1",
            "http://10.0.0.61:8989/api/v3/series/1",
        ] {
            assert!(allow.check(Method::Get, title).is_ok(), "{title}");
            for method in [Method::Post, Method::Put, Method::Delete] {
                assert!(allow.check(method, title).is_err(), "{title}");
            }
        }
        for barred in [
            "http://10.0.0.61:8989/api/v3/series/editor",
            "http://10.0.0.61:8989/api/v3/episodefile/1",
        ] {
            for method in [Method::Get, Method::Post, Method::Put, Method::Delete] {
                assert!(allow.check(method, barred).is_err(), "{barred}");
            }
        }
    }

    #[test]
    fn the_location_download_is_listed_unless_a_file_or_the_environment_says_otherwise() {
        let listed = |extra: &[(&'static str, &'static str)]| {
            let mut e = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
            e.extend(extra.iter().copied());
            allowlist(&Config::from(&e).unwrap())
                .unwrap()
                .hosts()
                .any(|(h, r)| h.contains("download.db-ip.com") && r.label == geoip::LABEL)
        };
        // Listed by default: the download is on until the owner turns it off, in Settings
        // without a restart.
        assert!(listed(&[]));
        assert!(listed(&[("SINGULARR_GEOIP_DOWNLOAD", "on")]));
        assert!(!listed(&[("SINGULARR_GEOIP_DOWNLOAD", "off")]));
        assert!(!listed(&[("SINGULARR_GEOIP_PATH", "/geo/city.mmdb")]));
    }

    /// The guide catalog's calls on the real list: the branch's commit and a commit's listing
    /// on GitHub's API, files by a commit's id. Nothing else passes, a file by a branch's name
    /// least of all.
    #[test]
    fn the_guide_catalog_is_asked_for_a_commit_and_its_files_alone() {
        let listed = |extra: &[(&'static str, &'static str)]| {
            let mut e = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
            e.extend(extra.iter().copied());
            allowlist(&Config::from(&e).unwrap()).unwrap()
        };
        const COMMIT: &str = "7316a2b6b9b81dd228512cfcd2a4de8698c7250a";
        let allow = listed(&[]);
        let api = "https://api.github.com/repos/TRaSH-Guides/Guides";
        let raw = "https://raw.githubusercontent.com/TRaSH-Guides/Guides";
        for passes in [
            format!("{api}/commits/master"),
            format!("{api}/git/trees/{COMMIT}?recursive=1"),
            format!("{raw}/{COMMIT}/metadata.json"),
            format!("{raw}/{COMMIT}/LICENSE"),
            format!("{raw}/{COMMIT}/docs/json/radarr/conflicts.json"),
            format!("{raw}/{COMMIT}/docs/json/sonarr/cf/amzn.json"),
            format!("{raw}/{COMMIT}/includes/cf-descriptions/amzn.md"),
        ] {
            assert!(allow.check(Method::Get, &passes).is_ok(), "{passes}");
            for method in [Method::Post, Method::Put, Method::Delete] {
                assert!(allow.check(method, &passes).is_err(), "{passes}");
            }
        }
        for refused in [
            // A file by a branch's name, a tag or a short id.
            format!("{raw}/master/metadata.json"),
            format!("{raw}/master/docs/json/radarr/cf/amzn.json"),
            format!("{raw}/refs/heads/master/metadata.json"),
            format!("{raw}/7316a2b/metadata.json"),
            // A path outside the declared ones.
            format!("{raw}/{COMMIT}/README.md"),
            format!("{raw}/{COMMIT}/docs/json/radarr/cf/deeper/amzn.json"),
            format!("{raw}/{COMMIT}/docs/Radarr/index.md"),
            format!("{raw}/{COMMIT}/includes/cf/amzn.md"),
            // Another branch, another question, another repository.
            format!("{api}/commits/main"),
            format!("{api}/git/trees/{COMMIT}"),
            format!("{api}/git/trees/{COMMIT}?recursive=1&page=2"),
            format!("{api}/git/trees/master?recursive=1"),
            format!("{api}/git/blobs/{COMMIT}"),
            format!("{api}/contents/metadata.json"),
            "https://api.github.com/repos/TRaSH-Guides/Other/commits/master".to_string(),
            "https://api.github.com/user".to_string(),
            format!("https://raw.githubusercontent.com/someone/else/{COMMIT}/metadata.json"),
            "https://github.com/TRaSH-Guides/Guides".to_string(),
        ] {
            assert!(allow.check(Method::Get, &refused).is_err(), "{refused}");
        }
        // The two hosts are called by the catalog's own profile.
        let profile = allow.profile_of(guides::LABEL);
        assert_eq!(
            (
                profile.max_body,
                profile.in_flight,
                profile.rate.map(|r| r.calls)
            ),
            (8 << 20, 4, Some(10))
        );
        // A fork: its repository and its branch are the ones listed.
        let fork = listed(&[
            ("SINGULARR_GUIDES_REPOSITORY", "someone/fork"),
            ("SINGULARR_GUIDES_BRANCH", "next"),
        ]);
        assert!(
            fork.check(
                Method::Get,
                "https://api.github.com/repos/someone/fork/commits/next"
            )
            .is_ok()
        );
        assert!(
            fork.check(Method::Get, &format!("{api}/commits/master"))
                .is_err()
        );
        // Neither host is listed when the environment turns the download off, or names a
        // folder, or names a repository no address can be built from.
        for off in [
            [("SINGULARR_GUIDES_DOWNLOAD", "off")],
            [("SINGULARR_GUIDES_PATH", "/guides")],
            [("SINGULARR_GUIDES_REPOSITORY", "not a repository")],
        ] {
            let allow = listed(&off);
            assert!(
                !allow
                    .hosts()
                    .any(|(h, r)| h.contains("github") || r.label == guides::LABEL),
                "{off:?}"
            );
            assert!(
                allow
                    .check(Method::Get, &format!("{api}/commits/master"))
                    .is_err()
            );
        }
    }

    #[test]
    fn an_integration_says_why_it_is_not_ok() {
        let config = config();
        let view = |id: &str, row: Option<&store::EngineStateRow>| {
            integration_view(
                config.integration(id).unwrap(),
                row,
                &AccessState::read_only(),
            )
        };
        let sonarr = view("sonarr", None);
        assert_eq!(
            (
                sonarr.kind.as_str(),
                sonarr.state.as_str(),
                sonarr.role.as_str()
            ),
            ("sonarr", "warn", "shows")
        );
        assert!(sonarr.detail.contains("SONARR_API_KEY"));
        assert_eq!(view("radarr", None).detail, "Not contacted");
        const DOWN: &str = "10.0.0.61:7878 did not answer: connection refused or unreachable";
        let row = |ok: bool| store::EngineStateRow {
            engine: "radarr".to_string(),
            kind: "radarr".to_string(),
            library_id: Some("radarr".to_string()),
            ok,
            version: Some("6.0.4".to_string()),
            last_sync_at: None,
            last_ok_at: None,
            last_error: (!ok).then(|| DOWN.to_string()),
            latency_ms: None,
            latency_history: vec![],
            counts: serde_json::json!({ "titles": 4470 }),
            failures: 0,
        };
        let up = view("radarr", Some(&row(true)));
        assert_eq!(
            (up.state.as_str(), up.version.as_deref(), up.detail.as_str()),
            ("ok", Some("6.0.4"), "4,470 titles")
        );
        // Down: why in short. The error names a host: it stays on the record.
        let down = view("radarr", Some(&row(false)));
        assert_eq!(
            (down.state.as_str(), down.detail.as_str()),
            ("down", "No connection")
        );
        assert_eq!(
            down_reason(Some("10.0.0.61:7878 answered 401 for /api/v3/movie")),
            "Unauthorized"
        );
        assert_eq!(down_reason(Some("connection refused")), "Last call failed");
        // An indexer manager, by the reads of its indexers (`feeds::manager_states`).
        let read = |lately: i64| store::EngineStateRow {
            kind: "indexers".to_string(),
            library_id: None,
            ok: lately > 0,
            counts: serde_json::json!({ "indexersRead": lately }),
            last_error: (lately == 0).then(|| "no indexer was read through it lately".to_string()),
            ..row(true)
        };
        let manager = |lately| {
            let v = view("radarr", Some(&read(lately)));
            (v.state, v.detail)
        };
        assert_eq!(
            manager(9),
            ("ok".to_string(), "9 indexers read".to_string())
        );
        assert_eq!(manager(1), ("ok".to_string(), "1 indexer read".to_string()));
        assert_eq!(manager(0).0, "down");
        assert_eq!(down_reason(None), "Last call failed");
        let json = serde_json::to_value(&up).unwrap();
        assert_eq!(json["type"], "radarr");
        let mut keys: Vec<&String> = json.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "access",
                "accessSource",
                "actions",
                "detail",
                "id",
                "name",
                "role",
                "state",
                "type",
                "version"
            ]
        );
        // A manager has no action: it is read, by default.
        assert_eq!(
            (&json["access"], &json["accessSource"], &json["actions"]),
            (
                &serde_json::json!("read"),
                &serde_json::json!("default"),
                &serde_json::json!([])
            )
        );
    }

    #[test]
    fn a_line_is_counts_only_and_a_count_of_one_names_one_thing() {
        let text = |counts: serde_json::Value| counts_text(&counts);
        assert_eq!(
            text(serde_json::json!({"nodes": 1, "workers_busy": 0})),
            "1 node, 0 busy"
        );
        assert_eq!(
            text(serde_json::json!({"nodes": 2, "workers_busy": 1})),
            "2 nodes, 1 busy"
        );
        assert_eq!(
            text(serde_json::json!({"runs": 1, "runs_open": 1})),
            "1 run, 1 open"
        );
        assert_eq!(
            text(serde_json::json!({"runs": 1017, "runs_open": 2})),
            "1,017 runs, 2 open"
        );
        // In the line's order, whatever the order of the keys; counts it does not name stay
        // out of it.
        assert_eq!(
            text(serde_json::json!({"queue": 3, "titles": 4470, "titles_matched": 1})),
            "4,470 titles, 3 in queue"
        );
        // Only numbers are counts.
        assert_eq!(
            text(serde_json::json!({"name": "Home", "plex_pass": true, "pending_on_site": 1})),
            "1 pending"
        );
        assert_eq!(text(serde_json::json!({})), "Online");
    }

    #[test]
    fn the_plex_server_is_an_engine_read_with_get_alone() {
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("PLEX_URL", "http://10.0.0.30:32400/"),
            ("PLEX_TOKEN", "plex-token"),
        ]);
        let config = Config::from(&e).unwrap();
        let allow = allowlist(&config).unwrap();
        let rule = allow
            .hosts()
            .find(|(h, _)| h.as_str() == "http://10.0.0.30:32400")
            .map(|(_, r)| r.clone())
            .expect("the Plex server is listed");
        assert!(rule.read_only && rule.reads.is_empty());
        // Its one act, the scan of a library folder or of the whole section, passes only while
        // its access is `act`.
        assert_eq!(
            rule.acts
                .iter()
                .map(|a| (a.action, a.path.as_str()))
                .collect::<Vec<_>>(),
            [
                (plex::SCAN, "/library/sections/{id}/refresh"),
                (plex::SCAN, "/library/sections/{id}/refresh")
            ]
        );
        // Plex starts work on some GETs: the adapter's own paths are the GETs it is sent.
        assert_eq!(rule.gets.len(), plex::calls().gets.len());
        assert!(
            allow
                .check(Method::Get, "http://10.0.0.30:32400/library/sections")
                .is_ok()
        );
        assert!(
            allow
                .check(
                    Method::Get,
                    "http://10.0.0.30:32400/library/sections/1/refresh"
                )
                .is_err()
        );
        let out = Outbound::new(allow, Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        assert!(set.media_server().is_some());
        assert_eq!(set.slot("plex").unwrap().kind, "plex");
        assert_eq!(set.plex_server().map(|s| s.id()), Some("plex"));
        assert!(!config.to_string().contains("plex-token"));
        // Without a token it is listed and not asked.
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("PLEX_URL", "http://10.0.0.30:32400"),
        ]);
        let config = Config::from(&e).unwrap();
        let out = Outbound::new(allowlist(&config).unwrap(), Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        assert!(set.media_server().is_none() && !set.slot("plex").unwrap().configured);
    }

    #[test]
    fn jellyfin_and_emby_are_media_servers_read_with_their_declared_gets() {
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("PLEX_URL", "http://10.0.0.30:32400"),
            ("PLEX_TOKEN", "plex-token"),
            ("JELLYFIN_URL", "http://10.0.0.31:8096/"),
            ("JELLYFIN_API_KEY", "jellyfin-key"),
            ("EMBY_URL", "http://10.0.0.32:8096"),
            ("EMBY_API_KEY", "emby-key"),
            ("EMBY_ACCESS", "act"),
        ]);
        let config = Config::from(&e).unwrap();
        let allow = allowlist(&config).unwrap();
        // Each is listed at its API's root: Emby's is under /emby.
        for (address, label, root) in [
            ("http://10.0.0.31:8096", "jellyfin", ""),
            ("http://10.0.0.32:8096/emby", "emby", "/emby"),
        ] {
            let rule = allow
                .hosts()
                .find(|(h, _)| h.as_str() == address)
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| panic!("{label} is listed"));
            assert!(rule.read_only && rule.reads.is_empty());
            assert_eq!((rule.label.as_str(), rule.gets.len()), (label, 6));
            // Its one act names folders of a library that changed, or asks for every library.
            assert_eq!(
                rule.acts
                    .iter()
                    .map(|a| (a.action, a.path.clone()))
                    .collect::<Vec<_>>(),
                [
                    (plex::SCAN, format!("{root}/Library/Media/Updated")),
                    (plex::SCAN, format!("{root}/Library/Refresh"))
                ]
            );
        }
        // Emby's API is under /emby; a GET that would start a stream is refused on both.
        assert!(
            allow
                .check(Method::Get, "http://10.0.0.32:8096/emby/Sessions")
                .is_ok()
        );
        assert!(
            allow
                .check(Method::Get, "http://10.0.0.32:8096/Sessions")
                .is_err()
        );
        assert!(
            allow
                .check(Method::Get, "http://10.0.0.31:8096/Library/VirtualFolders")
                .is_ok()
        );
        for url in [
            "http://10.0.0.31:8096/Videos/abc/stream",
            "http://10.0.0.32:8096/emby/Videos/abc/stream",
        ] {
            assert!(allow.check(Method::Get, url).is_err(), "{url}");
        }
        let out = Outbound::new(allow, Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        let servers: Vec<(&str, &str)> = set
            .media_servers
            .iter()
            .map(|s| (s.id(), s.kind()))
            .collect();
        assert_eq!(
            servers,
            vec![("plex", "plex"), ("jellyfin", "jellyfin"), ("emby", "emby")]
        );
        assert_eq!(set.media_server().map(|s| s.id()), Some("plex"));
        assert_eq!(set.media_server_of("emby").map(|s| s.kind()), Some("emby"));
        assert_eq!(set.slot("jellyfin").unwrap().kind, "jellyfin");
        // Each is a library's server too. `act` gives Emby its one act; Jellyfin stays read-only.
        assert_eq!(
            set.library_servers
                .iter()
                .map(|s| (s.id(), s.names_editions()))
                .collect::<Vec<_>>(),
            [("plex", true), ("jellyfin", false), ("emby", false)]
        );
        assert!(set.library_server("sonarr").is_none());
        assert!(set.access.allows("emby", plex::SCAN));
        assert!(!set.access.allows("jellyfin", plex::SCAN));
        let view = integration_view(
            config.integration("jellyfin").unwrap(),
            None,
            &set.access.of("jellyfin"),
        );
        assert_eq!(
            (
                view.state.as_str(),
                view.role.as_str(),
                view.detail.as_str()
            ),
            ("warn", "media server", "Not contacted")
        );
        let text = config.to_string();
        assert!(!text.contains("jellyfin-key") && !text.contains("emby-key"));
    }

    #[test]
    fn processing_services_are_engines_with_the_calls_their_adapters_declare() {
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("TDARR_URL", "http://10.0.0.60:8265"),
            ("BRIDGE_URL", "http://10.0.0.60:8787/"),
            ("PROWLARR_URL", "http://10.0.0.62:9696"),
            ("PROWLARR_API_KEY", "k9"),
        ]);
        let config = Config::from(&e).unwrap();
        let allow = allowlist(&config).unwrap();
        for (origin, label) in [
            ("http://10.0.0.60:8265", "tdarr"),
            ("http://10.0.0.60:8787", "bridge"),
        ] {
            let rule = allow
                .hosts()
                .find(|(h, _)| h.as_str() == origin)
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| panic!("{label} is listed"));
            assert!(rule.read_only);
            assert_eq!(rule.label, label);
            // Its access is `read` until the owner or the configuration says otherwise.
            assert_eq!(rule.access.get(), Access::Read);
            for method in [Method::Post, Method::Put, Method::Delete] {
                for path in ["/api/v2/cruddb", "/stage", "/strip-subs"] {
                    assert!(
                        allow.check(method, &format!("{origin}{path}")).is_err(),
                        "{label} takes no {} {path} while it is read",
                        method.as_str()
                    );
                }
            }
        }
        // The worker has the reads it takes with POST, each with the body that makes it one:
        // its record store in a reading mode, its tables, its reports, its history and its
        // server's resources.
        let worker = allow
            .hosts()
            .find(|(_, r)| r.label == "tdarr")
            .map(|(_, r)| r.clone())
            .unwrap();
        // Its acts, each with the body that makes it that act, and the paths it never takes.
        assert_eq!(
            worker
                .acts
                .iter()
                .map(|c| (c.method, c.path.as_str(), c.body.is_some()))
                .collect::<Vec<_>>(),
            vec![
                (Method::Post, "/api/v2/alter-worker-limit", true),
                (Method::Post, "/api/v2/update-node", true),
                (Method::Post, "/api/v2/cancel-worker-item", true),
                (Method::Post, "/api/v2/bulk-update-files", true),
                (Method::Post, "/api/v2/scan-files", true),
                (Method::Post, "/api/v2/toggle-folder-watch", true),
                (Method::Post, "/api/v2/cruddb", true),
                // The processing controller's: its flows and libraries written and removed, a
                // run's file handed to a library, a file's record removed. The nodes copy the
                // plugins before a flow of the step runner's is written.
                (Method::Post, "/api/v2/cruddb", true),
                (Method::Post, "/api/v2/sync-plugins", true),
                (Method::Post, "/api/v2/cruddb", true),
                (Method::Post, "/api/v2/cruddb", true),
                (Method::Post, "/api/v2/cruddb", true),
                (Method::Post, "/api/v2/scan-files", true),
                (Method::Post, "/api/v2/cruddb", true),
            ]
        );
        assert_eq!(
            worker.never,
            [
                "/api/v2/restart-ui",
                "/api/v2/stop-dedupe",
                "/api/v2/admin/"
            ]
        );
        assert_eq!(
            worker
                .reads
                .iter()
                .map(|c| (c.method, c.path.as_str(), c.body.is_some()))
                .collect::<Vec<_>>(),
            vec![
                (Method::Post, "/api/v2/cruddb", true),
                (Method::Post, "/api/v2/client/status-tables", true),
                (Method::Post, "/api/v2/list-footprintId-reports", true),
                (Method::Post, "/api/v2/read-job-file", true),
                (Method::Post, "/api/v2/search-flow-plugins", true),
                (Method::Post, "/api/v2/search-flow-plugins", true),
                (Method::Post, "/api/v2/stats/get-space-saved", true),
                (Method::Post, "/api/v2/stats/get-worker-verdict-hist", true),
                (Method::Post, "/api/v2/get-res-stats", true),
            ]
        );
        let reading =
            Body::Json(r#"{"data": {"collection": "FlowsJSONDB", "mode": "getAll"}}"#.into());
        let writing =
            Body::Json(r#"{"data": {"collection": "FlowsJSONDB", "mode": "removeAll"}}"#.into());
        let records = "http://10.0.0.60:8265/api/v2/cruddb";
        assert!(allow.check_call(Method::Post, records, &reading).is_ok());
        assert!(allow.check_call(Method::Post, records, &writing).is_err());
        let catalog = "http://10.0.0.60:8265/api/v2/search-flow-plugins";
        for (repo, plugin, expected) in [
            ("Community", "inputFile", true),
            ("Community", "runHealthCheck", true),
            ("Community", "ffmpegCommandSetVideoEncoder", true),
            ("Community", "moveToOriginalDirectory", true),
            ("Community", "replaceOriginalFile", false),
            ("Local", "runHealthCheck", false),
            ("Local", "singularrStep", true),
            ("Community", "singularrStep", false),
            ("Community", "runCli", false),
        ] {
            let body = Body::Json(
                serde_json::json!({"data":{"pluginType":repo,"string":plugin}}).to_string(),
            );
            assert_eq!(
                allow.check_call(Method::Post, catalog, &body).is_ok(),
                expected
            );
        }
        // The bridge has one act and no read beyond GET.
        let bridge = allow
            .hosts()
            .find(|(_, r)| r.label == "bridge")
            .map(|(_, r)| r.clone())
            .unwrap();
        assert!(bridge.reads.is_empty());
        assert_eq!(
            bridge
                .acts
                .iter()
                .map(|c| (c.method, c.path.as_str()))
                .collect::<Vec<_>>(),
            vec![(Method::Post, "/stage")]
        );
        for path in [
            "/api/v1/indexer",
            "/api/v1/appprofile",
            "/api/v1/indexerstatus",
        ] {
            assert!(
                allow
                    .check_call(
                        Method::Get,
                        &format!("http://10.0.0.62:9696{path}"),
                        &Body::None
                    )
                    .is_ok()
            );
        }
        assert!(
            allow
                .check_call(
                    Method::Post,
                    "http://10.0.0.62:9696/api/v1/indexer",
                    &Body::None
                )
                .is_err()
        );
        let out = Outbound::new(allow, Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        let ids: Vec<&str> = set.processors.iter().map(|p| p.id()).collect();
        assert_eq!(ids, vec!["tdarr", "bridge"]);
        assert_eq!(
            (
                set.processor("bridge").unwrap().kind(),
                set.processor("bridge").unwrap().role(),
                set.processor("tdarr").unwrap().role()
            ),
            ("bridge", "bridge", "worker")
        );
        let slot = set.slot("bridge").unwrap();
        assert_eq!(
            (slot.kind.as_str(), slot.library.as_deref(), slot.configured),
            ("bridge", None, true)
        );
        assert!(
            !set.arr_ids()
                .iter()
                .any(|id| id == "bridge" || id == "tdarr")
        );
        // Both are read, so they report health like every other integration.
        let view = integration_view(
            config.integration("bridge").unwrap(),
            None,
            &set.access.of("bridge"),
        );
        assert_eq!(
            (
                view.state.as_str(),
                view.detail.as_str(),
                view.role.as_str()
            ),
            ("warn", "Not contacted", "processing")
        );
        // The bridge and the worker can be acted on, and are read until that is allowed.
        assert_eq!(
            (view.access.as_str(), view.access_source.as_str()),
            ("read", "default")
        );
        assert_eq!(
            serde_json::to_value(&view.actions).unwrap(),
            serde_json::json!([{"id": "send", "label": "Send a file to a flow", "access": "read"}])
        );
        assert!(set.access.of("bridge").editable() && set.access.of("tdarr").editable());
        assert_eq!(
            set.access.of("tdarr").access,
            crate::core::outbound::Access::Read
        );
        assert!(set.access.acting().is_empty());
        let indexer = integration_view(
            config.integration("prowlarr").unwrap(),
            None,
            &set.access.of("prowlarr"),
        );
        assert_eq!(indexer.detail, "Not contacted");
        // Listed without an address: a slot, and nothing to ask.
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("TDARR_API_KEY", "k"),
        ]);
        let config = Config::from(&e).unwrap();
        let out = Outbound::new(allowlist(&config).unwrap(), Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        assert!(set.processors.is_empty() && !set.slot("tdarr").unwrap().configured);

        // The environment allows acting on the bridge and on the worker: each rule lets its own
        // acts through, in their forms, and nothing else.
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("TDARR_URL", "http://10.0.0.60:8265"),
            ("BRIDGE_URL", "http://10.0.0.60:8787/"),
            ("BRIDGE_ACCESS", "act"),
            ("TDARR_ACCESS", "act"),
        ]);
        let config = Config::from(&e).unwrap();
        let out = Outbound::new(allowlist(&config).unwrap(), Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        assert_eq!(
            set.access.acting(),
            vec![
                ("tdarr".to_string(), "Tdarr".to_string()),
                ("bridge".to_string(), "Bridge".to_string())
            ]
        );
        let allow = out.allowlist();
        assert!(
            allow
                .check(Method::Post, "http://10.0.0.60:8787/stage")
                .is_ok()
        );
        for (method, url) in [
            (Method::Post, "http://10.0.0.60:8787/strip-subs"),
            (Method::Delete, "http://10.0.0.60:8787/stage"),
            (Method::Post, "http://10.0.0.60:8265/stage"),
            (Method::Post, "http://10.0.0.60:8265/api/v2/cruddb"),
        ] {
            assert!(
                allow.check(method, url).is_err(),
                "{} {url}",
                method.as_str()
            );
        }
        let view = integration_view(
            config.integration("bridge").unwrap(),
            None,
            &set.access.of("bridge"),
        );
        assert_eq!(
            (view.access.as_str(), view.access_source.as_str()),
            ("act", "environment")
        );
        let worker = set.access.of("tdarr");
        assert_eq!((worker.access, worker.source), (Access::Act, "environment"));
        // The worker's act passes in its one form; the same path in another form does not.
        let pause = |body: &str| {
            allow.check_call(
                Method::Post,
                "http://10.0.0.60:8265/api/v2/update-node",
                &Body::Json(body.to_string()),
            )
        };
        assert!(pause(r#"{"data": {"nodeID": "n", "nodeUpdates": {"nodePaused": true}}}"#).is_ok());
        assert!(pause(r#"{"data": {"nodeID": "n", "nodeUpdates": {"nodeName": "x"}}}"#).is_err());
    }

    #[test]
    fn engines_come_from_the_configuration() {
        let config = config();
        let out = Outbound::new(allowlist(&config).unwrap(), Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        assert_eq!(set.arrs.len(), 1);
        assert!(set.arr("radarr").is_some() && set.arr("sonarr").is_none());
        assert_eq!(set.download_clients.len(), 1);
        assert!(set.download_client("qbittorrent").is_some());
        assert_eq!(set.arr_ids(), vec!["radarr", "sonarr"]);
        assert!(!set.slot("sonarr").unwrap().configured);
        assert_eq!(set.arr("radarr").unwrap().engine().library, "radarr");
        // Two Radarr integrations are two engines with a library each, no second code path.
        let config = two_radarrs();
        let out = Outbound::new(allowlist(&config).unwrap(), Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        assert_eq!(set.arr_ids(), vec!["radarr-4k", "radarr"]);
        assert_eq!(set.arr("radarr-4k").unwrap().engine().library, "radarr-4k");
        assert!(set.download_clients.is_empty() && set.slot("qbittorrent").is_none());
    }

    /// Every download client is an engine of its own: a torrent client and a usenet client side
    /// by side, each listed with the reads its adapter declares, each read on its own. Each
    /// declares the act `grab`, a torrent client `remove-download` too, read-only by default.
    #[test]
    fn download_clients_of_every_type_are_engines_read_only_by_default() {
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("QBIT_URL", "http://10.0.0.62:8080"),
            ("TRANSMISSION_URL", "http://10.0.0.62:9091"),
            ("DELUGE_URL", "http://10.0.0.62:8112"),
            ("DELUGE_PASS", "deluge"),
            ("SABNZBD_URL", "http://10.0.0.63:8080"),
            ("SABNZBD_API_KEY", "k"),
            ("NZBGET_URL", "http://10.0.0.63:6789"),
            ("SABNZBD_ACCESS", "act"),
        ]);
        let config = Config::from(&e).unwrap();
        let allow = allowlist(&config).unwrap();
        let rule = |origin: &str| {
            allow
                .hosts()
                .find(|(h, _)| h.as_str() == origin)
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| panic!("{origin} is listed"))
        };
        for (origin, label) in [
            ("http://10.0.0.62:8080", "qbittorrent"),
            ("http://10.0.0.62:9091", "transmission"),
            ("http://10.0.0.62:8112", "deluge"),
            ("http://10.0.0.63:8080", "sabnzbd"),
            ("http://10.0.0.63:6789", "nzbget"),
        ] {
            let r = rule(origin);
            assert_eq!(r.label, label);
            assert!(r.read_only, "{label}");
            let mut acts: Vec<&str> = r.acts.iter().map(|a| a.action).collect();
            acts.dedup();
            let expected: &[&str] = match label {
                "sabnzbd" | "nzbget" => &["grab"],
                _ => &["grab", "remove-download"],
            };
            assert_eq!(acts, expected, "{label}");
            assert!(allow.switch(label).is_some(), "{label} has its switch");
        }
        // The qBittorrent adapter signs in, reads torrents, and reads its default storage.
        let q = rule("http://10.0.0.62:8080");
        assert_eq!(
            q.reads
                .iter()
                .map(|c| (c.method, c.path.as_str(), c.body.is_some()))
                .collect::<Vec<_>>(),
            vec![(Method::Post, "/api/v2/auth/login", false)]
        );
        assert!(!q.no_get);
        assert_eq!(
            q.gets.iter().map(|g| g.path.as_str()).collect::<Vec<_>>(),
            vec![
                "/api/v2/torrents/info",
                "/api/v2/torrents/categories",
                "/api/v2/app/defaultSavePath",
                "/api/v2/sync/maindata",
                "/api/v2/transfer/info"
            ]
        );
        assert!(rule("http://10.0.0.63:6789").no_get);
        assert_eq!(rule("http://10.0.0.63:8080").gets.len(), 2);
        let out = Outbound::new(allow, Duration::from_secs(5)).unwrap();
        let set = EngineSet::from_config(&config, &out);
        let ids: Vec<(&str, &str)> = set
            .download_clients
            .iter()
            .map(|c| (c.id(), c.protocol().as_str()))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("qbittorrent", "torrent"),
                ("transmission", "torrent"),
                ("deluge", "torrent"),
                ("sabnzbd", "usenet"),
                ("nzbget", "usenet"),
            ]
        );
        assert_eq!(set.slot("sabnzbd").unwrap().kind, "sabnzbd");
        // `act` in the environment lets SABnzbd's grab through; NZBGet, not set, stays read.
        let sab = set.access.of("sabnzbd");
        assert_eq!(
            (sab.access, sab.source, sab.acting.clone()),
            (Access::Act, "environment", vec!["grab"])
        );
        assert_eq!(
            set.access.acting(),
            vec![("sabnzbd".to_string(), "SABnzbd".to_string())]
        );
        let nzbget = set.access.of("nzbget");
        assert_eq!((nzbget.access, nzbget.source), (Access::Read, "default"));
        let view = integration_view(
            config.integration("nzbget").unwrap(),
            None,
            &set.access.of("nzbget"),
        );
        assert_eq!(
            (
                view.state.as_str(),
                view.detail.as_str(),
                view.role.as_str()
            ),
            ("warn", "Not contacted", "downloads")
        );
        assert_eq!(
            counts_text(&serde_json::json!({"downloads": 12, "ownership_settled": true})),
            "12 downloads"
        );
        // Without its password Deluge is listed and not asked. Its host is not listed.
        let e = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("DELUGE_URL", "http://10.0.0.62:8112"),
        ]);
        let config = Config::from(&e).unwrap();
        let allow = allowlist(&config).unwrap();
        assert!(
            !allow
                .hosts()
                .any(|(h, _)| h.as_str() == "http://10.0.0.62:8112")
        );
        let set = EngineSet::from_config(
            &config,
            &Outbound::new(allow, Duration::from_secs(5)).unwrap(),
        );
        assert!(set.download_clients.is_empty() && !set.slot("deluge").unwrap().configured);
    }

    /// Every adapter's calls, as the allowlist lists them with every type configured, hold a
    /// command taken on GET to the GETs declared beside it.
    #[test]
    fn every_adapter_s_calls_pass_the_check_of_declared_calls() {
        let env = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("RADARR_URL", "http://10.0.1.1:7878"),
            ("RADARR_API_KEY", "a-key"),
            ("SONARR_URL", "http://10.0.1.2:8989"),
            ("SONARR_API_KEY", "a-key"),
            ("QBIT_URL", "http://10.0.1.3:8080"),
            ("TRANSMISSION_URL", "http://10.0.1.4:9091"),
            ("DELUGE_URL", "http://10.0.1.5:8112"),
            ("DELUGE_PASS", "a-password"),
            ("SABNZBD_URL", "http://10.0.1.6:8080"),
            ("SABNZBD_API_KEY", "a-key"),
            ("NZBGET_URL", "http://10.0.1.7:6789"),
            ("PLEX_URL", "http://10.0.1.8:32400"),
            ("PLEX_TOKEN", "a-token"),
            ("JELLYFIN_URL", "http://10.0.1.9:8096"),
            ("JELLYFIN_API_KEY", "a-key"),
            ("EMBY_URL", "http://10.0.1.10:8096"),
            ("EMBY_API_KEY", "a-key"),
            ("TAUTULLI_URL", "http://10.0.1.11:8181"),
            ("TAUTULLI_API_KEY", "a-key"),
            ("TDARR_URL", "http://10.0.1.12:8265"),
            ("BRIDGE_URL", "http://10.0.1.13:8787"),
            ("SEERR_URL", "http://10.0.1.14:5055"),
            ("SEERR_API_KEY", "a-key"),
        ]);
        let config = Config::from(&env).unwrap();
        let allow = allowlist(&config).unwrap();
        let mut checked = 0;
        for (address, rule) in allow.hosts() {
            rule.check()
                .unwrap_or_else(|e| panic!("{address} ({}): {e}", rule.label));
            // Each call names a listed action. Each permission applies to a call.
            if let Some(kind) = crate::core::config::IntegrationType::parse(&rule.label) {
                let declared: Vec<&str> = kind.manifest().actions.iter().map(|a| a.id).collect();
                for act in &rule.acts {
                    assert!(
                        declared.contains(&act.action),
                        "{address}: the act `{}` is no action of {}",
                        act.action,
                        rule.label
                    );
                }
                for id in &declared {
                    // Import rules require a second permission on the single
                    // movie edit. Never register two competing forms of it.
                    if *id == arr::IMPORT_EDIT {
                        assert_eq!(rule.label, "radarr");
                        let edits: Vec<_> = rule
                            .acts
                            .iter()
                            .filter(|a| {
                                a.method == Method::Put && a.path.starts_with("/api/v3/movie")
                            })
                            .collect();
                        assert_eq!(edits.len(), 1);
                        assert_eq!(edits[0].action, arr::EDIT);
                        assert_eq!(edits[0].path, "/api/v3/movie/{id}");
                        continue;
                    }
                    assert!(
                        rule.acts.iter().any(|a| a.action == *id),
                        "{address}: no act of {} is the action `{id}`",
                        rule.label
                    );
                }
            }
            checked += 1;
        }
        // Three metadata providers plus every connector configured in the fixture.
        assert!(checked >= 3 + config.integrations.len(), "{checked} hosts");
    }
}
