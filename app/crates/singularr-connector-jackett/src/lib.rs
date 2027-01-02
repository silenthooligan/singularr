//! Jackett's configured indexers, searched one at a time through its own search.
//!
//! **Identity.** Jackett names an indexer by a word (`1337x`), the rest of Singularr by a number.
//! The number is made from the word ([`number`]), so it stays the same over restarts and
//! reinstalls. The words of the numbers are read with the inventory.
//!
//! **Failures.** Jackett answers a search with 200 even when its indexer failed, and says so beside
//! the releases. Such an answer is an error here: "nothing found" would be wrong. A tracker that
//! answers Jackett with an error page is one Jackett reads as a list without releases, and its
//! answer cannot be told from an empty one (`tools/drill-jackett.sh`).
//!
//! **Keys.** The host adds the API key to each call. A release's link can carry that key: it stays
//! beside the offer for the download client and is never part of its evidence.
#![forbid(unsafe_code)]

mod search;

use sha2::{Digest, Sha256};
use singularr_sdk::async_trait;
use singularr_sdk::http::{Calls, HttpProfile, QueryEndpoint};
use singularr_sdk::indexers::{
    Indexer, IndexerInventory, IndexerPage, IndexerQuery, IndexerSource, SearchBy, SearchShape,
};
use singularr_sdk::kinds::EngineError;
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, SecretSpec};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// Configured indexers and their searches.
pub const MANIFEST: Manifest = Manifest {
    type_id: "jackett",
    name: "Jackett",
    label: "Jackett",
    kinds: &[Kind::Indexer],
    group: Group::Indexers,
    role: "indexers",
    description: "Movie and episode indexers",
    reads: &[
        "Configured indexers",
        "Movie and TV search capabilities",
        "Movie and episode release search",
        "Newest releases of the chosen indexers",
    ],
    env_prefixes: &["JACKETT"],
    secret: SecretSpec {
        key: "apiKey",
        label: "API key",
        env_suffix: "API_KEY",
        optional: false,
        help: None,
    },
    takes_user: false,
    web_url: false,
    default_address: "http://jackett:9117",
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

/// The configured indexers with what each can search.
pub const INDEXERS: &str = "/api/v2.0/indexers/all/results/torznab/api";
/// The search of Jackett's own page: the releases, and how each indexer answered.
pub const RESULTS: &str = "/api/v2.0/indexers/all/results";

pub fn calls() -> Calls {
    Calls::default()
        .get_exact(
            INDEXERS,
            &[("t", "indexers"), ("configured", "true")],
            &["apikey"],
        )
        .get(RESULTS)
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
    ) -> Jackett {
        Jackett {
            id,
            indexers: endpoint(INDEXERS),
            results: endpoint(RESULTS),
            words: Mutex::default(),
        }
    }
}

pub struct Jackett {
    id: String,
    indexers: Arc<dyn QueryEndpoint>,
    results: Arc<dyn QueryEndpoint>,
    /// The indexers' own words by their numbers, as last read.
    words: Mutex<HashMap<i64, String>>,
}

fn unreadable(what: &'static str, message: &str) -> EngineError {
    EngineError::Decode {
        engine: "Jackett".into(),
        what,
        message: message.into(),
    }
}

/// The number of an indexer: 48 bits of its word's hash, which every reader of the API can hold.
pub fn number(word: &str) -> i64 {
    let hash = Sha256::digest(word.as_bytes());
    let mut bytes = [0; 8];
    bytes[2..].copy_from_slice(&hash[..6]);
    i64::from_be_bytes(bytes).max(1)
}

/// One indexer as Jackett lists it: its word, and what it can search.
struct Listed {
    word: String,
    indexer: Indexer,
}

