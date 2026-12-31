//! The records of the shows TMDB has none of. Such a show goes by a number that says where its
//! record is ([`Source`]), and every path asked of TMDB with it is answered from there, in TMDB's
//! shape. So the pages, the search, the imports and the subtitles read it as any other show.

use super::MetadataError;
use serde_json::{Value, json};
use singularr_connector_metadata::{standin::Show, tvdb::Tvdb, tvmaze::Tvmaze};
use singularr_sdk::numbers::Source;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// How long a show read once answers for its other seasons, and how many are held.
const HELD: Duration = Duration::from_secs(600);
const SHOWS: usize = 24;

/// When a source was asked for a show, and what it answered.
type Held = (Instant, Option<Arc<Show>>);

pub(super) struct Standins {
    tvdb: Arc<Tvdb>,
    tvmaze: Arc<Tvmaze>,
    held: Mutex<HashMap<Source, Held>>,
}

/// What a path asks of a show.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Title,
    Season(i32),
    /// The ids an episode has elsewhere.
    Episode(i32, i32),
    Other,
}

/// The show a path asks for, and what of it. `None`: no show's path.
fn asked(path: &str) -> Option<(i64, Asked)> {
    let mut parts = path.split('?').next()?.strip_prefix("/tv/")?.split('/');
    let number = parts.next()?.parse().ok()?;
    let rest: Vec<&str> = parts.collect();
    let num = |s: &str| s.parse::<i32>().ok();
    Some((
        number,
        match rest.as_slice() {
            [] => Asked::Title,
            ["season", n] => num(n).map_or(Asked::Other, Asked::Season),
            ["season", n, "episode", e, "external_ids"] => match (num(n), num(e)) {
                (Some(n), Some(e)) => Asked::Episode(n, e),
                _ => Asked::Other,
            },
            _ => Asked::Other,
        },
    ))
}

impl Standins {
    pub(super) fn new(tvdb: Arc<Tvdb>, tvmaze: Arc<Tvmaze>) -> Self {
        Standins {
            tvdb,
            tvmaze,
            held: Mutex::default(),
        }
    }

    /// A show by its number at the source. TMDB is none here.
    pub(super) async fn show(&self, source: Source) -> Result<Option<Arc<Show>>, MetadataError> {
        let now = Instant::now();
        if let Some((at, show)) = self.held.lock().await.get(&source)
            && now - *at < HELD
        {
            return Ok(show.clone());
        }
        let show = match source {
            Source::Tvdb(id) => self.tvdb.show(id).await?,
            Source::Tvmaze(id) => self.tvmaze.show(id).await?,
            Source::Tmdb(_) => None,
        }
        .map(Arc::new);
        let mut held = self.held.lock().await;
        if held.len() >= SHOWS {
            held.retain(|_, (at, _)| now - *at < HELD);
        }
        if held.len() < SHOWS {
            held.insert(source, (now, show.clone()));
        }
        Ok(show)
    }

    /// TVmaze's number of a show.
    pub(super) async fn at_tvmaze(
        &self,
        tvdb: Option<i64>,
        imdb: Option<&str>,
    ) -> Result<Option<i64>, MetadataError> {
        self.tvmaze.number(tvdb, imdb).await
    }

    /// The answer to a path of TMDB's for a show that is not there. `None`: the path is TMDB's.
    pub(super) async fn answer(&self, path: &str) -> Option<Result<Option<Value>, MetadataError>> {
        let (number, asked) = asked(path)?;
        let source = Source::of(number);
        if matches!(source, Source::Tmdb(_)) {
            return None;
        }
        Some(self.show(source).await.map(|show| {
            let show = show?;
            let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
            match asked {
                Asked::Title => Some(show.title(number, &today)),
                Asked::Season(n) => show.season_record(number, n),
                Asked::Episode(n, e) => {
                    let season = show.season_record(number, n)?;
                    let of = |v: &&Value| v["episode_number"] == e;
                    let id = season["episodes"].as_array()?.iter().find(of)?["id"].as_i64()?;
                    let tvdb = match Source::of(id) {
                        Source::Tvdb(id) => Some(id),
                        _ => None,
                    };
                    Some(json!({"id": id, "tvdb_id": tvdb}))
                }
                // Another name, a picture or a person: nothing here.
                Asked::Other => None,
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_says_which_show_and_what_of_it() {
        assert_eq!(
            asked("/tv/1396?append_to_response=credits"),
            Some((1396, Asked::Title))
        );
        assert_eq!(asked("/tv/1396/season/2"), Some((1396, Asked::Season(2))));
        assert_eq!(
            asked("/tv/1396/season/2/episode/5/external_ids"),
            Some((1396, Asked::Episode(2, 5)))
        );
        assert_eq!(
            asked("/tv/1396/alternative_titles"),
            Some((1396, Asked::Other))
        );
        for other in ["/movie/603", "/tv/popular?page=1", "/tv/on_the_air"] {
            assert_eq!(asked(other), None, "{other}");
        }
    }
}
