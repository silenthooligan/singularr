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

#[async_trait]
pub trait IndexerSource: Send + Sync {
    fn id(&self) -> &str;
    async fn inventory(&self) -> Result<IndexerInventory, EngineError>;
}