/// The configured indexers of the `t=indexers` answer.
fn listed(body: &[u8]) -> Result<Vec<Listed>, EngineError> {
    let bad = |message| unreadable("indexers", message);
    let text = std::str::from_utf8(body).map_err(|_| bad("Unexpected inventory response"))?;
    let doc = roxmltree::Document::parse(text).map_err(|_| bad("Unexpected inventory response"))?;
    let root = doc.root_element();
    if root.has_tag_name("error") {
        return Err(match root.attribute("code") {
            Some("100" | "101" | "102") => EngineError::Login {
                engine: "Jackett".into(),
                message: "API key refused".into(),
            },
            _ => bad("Unexpected inventory response"),
        });
    }
    if !root.has_tag_name("indexers") {
        return Err(bad("Unexpected inventory response"));
    }
    let mut out: Vec<Listed> = Vec::new();
    for node in root.children().filter(|n| n.has_tag_name("indexer")) {
        // Asked for the configured ones alone; one that says otherwise cannot be searched.
        if node.attribute("configured") == Some("false") {
            continue;
        }
        let child = |tag: &str| node.children().find(|c| c.has_tag_name(tag));
        let word = node.attribute("id").map(str::trim).unwrap_or_default();
        let name = child("title")
            .and_then(|t| t.text())
            .map(str::trim)
            .unwrap_or_default();
        if !search::is_word(word) || name.is_empty() || name.chars().any(char::is_control) {
            return Err(bad("Missing or unusable indexer identity"));
        }
        let id = number(word);
        if out.iter().any(|l| l.indexer.id == id) {
            return Err(bad("Missing or repeated indexer identity"));
        }
        let caps = child("caps");
        let mode = |tag: &str| {
            caps?
                .children()
                .find(|c| c.has_tag_name("searching"))?
                .children()
                .find(|c| c.has_tag_name(tag))
        };
        let available = |tag: &str| match mode(tag)?.attribute("available")? {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        };
        let shows = available("tv-search");
        out.push(Listed {
            word: word.to_string(),
            indexer: Indexer {
                id,
                name: name.to_string(),
                protocol: Some("torrent".into()),
                enabled: true,
                // Jackett has no search settings per indexer: a configured one is searched.
                profile_known: true,
                movies: available("movie-search"),
                shows,
                episodes: shows.map(|yes| {
                    let takes = mode("tv-search")
                        .and_then(|m| m.attribute("supportedParams"))
                        .unwrap_or_default();
                    let has = |name| takes.split(',').any(|p| p.trim() == name);
                    yes && has("season") && has("ep")
                }),
                unavailable_until: None,
                interactive: Some(true),
                automatic: Some(true),
                // Jackett's own search takes words alone, and answers with everything at once.
                takes: SearchShape::default(),
            },
        });
    }
    out.sort_by_cached_key(|l| (l.indexer.name.to_lowercase(), l.indexer.id));
    Ok(out)
}

impl Jackett {
    async fn read(&self) -> Result<Vec<Indexer>, EngineError> {
        let reply = self
            .indexers
            .get(&[("t", "indexers".into()), ("configured", "true".into())])
            .await?;
        let rows = listed(&reply.body)?;
        *self.words.lock().unwrap_or_else(PoisonError::into_inner) = rows
            .iter()
            .map(|l| (l.indexer.id, l.word.clone()))
            .collect();
        Ok(rows.into_iter().map(|l| l.indexer).collect())
    }

    fn known(&self, indexer: i64) -> Option<String> {
        self.words
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&indexer)
            .cloned()
    }

    /// The word of an indexer's number. One not read yet is looked for in the inventory.
    async fn word(&self, indexer: i64) -> Result<String, EngineError> {
        if let Some(word) = self.known(indexer) {
            return Ok(word);
        }
        self.read().await?;
        self.known(indexer)
            .ok_or_else(|| unreadable("indexer", "No longer configured in Jackett"))
    }
}

#[async_trait]
impl IndexerSource for Jackett {
    fn id(&self) -> &str {
        &self.id
    }

    fn manager(&self) -> Option<&'static str> {
        Some(MANIFEST.type_id)
    }

    async fn search(&self, query: &IndexerQuery) -> Result<IndexerPage, EngineError> {
        if query.by == SearchBy::Ids || query.offset > 0 {
            return Ok(IndexerPage::default());
        }
        let word = self.word(query.indexer).await?;
        search::lookup(self.results.as_ref(), &word, query).await
    }

    async fn newest(&self, indexer: i64, limit: usize) -> Result<IndexerPage, EngineError> {
        let word = self.word(indexer).await?;
        search::newest(self.results.as_ref(), &word, limit).await
    }

    async fn inventory(&self) -> Result<IndexerInventory, EngineError> {
        Ok(IndexerInventory {
            connector_id: self.id.clone(),
            profiles_available: true,
            // Jackett says how an indexer does with each search, not before one.
            status_available: true,
            indexers: self.read().await?,
        })
    }
}
