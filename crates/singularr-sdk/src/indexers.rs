//! What a configured indexer can search and whether it can answer now.
use crate::{DateTime, Utc, async_trait, kinds::EngineError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IndexerInventory {
    pub connector_id: String,
    pub profiles_available: bool,
    pub status_available: bool,
    pub indexers: Vec<Indexer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Indexer {
    /// Scoped to this connector.
    pub id: i64,
    pub name: String,
    pub protocol: Option<String>,
    pub enabled: bool,
    pub profile_known: bool,
    pub movies: Option<bool>,
    pub shows: Option<bool>,
    /// Whether separate season and episode parameters are advertised.
    pub episodes: Option<bool>,
    pub unavailable_until: Option<DateTime<Utc>>,
    /// Effective eligibility, including current availability. None means unknown.
    pub interactive: Option<bool>,
    pub automatic: Option<bool>,
}

/// Operator preferences for one direct source. Defaults preserve existing installations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexerPreferences {
    pub priority: u8,
    pub interactive: bool,
    pub movies: bool,
    pub episodes: bool,
    pub timeout_seconds: Option<u16>,
    pub minimum_seeders: u32,
    pub movie_categories: Vec<u32>,
    pub episode_categories: Vec<u32>,
    pub tags: Vec<String>,
    pub provider_options: std::collections::BTreeMap<String, String>,
}
impl Default for IndexerPreferences {
    fn default() -> Self {
        Self {
            priority: 25,
            interactive: true,
            movies: true,
            episodes: true,
            timeout_seconds: None,
            minimum_seeders: 0,
            movie_categories: vec![],
            episode_categories: vec![],
            tags: vec![],
            provider_options: Default::default(),
        }
    }
}

/// A read-only lookup against one inventory entry. Identifiers stay scoped to its connector.
pub struct IndexerQuery {
    pub indexer: i64,
    pub text: String,
    pub title: String,
    pub year: Option<i32>,
    pub episode: Option<(i32, i32)>,
    pub tmdb: i64,
    pub tvdb: Option<i64>,
    pub imdb: Option<i64>,
    pub movie: bool,
    pub limit: usize,
}

/// Public candidate evidence. Download addresses and tracker credentials stay with the connector.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexerOffer {
    /// Opaque, source-scoped identity. Never store a download URL as evidence.
    pub item_key: String,
    pub published: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub attributes: std::collections::BTreeMap<String, String>,
    pub name: String,
    pub size: Option<u64>,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<i64>,
    pub flags: Option<Vec<String>>,
}

#[derive(Debug, Default)]
pub struct IndexerPage {
    pub offers: Vec<IndexerOffer>,
    pub omitted: usize,
    pub delivery: Option<Delivery>,
    pub has_more: Option<bool>,
    pub malformed: usize,
}
#[derive(Debug)]
pub struct Delivery {
    pub cursor: i64,
    pub epoch: String,
    pub state: String,
    pub gap: bool,
}

#[async_trait]
pub trait IndexerSource: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str {
        self.id()
    }
    fn preferences(&self) -> IndexerPreferences {
        IndexerPreferences::default()
    }
    /// One provider page, in its advertised delivery order.
    async fn recent(&self, _offset: usize, _limit: usize) -> Result<IndexerPage, EngineError> {
        Err(EngineError::Decode {
            engine: self.name().into(),
            what: "recent releases",
            message: "Recent feed unavailable".into(),
        })
    }
    async fn announcements(&self, _since: i64, _limit: usize) -> Result<IndexerPage, EngineError> {
        Err(EngineError::Decode {
            engine: self.name().into(),
            what: "announcements",
            message: "No push adapter".into(),
        })
    }
    async fn inventory(&self) -> Result<IndexerInventory, EngineError>;
    async fn search(&self, query: &IndexerQuery) -> Result<IndexerPage, EngineError>;
}
