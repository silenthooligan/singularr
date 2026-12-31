//! Compose provider records with viewer details and locally served artwork.

use super::model::ProviderInfo;
use super::standin::Standins;
use super::{Found, MetadataError, MetadataProvider, TitleIds};
use crate::catalog::model::TitleKind;
use crate::core::outbound::Outbound;
use async_trait::async_trait;
pub use provider::{TmdbResult, TmdbSeason};
use singularr_connector_metadata::{standin::Show, tmdb as provider, tvdb::Tvdb, tvmaze::Tvmaze};
use singularr_sdk::numbers::{Source, at_tmdb};
use std::sync::Arc;

pub struct Tmdb {
    out: Outbound,
    provider: provider::Tmdb,
    /// Where the shows are read that TMDB has no record of.
    others: Option<Standins>,
}

/// What a title page shows of a title.
#[derive(Debug, Clone, PartialEq)]
pub struct TmdbTitle {
    pub details: ViewerDetails,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub kind: TitleKind,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub genres: Vec<String>,
    /// Minutes, for a movie.
    pub runtime: Option<i32>,
    /// The show's seasons, including specials (season 0) when supplied by TMDB.
    pub seasons: Vec<TmdbSeason>,
}

/// Only a matching image from the signed-in viewer's Discover list is eligible.
/// Records fetched directly for a title or search can be newer than that list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ViewerArtwork {
    pub(crate) posters: std::collections::HashMap<(String, i64, String), String>,
    pub(crate) backdrops: std::collections::HashMap<(String, i64, String), String>,
}

impl ViewerArtwork {
    pub fn poster(&self, kind: &str, id: i64, path: Option<&str>) -> Option<&str> {
        self.posters
            .get(&(kind.to_owned(), id, path?.to_owned()))
            .map(String::as_str)
    }
    pub fn backdrop(&self, kind: &str, id: i64, path: Option<&str>) -> Option<&str> {
        self.backdrops
            .get(&(kind.to_owned(), id, path?.to_owned()))
            .map(String::as_str)
    }
}

/// Public metadata from the signed-in viewer's one TMDB read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ViewerDetails {
    /// Supplied by the viewer's Discover view after the title read.
    pub artwork: ViewerArtwork,
    pub certification: Option<String>,
    pub region: String,
    pub tagline: Option<String>,
    pub status: Option<String>,
    pub networks: Vec<String>,
    pub studios: Vec<String>,
    pub cast: Vec<super::record::CastCredit>,
    pub recommended: Vec<super::record::Card>,
    pub similar: Vec<super::record::Card>,
}

pub fn viewer_record(
    kind: TitleKind,
    id: i64,
    raw: &serde_json::Value,
    region: &str,
) -> Option<TmdbTitle> {
    if id <= 0 || raw.get("id")?.as_i64()? != id {
        return None;
    }
    let title = super::records::title_record(kind, raw, region);
    let seasons = title
        .seasons
        .unwrap_or_default()
        .into_iter()
        .map(|s| TmdbSeason {
            number: s.number,
            name: s.name,
            episodes: s.total,
            air_date: s.air_date,
        })
        .collect();
    Some(TmdbTitle {
        details: ViewerDetails {
            artwork: ViewerArtwork::default(),
            certification: title.certification,
            region: region.to_string(),
            tagline: title.tagline,
            status: title.status,
            networks: title
                .networks
                .unwrap_or_default()
                .into_iter()
                .map(|n| n.name)
                .collect(),
            studios: title.studios.into_iter().map(|s| s.name).collect(),
            cast: title.cast,
            recommended: title.recommendations,
            similar: title.similar,
        },
        vote_average: raw.get("vote_average").and_then(serde_json::Value::as_f64),
        vote_count: raw.get("vote_count").and_then(serde_json::Value::as_i64),
        kind,
        tmdb_id: id,
        title: title.title,
        year: title.year,
        overview: title.overview,
        poster_path: title.poster,
        backdrop_path: title.backdrop,
        genres: title.genres,
        runtime: title.runtime,
        seasons,
    })
}

