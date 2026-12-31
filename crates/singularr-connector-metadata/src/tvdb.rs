use super::Connection;
use super::standin::Show;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use singularr_sdk::async_trait;
use singularr_sdk::metadata::seasons_from_episodes;
use singularr_sdk::metadata::{
    Found, MetadataError, MetadataProvider, ProviderInfo, TitleIds, year_of,
};
use singularr_sdk::model::TitleKind;

pub struct Tvdb(pub(crate) Connection);

/// TVDB lists 500 episodes at a time; the longest shows have some 20 000.
const PAGE: usize = 500;
const PAGES: u32 = 60;

#[derive(Deserialize)]
struct Envelope<T> {
    data: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEpisode {
    season_number: Option<i32>,
    aired: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSeries {
    id: i64,
    name: Option<String>,
    first_aired: Option<String>,
    year: Option<String>,
    #[serde(default)]
    episodes: Vec<RawEpisode>,
}

#[derive(Deserialize)]
struct RawMovie {
    id: i64,
    name: Option<String>,
    year: Option<String>,
}

#[derive(Deserialize)]
struct RawId {
    id: i64,
}

#[derive(Deserialize)]
struct RawRemote {
    series: Option<RawId>,
    movie: Option<RawId>,
}

impl Tvdb {
    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>, MetadataError> {
        let res = self.0.endpoint.get(path).await?;
        if res.status == 404 {
            return Ok(None);
        }
        let parsed: Envelope<T> =
            serde_json::from_slice(&res.body).map_err(|e| MetadataError::Decode(e.to_string()))?;
        Ok(parsed.data)
    }

    /// A show with every episode of its aired order. `None`: TVDB has no such show.
    pub async fn show(&self, id: i64) -> Result<Option<Show>, MetadataError> {
        let path = format!("/series/{id}/extended?meta=translations&short=true");
        let Some(series) = self.get::<Value>(&path).await? else {
            return Ok(None);
        };
        let mut rows = Vec::new();
        for page in 0..PAGES {
            let path = format!("/series/{id}/episodes/default/eng?page={page}");
            let mut listed = match self.get::<Value>(&path).await? {
                Some(v) => v,
                None => break,
            };
            let Some(Value::Array(some)) = listed.get_mut("episodes").map(Value::take) else {
                break;
            };
            let full = some.len() >= PAGE;
            rows.extend(some);
            if !full {
                break;
            }
        }
        Ok(Show::tvdb(&series, &rows))
    }

    async fn remote(&self, imdb: &str) -> Result<Option<RawRemote>, MetadataError> {
        let found: Option<Vec<RawRemote>> = self.get(&format!("/search/remoteid/{imdb}")).await?;
        Ok(found.and_then(|list| list.into_iter().next()))
    }
}

#[async_trait]
impl MetadataProvider for Tvdb {
    fn info(&self) -> ProviderInfo {
        super::TVDB.spec.info(self.0.configured)
    }

    async fn lookup(&self, ids: &TitleIds) -> Result<Option<Found>, MetadataError> {
        let needs_imdb = || {
            MetadataError::Unsupported(match ids.kind {
                TitleKind::Show => "TVDB needs a tvdb id or an imdb id for a show".to_string(),
                TitleKind::Movie => "TVDB needs an imdb id for a movie".to_string(),
            })
        };
        match ids.kind {
            TitleKind::Show => {
                let id = match (ids.tvdb, ids.imdb.as_deref()) {
                    (Some(id), _) => id,
                    (None, Some(imdb)) => match self.remote(imdb).await?.and_then(|r| r.series) {
                        Some(series) => series.id,
                        None => return Ok(None),
                    },
                    (None, None) => return Err(needs_imdb()),
                };
                let series: Option<RawSeries> = self
                    .get(&format!("/series/{id}/extended?meta=episodes&short=true"))
                    .await?;
                Ok(series.map(|s| Found {
                    provider_id: s.id.to_string(),
                    title: s.name.unwrap_or_default(),
                    year: s
                        .year
                        .as_deref()
                        .and_then(|y| y.parse().ok())
                        .or_else(|| year_of(s.first_aired.as_deref())),
                    seasons: seasons_from_episodes(
                        s.episodes
                            .into_iter()
                            .filter_map(|e| Some((e.season_number?, e.aired))),
                    ),
                }))
            }
            TitleKind::Movie => {
                let imdb = ids.imdb.as_deref().ok_or_else(needs_imdb)?;
                let Some(movie) = self.remote(imdb).await?.and_then(|r| r.movie) else {
                    return Ok(None);
                };
                let found: Option<RawMovie> = self.get(&format!("/movies/{}", movie.id)).await?;
                Ok(found.map(|m| Found {
                    provider_id: m.id.to_string(),
                    title: m.name.unwrap_or_default(),
                    year: m.year.as_deref().and_then(|y| y.parse().ok()),
                    seasons: Vec::new(),
                }))
            }
        }
    }
}
