//! Title lookups shared by metadata providers and the host.

use crate::error::OutboundError;
use crate::http::{Calls, Method, TMDB_HOST, TVDB_HOST, TVMAZE_HOST};
use crate::model::TitleKind;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ProviderInfo {
    /// `tmdb`, `tvdb` or `tvmaze`.
    pub id: String,
    pub name: String,
    /// False when the provider needs a key that is not set. It is then not called.
    pub configured: bool,
    /// The variable that configures it, when it needs one.
    pub needs: Option<String>,
    /// What it can look up: `movie`, `show`.
    pub kinds: Vec<String>,
    /// The host Singularr calls for it.
    pub host: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SeasonInfo {
    pub season: i32,
    pub episodes: i32,
    /// `YYYY-MM-DD`.
    pub first_air_date: Option<String>,
}

/// A metadata provider reports the same name, host and credential it uses at lookup.
pub struct ProviderSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub host: &'static str,
    pub needs: Option<&'static str>,
    pub kinds: &'static [&'static str],
    pub login: Option<&'static str>,
}

impl ProviderSpec {
    pub fn info(&self, configured: bool) -> ProviderInfo {
        ProviderInfo {
            id: self.id.into(),
            name: self.name.into(),
            host: self.host.into(),
            configured,
            needs: self.needs.map(str::to_owned),
            kinds: self.kinds.iter().map(|&s| s.to_string()).collect(),
        }
    }

    pub fn calls(&self) -> Calls {
        match self.login {
            Some(path) => Calls::default().read(Method::Post, path),
            None => Calls::default(),
        }
    }
}

/// The requests a second TMDB is sent at most. It refuses them from about 40.
pub const TMDB_RATE: u32 = 35;

pub const TMDB: ProviderSpec = ProviderSpec {
    id: "tmdb",
    name: "The Movie Database",
    host: TMDB_HOST,
    needs: Some("SINGULARR_TMDB_TOKEN"),
    kinds: &["movie", "show"],
    login: None,
};

pub const TVDB: ProviderSpec = ProviderSpec {
    id: "tvdb",
    name: "TheTVDB",
    host: TVDB_HOST,
    needs: Some("SINGULARR_TVDB_KEY"),
    kinds: &["movie", "show"],
    login: Some("/v4/login"),
};

pub const TVMAZE: ProviderSpec = ProviderSpec {
    id: "tvmaze",
    name: "TVmaze",
    host: TVMAZE_HOST,
    needs: None,
    kinds: &["show"],
    login: None,
};

pub const PROVIDERS: &[&ProviderSpec] = &[&TMDB, &TVDB, &TVMAZE];

/// The ids a title is known by. A provider uses the one it understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleIds {
    pub kind: TitleKind,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
}

/// What a provider knows about a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The provider's own id.
    pub provider_id: String,
    pub title: String,
    pub year: Option<i32>,
    pub seasons: Vec<SeasonInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetadataError {
    #[error(transparent)]
    Outbound(#[from] OutboundError),
    #[error("the provider's answer could not be read: {0}")]
    Decode(String),
    /// The provider cannot look this up: it has no such kind, or none of the ids fit.
    #[error("{0}")]
    Unsupported(String),
    #[error("the provider refused the key: {0}")]
    Refused(String),
}

#[async_trait]
pub trait MetadataProvider: Send + Sync {
    fn info(&self) -> ProviderInfo;
    /// `Ok(None)`: the provider answered and has no such title.
    async fn lookup(&self, ids: &TitleIds) -> Result<Option<Found>, MetadataError>;
}

/// The year of a date written `YYYY-MM-DD`.
pub fn year_of(date: Option<&str>) -> Option<i32> {
    date?.get(..4)?.parse().ok().filter(|y| *y > 1800)
}

/// Count episodes per season from `(season, air date)` pairs, with each season's
/// earliest air date.
pub fn seasons_from_episodes(
    episodes: impl Iterator<Item = (i32, Option<String>)>,
) -> Vec<SeasonInfo> {
    let mut by_season: std::collections::BTreeMap<i32, SeasonInfo> =
        std::collections::BTreeMap::new();
    for (season, aired) in episodes {
        let entry = by_season.entry(season).or_insert_with(|| SeasonInfo {
            season,
            episodes: 0,
            first_air_date: None,
        });
        entry.episodes += 1;
        let aired = aired.filter(|d| !d.is_empty());
        if let Some(date) = aired
            && entry
                .first_air_date
                .as_ref()
                .is_none_or(|first| date < *first)
        {
            entry.first_air_date = Some(date);
        }
    }
    by_season.into_values().collect()
}
