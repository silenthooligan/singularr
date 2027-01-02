//! Prowlarr's indexer inventory, sync profiles and temporary failures.
#![forbid(unsafe_code)]

mod search;
use serde::Deserialize;
use singularr_sdk::http::{Calls, HttpProfile, QueryEndpoint};
use singularr_sdk::indexers::{
    Indexer, IndexerInventory, IndexerPage, IndexerQuery, IndexerSource, SearchIds, SearchShape,
};
use singularr_sdk::kinds::EngineError;
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, SecretSpec};
use singularr_sdk::{DateTime, Utc, async_trait};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Indexer inventory, sync profiles and provider availability.
pub const MANIFEST: Manifest = Manifest {
    type_id: "prowlarr",
    name: "Prowlarr",
    label: "Prowlarr",
    kinds: &[Kind::Indexer],
    group: Group::Indexers,
    role: "indexers",
    description: "Movie and episode indexers",
    reads: &[
        "Movie and TV search capabilities",
        "Sync profiles",
        "Indexer availability",
        "Movie and episode release search",
        "Newest releases of the chosen indexers",
    ],
    env_prefixes: &["PROWLARR"],
    secret: SecretSpec {
        key: "apiKey",
        label: "API key",
        env_suffix: "API_KEY",
        optional: false,
        help: None,
    },
    takes_user: false,
    web_url: false,
    default_address: "http://prowlarr:9696",
    max_instances: None,
    actions: &[],
    passes: &[],
    counts: &[CountWords {
        key: "indexersRead",
        one: "indexer read",
        many: "indexers read",
    }],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

pub const INDEXERS: &str = "/api/v1/indexer";
pub const PROFILES: &str = "/api/v1/appprofile";
pub const SEARCH: &str = "/api/v1/search";
pub const STATUS: &str = "/api/v1/indexerstatus";

pub fn calls() -> Calls {
    Calls::default()
        .get(INDEXERS)
        .get(PROFILES)
        .get(STATUS)
        .get_only(
            SEARCH,
            "type",
            &["search", "movie", "tvsearch"],
            &["query", "indexerIds", "limit", "offset", "categories"],
        )
}

pub struct Registration {
    pub manifest: &'static Manifest,
    pub calls: fn() -> Calls,
}

pub const REGISTRATION: Registration = Registration {
    manifest: &MANIFEST,
    calls,
};

impl Registration {
    /// The host supplies a separate authenticated reader for each fixed path.
    pub fn connect(
        &self,
        id: String,
        endpoint: impl Fn(&'static str) -> Arc<dyn QueryEndpoint>,
    ) -> Prowlarr {
        Prowlarr::new(
            id,
            endpoint(INDEXERS),
            endpoint(PROFILES),
            endpoint(STATUS),
            endpoint(SEARCH),
        )
    }
}

pub struct Prowlarr {
    id: String,
    indexers: Arc<dyn QueryEndpoint>,
    profiles: Arc<dyn QueryEndpoint>,
    status: Arc<dyn QueryEndpoint>,
    search: Arc<dyn QueryEndpoint>,
}

impl Prowlarr {
    pub fn new(
        id: String,
        indexers: Arc<dyn QueryEndpoint>,
        profiles: Arc<dyn QueryEndpoint>,
        status: Arc<dyn QueryEndpoint>,
        search: Arc<dyn QueryEndpoint>,
    ) -> Self {
        Self {
            id,
            indexers,
            profiles,
            status,
            search,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resource {
    id: i64,
    name: String,
    protocol: Option<String>,
    enable: bool,
    supports_search: Option<bool>,
    app_profile_id: Option<i64>,
    capabilities: Option<Capabilities>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    movie_search_params: Option<Vec<String>>,
    tv_search_params: Option<Vec<String>>,
    limits_max: Option<i64>,
}

/// The numbers a search mode takes: `imdbId`, `tmdbId`, `tvdbId` in Prowlarr's words.
fn numbers(params: Option<&Vec<String>>) -> SearchIds {
    let has = |name: &str| params.is_some_and(|p| p.iter().any(|s| s.eq_ignore_ascii_case(name)));
    SearchIds {
        imdb: has("imdbId"),
        tmdb: has("tmdbId"),
        tvdb: has("tvdbId"),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    id: i64,
    enable_interactive_search: Option<bool>,
    enable_automatic_search: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    indexer_id: i64,
    disabled_till: Option<DateTime<Utc>>,
}

async fn read<T: serde::de::DeserializeOwned>(
    endpoint: &dyn QueryEndpoint,
    resource: &'static str,
) -> Result<Vec<T>, EngineError> {
    let response = endpoint.get(&[]).await?;
    response.json().map_err(|_| EngineError::Decode {
        engine: "Prowlarr".into(),
        what: resource,
        message: "Unexpected inventory response".into(),
    })
}

fn eligible(flags: [Option<bool>; 4]) -> Option<bool> {
    if flags.contains(&Some(false)) {
        Some(false)
    } else if flags.contains(&None) {
        None
    } else {
        Some(true)
    }
}

#[async_trait]
impl IndexerSource for Prowlarr {
    fn id(&self) -> &str {
        &self.id
    }

    fn manager(&self) -> Option<&'static str> {
        Some(MANIFEST.type_id)
    }

    async fn search(&self, query: &IndexerQuery) -> Result<IndexerPage, EngineError> {
        search::lookup(self.search.as_ref(), query).await
    }

    async fn newest(&self, indexer: i64, limit: usize) -> Result<IndexerPage, EngineError> {
        search::newest(self.search.as_ref(), indexer, limit).await
    }

    async fn inventory(&self) -> Result<IndexerInventory, EngineError> {
        let resources: Vec<Resource> = read(self.indexers.as_ref(), "indexers").await?;
        let mut ids = HashSet::new();
        if resources
            .iter()
            .any(|r| r.id <= 0 || r.name.trim().is_empty() || !ids.insert(r.id))
        {
            return Err(EngineError::Decode {
                engine: "Prowlarr".into(),
                what: "indexers",
                message: "Missing or repeated indexer identity".into(),
            });
        }
        let profiles = read::<Profile>(self.profiles.as_ref(), "sync profiles")
            .await
            .ok()
            .map(|rows| {
                rows.into_iter()
                    .map(|p| (p.id, p))
                    .collect::<HashMap<_, _>>()
            });
        let now = Utc::now();
        let status = read::<Status>(self.status.as_ref(), "status")
            .await
            .ok()
            .map(|rows| {
                let mut active = HashMap::<i64, DateTime<Utc>>::new();
                for r in rows {
                    if let Some(until) = r.disabled_till.filter(|t| *t > now) {
                        active
                            .entry(r.indexer_id)
                            .and_modify(|v| *v = (*v).max(until))
                            .or_insert(until);
                    }
                }
                active
            });
        let mut indexers: Vec<_> = resources
            .into_iter()
            .map(|r| {
                let profile = r.app_profile_id.and_then(|id| profiles.as_ref()?.get(&id));
                let unavailable_until = status.as_ref().and_then(|s| s.get(&r.id)).copied();
                let ready = status.as_ref().map(|_| unavailable_until.is_none());
                let flag = |policy| eligible([Some(r.enable), r.supports_search, ready, policy]);
                let caps = r.capabilities.as_ref();
                let movie = caps.and_then(|c| c.movie_search_params.as_ref());
                let tv = caps.and_then(|c| c.tv_search_params.as_ref());
                Indexer {
                    id: r.id,
                    name: r.name,
                    protocol: r
                        .protocol
                        .filter(|p| matches!(p.as_str(), "torrent" | "usenet")),
                    enabled: r.enable,
                    profile_known: profile.is_some(),
                    movies: movie.map(|p| !p.is_empty()),
                    shows: tv.map(|p| !p.is_empty()),
                    episodes: tv
                        .map(|p| p.iter().any(|s| s == "season") && p.iter().any(|s| s == "ep")),
                    unavailable_until,
                    interactive: flag(profile.and_then(|p| p.enable_interactive_search)),
                    automatic: flag(profile.and_then(|p| p.enable_automatic_search)),
                    takes: SearchShape {
                        movie: numbers(movie),
                        episode: numbers(tv),
                        page: caps
                            .and_then(|c| c.limits_max)
                            .and_then(|n| usize::try_from(n).ok())
                            .filter(|n| *n > 0),
                    },
                }
            })
            .collect();
        indexers.sort_by_cached_key(|i| (i.name.to_lowercase(), i.id));
        Ok(IndexerInventory {
            connector_id: self.id.clone(),
            profiles_available: profiles.is_some(),
            status_available: status.is_some(),
            indexers,
        })
    }
}