impl Tmdb {
    pub(crate) async fn title_image(
        &self,
        source: &super::artwork::source::Reference,
        data: &std::path::Path,
    ) -> std::io::Result<Option<super::artwork::Artwork>> {
        source
            .fetch(&self.out, data, super::artwork::references::LIMIT)
            .await
    }

    pub fn new(token: Option<String>, out: Outbound) -> Self {
        let provider = super::endpoints::tmdb(token, out.clone());
        Tmdb {
            provider,
            out,
            others: None,
        }
    }

    /// The same, with TVDB and TVmaze for the shows TMDB has no record of.
    pub fn beside(mut self, tvdb: Arc<Tvdb>, tvmaze: Arc<Tvmaze>) -> Self {
        self.others = Some(Standins::new(tvdb, tvmaze));
        self
    }

    /// A show as another source has it.
    pub(super) async fn elsewhere(
        &self,
        source: Source,
    ) -> Result<Option<Arc<Show>>, MetadataError> {
        match &self.others {
            Some(others) => others.show(source).await,
            None => Ok(None),
        }
    }

    /// TVmaze's number of a show.
    pub(super) async fn at_tvmaze(
        &self,
        tvdb: Option<i64>,
        imdb: Option<&str>,
    ) -> Result<Option<i64>, MetadataError> {
        match &self.others {
            Some(others) => others.at_tvmaze(tvdb, imdb).await,
            None => Ok(None),
        }
    }

    pub async fn search(&self, query: &str, page: u32) -> Result<Vec<TmdbResult>, MetadataError> {
        self.provider.search(query, page).await
    }

    /// The TMDB id of a title known by another id.
    pub async fn resolve(&self, ids: &TitleIds) -> Result<Option<i64>, MetadataError> {
        self.provider.resolve(ids).await
    }

    /// Only public title metadata is requested. Submitting a request still uses the compact detail read.
    pub async fn viewer_title(
        &self,
        kind: TitleKind,
        id: i64,
        region: &str,
    ) -> Result<Option<TmdbTitle>, MetadataError> {
        let path = match kind {
            TitleKind::Movie => format!(
                "/movie/{id}?append_to_response=credits,release_dates,recommendations,similar"
            ),
            TitleKind::Show => format!(
                "/tv/{id}?append_to_response=aggregate_credits,content_ratings,recommendations,similar"
            ),
        };
        Ok(self
            .get_json(&path)
            .await?
            .and_then(|raw| viewer_record(kind, id, &raw, region)))
    }

    /// One title's page facts. `Ok(None)` when TMDB has no such title.
    pub async fn details(
        &self,
        kind: TitleKind,
        tmdb_id: i64,
    ) -> Result<Option<TmdbTitle>, MetadataError> {
        if at_tmdb(tmdb_id).is_none() {
            let raw = self.get_json(&format!("/tv/{tmdb_id}")).await?;
            return Ok(raw.and_then(|raw| viewer_record(kind, tmdb_id, &raw, "US")));
        }
        Ok(self
            .provider
            .details(kind, tmdb_id)
            .await?
            .map(|d| TmdbTitle {
                details: ViewerDetails::default(),
                vote_average: d.vote_average,
                vote_count: d.vote_count,
                kind: d.kind,
                tmdb_id: d.tmdb_id,
                title: d.title,
                year: d.year,
                overview: d.overview,
                poster_path: d.poster_path,
                backdrop_path: d.backdrop_path,
                genres: d.genres,
                runtime: d.runtime,
                seasons: d.seasons,
            }))
    }

    /// The answer to a path of TMDB's. One of a show that is not there comes from its own source.
    pub async fn get_json(&self, path: &str) -> Result<Option<serde_json::Value>, MetadataError> {
        if let Some(others) = &self.others
            && let Some(answer) = others.answer(path).await
        {
            return answer;
        }
        self.provider.get_json(path).await
    }
}

#[async_trait]
impl MetadataProvider for Tmdb {
    fn info(&self) -> ProviderInfo {
        self.provider.info()
    }

    async fn lookup(&self, ids: &TitleIds) -> Result<Option<Found>, MetadataError> {
        self.provider.lookup(ids).await
    }
}
