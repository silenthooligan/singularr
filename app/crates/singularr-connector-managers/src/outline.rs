//! What a manager holds and still does by itself, read for the guide that takes its job over, and
//! the one switch the guide has there: its own searching, off and back on. Names and switches
//! only, and the rules it judges releases by. A record's address, login and key are never read
//! into a value.
use super::*;

/// A manager's indexers are switched together: this path, the ids and the two switches.
pub(super) const INDEXERS_PATH: &str = "/api/v3/indexer/bulk";
/// The most indexers one call switches.
pub(super) const INDEXERS_MAX: usize = 500;
/// The action that turns a manager's own searching off and on again.
pub const PAUSE_SEARCH: &str = "pause-search";

/// Something the manager has by a name, and whether it is switched on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switched {
    pub name: String,
    pub on: bool,
}

/// One of its indexers, and what the manager asks it by itself.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct IndexerSwitch {
    pub id: i64,
    pub name: String,
    /// New releases, read every few minutes.
    pub rss: bool,
    /// Searches the manager starts itself, or another service through it.
    pub search: bool,
}

impl IndexerSwitch {
    pub fn on(&self) -> bool {
        self.rss || self.search
    }
}

/// See the module.
#[derive(Debug, Clone, Default)]
pub struct Outline {
    /// Whether it renames the files it imports.
    pub renames: bool,
    pub indexers: Vec<IndexerSwitch>,
    pub clients: Vec<Switched>,
    pub lists: Vec<Switched>,
    pub notices: Vec<String>,
    pub judging: Judging,
    /// Delay profiles beyond the one every manager has.
    pub delays: usize,
    /// Downloads in its queue.
    pub queue: i64,
}

/// What the manager judges releases by, each record as it writes it: words and numbers, no secret.
/// `singularr_core::guide::service` reads them.
#[derive(Debug, Clone, Default)]
pub struct Judging {
    /// Custom formats.
    pub formats: Vec<serde_json::Value>,
    /// Quality profiles, with the points of each format.
    pub profiles: Vec<serde_json::Value>,
    /// Release profiles: words a release must or must not have.
    pub releases: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItem {
    id: Option<i64>,
    name: Option<String>,
    enable: Option<bool>,
    enabled: Option<bool>,
    enable_automatic_add: Option<bool>,
    enable_rss: Option<bool>,
    enable_automatic_search: Option<bool>,
}

impl RawItem {
    fn named(&self) -> String {
        self.name.clone().unwrap_or_default()
    }

    fn switched(self) -> Switched {
        Switched {
            on: self
                .enable
                .or(self.enabled)
                .or(self.enable_automatic_add)
                .unwrap_or(true),
            name: self.named(),
        }
    }
}

impl ArrClient {
    /// See [`Outline`].
    pub async fn outline(&self) -> Result<Outline, EngineError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Queue {
            total_count: Option<i64>,
        }
        let items = |what, path| self.get::<Vec<RawItem>>(what, path);
        let named = |rows: Vec<RawItem>| rows.into_iter().map(RawItem::switched).collect();
        let delays = items("delay profiles", "/delayprofile").await?.len();
        Ok(Outline {
            renames: self.naming().await?.rename,
            indexers: self.indexer_switches().await?,
            clients: named(items("download clients", "/downloadclient").await?),
            lists: named(items("import lists", "/importlist").await?),
            notices: items("connections", "/notification")
                .await?
                .iter()
                .map(RawItem::named)
                .collect(),
            judging: self.judging().await?,
            delays: delays.saturating_sub(1),
            queue: self
                .get::<Queue>("queue status", "/queue/status")
                .await?
                .total_count
                .unwrap_or(0),
        })
    }

    /// See [`Judging`].
    pub async fn judging(&self) -> Result<Judging, EngineError> {
        Ok(Judging {
            formats: self.get("custom formats", "/customformat").await?,
            profiles: self.get("quality profiles", "/qualityprofile").await?,
            releases: self.get("release profiles", "/releaseprofile").await?,
        })
    }

    /// Its indexers and what it asks each by itself, as it says it now.
    pub async fn indexer_switches(&self) -> Result<Vec<IndexerSwitch>, EngineError> {
        let rows: Vec<RawItem> = self.get("indexers", "/indexer").await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(IndexerSwitch {
                    id: r.id.filter(|id| *id > 0)?,
                    name: r.named(),
                    rss: r.enable_rss.unwrap_or(false),
                    search: r.enable_automatic_search.unwrap_or(false),
                })
            })
            .collect())
    }

    /// Set each of these indexers' two switches as given, leaving out the ones the manager no
    /// longer has. Its answer alone proves nothing: what it says afterwards is returned.
    pub async fn switch_indexers(
        &self,
        want: &[IndexerSwitch],
    ) -> Result<Vec<IndexerSwitch>, EngineError> {
        let now = self.indexer_switches().await?;
        for (rss, search) in [(false, false), (true, false), (false, true), (true, true)] {
            let ids: Vec<i64> = want
                .iter()
                .filter(|w| (w.rss, w.search) == (rss, search))
                .filter(|w| {
                    now.iter()
                        .any(|n| n.id == w.id && (n.rss, n.search) != (rss, search))
                })
                .map(|w| w.id)
                .collect();
            for ids in ids.chunks(INDEXERS_MAX) {
                let body = json!({"ids": ids, "enableRss": rss, "enableAutomaticSearch": search});
                let res = self
                    .out
                    .act(
                        PAUSE_SEARCH,
                        Method::Put,
                        INDEXERS_PATH,
                        Body::Json(body.to_string()),
                    )
                    .await?;
                if !(200..300).contains(&res.status) {
                    return Err(EngineError::NotSent {
                        engine: self.engine.id.clone(),
                        message: refusal_words(&res),
                    });
                }
            }
        }
        self.indexer_switches().await
    }
}
