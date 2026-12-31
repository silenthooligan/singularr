//! Engine state and the arr's own reading of a name, as the API shows them.

use crate::catalog::model::{ArrReading, SingularrReading};
use serde::{Deserialize, Serialize};
use singularr_core::ParsedRelease;

/// The media server a request is for: the value of a request's `site`. This version serves
/// Plex alone, so every Seerr integration takes requests for it.
pub const SITE: &str = "plex";

/// The outside lists Seerr serves on Discover, and what an arr's own parser makes of a name: the
/// SDK's types at their old paths.
pub use singularr_sdk::model::{ArrParse, DiscoverList};

/// One engine and how its last sync went, and the answer of `GET /api/v1/health`: the
/// platform's, at their old paths.
#[cfg(feature = "ssr")]
pub use singularr_platform::model::{EngineStatus, Health};

/// One configured integration and its health, and one thing Singularr can do to it beyond
/// reading it: the API crate's, which the browser reads too, at their old paths.
pub use singularr_api::{ActionView, IntegrationView};

/// The answer of `GET /api/v1/integrations`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ssr", derive(utoipa::ToSchema))]
pub struct IntegrationList {
    pub integrations: Vec<IntegrationView>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ssr", derive(utoipa::ToSchema))]
pub struct ShadowParseRequest {
    pub name: String,
    /// The arr integration to ask, by id: `radarr`, `sonarr`.
    pub arr: String,
    /// The lane Singularr scores the name in. Left out: the first lane mapped to that arr.
    #[serde(default)]
    pub lane: Option<String>,
}

/// One name, read by Singularr and by an arr.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ssr", derive(utoipa::ToSchema))]
pub struct ShadowParseResponse {
    pub name: String,
    pub arr: String,
    pub lane: Option<String>,
    #[cfg_attr(feature = "ssr", schema(value_type = crate::core::schema::ParsedReleaseDoc))]
    pub singularr: ParsedRelease,
    pub singularr_reading: SingularrReading,
    pub arr_parse: ArrParse,
    pub arr_reading: ArrReading,
    /// Any of `quality`, `group`, `edition`, `score`.
    pub differs: Vec<String>,
}
