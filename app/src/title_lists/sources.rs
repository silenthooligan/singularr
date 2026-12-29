//! Where titles come from: the missing parts of a library's collections, the lists TMDB keeps, and
//! public lists on the internet ([`singularr_sdk::title_lists`]).
use crate::catalog::model::TitleKind;
use crate::core::error::{AppError, AppResult};
use crate::core::outbound::{OutRequest, Outbound};
use crate::metadata::records::{ListKey, collection_path};
use crate::workflows::Runtime;
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use singularr_sdk::title_lists as public;

/// The parts of a collection the library has a movie of.
pub const COLLECTIONS: &str = "collections";
/// Pages read of a list of TMDB, 20 titles each.
const PAGES: u32 = 3;
/// Titles kept of one list.
const MOST: usize = 20_000;
/// Collections read at once.
const AT_ONCE: usize = 4;
const RECORD_DAYS: i64 = 7;
const LIST_DAYS: i64 = 1;

/// One list as it is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source<'a> {
    Collections,
    Tmdb(ListKey),
    Public(&'a str),
}

/// One title of a list.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub tmdb: i64,
    pub title: String,
    pub year: Option<i32>,
    pub rating: Option<f64>,
    pub votes: Option<i64>,
}

/// A list as its owner names it, in the form it is saved in. None: no list for this kind.
pub fn known(given: &str, kind: TitleKind) -> Option<String> {
    let given = given.trim();
    if given == COLLECTIONS {
        return (kind == TitleKind::Movie).then(|| COLLECTIONS.to_string());
    }
    if let Some(list) = ListKey::parse(given) {
        return list.kind().is_none_or(|of| of == kind).then(|| list.key());
    }
    let address = public::address(given)?;
    // The popular movies hold no shows.
    (kind == TitleKind::Movie || !address.contains(public::STEVENLU_HOST)).then_some(address)
}

pub fn of(saved: &str) -> Source<'_> {
    if saved == COLLECTIONS {
        Source::Collections
    } else {
        ListKey::parse(saved).map_or(Source::Public(saved), Source::Tmdb)
    }
}

/// What the list is called.
pub async fn name(s: &impl Runtime, saved: &str) -> String {
    match of(saved) {
        Source::Collections => "Missing parts of collections".into(),
        Source::Tmdb(list) => match s.metadata().records(s.pool()).list_title(list).await {
            Ok(name) => name,
            Err(_) => list.key(),
        },
        Source::Public(address) => {
            let parts: Vec<&str> = address.split('/').skip(2).collect();
            match parts.as_slice() {
                [public::MDBLIST_HOST, _, person, list, ..] => format!("{list} by {person}"),
                [_, file] => format!(
                    "Popular movies{}",
                    match file.trim_end_matches(".json").split_once('-') {
                        Some((_, "imdb-min5")) => ", IMDb 5 and up",
                        Some((_, "metacritic-min50")) => ", Metacritic 50 and up",
                        Some((_, "rottentomatoes-min50")) => ", Rotten Tomatoes 50 and up",
                        _ => "",
                    }
                ),
                _ => address.to_string(),
            }
        }
    }
}

/// Read a list whole, in its order, each title once.
pub async fn read(
    s: &impl Runtime,
    library: &str,
    kind: TitleKind,
    saved: &str,
) -> AppResult<Vec<Entry>> {
    let mut entries = match of(saved) {
        Source::Collections => collections(s, library).await?,
        Source::Tmdb(list) => tmdb(s, list, kind).await?,
        Source::Public(address) => fetched(&s.metadata().lists, address, kind).await?,
    };
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| e.tmdb > 0 && !e.title.trim().is_empty() && seen.insert(e.tmdb));
    entries.truncate(MOST);
    Ok(entries)
}

#[derive(Deserialize)]
struct RawTitle {
    id: i64,
    #[serde(alias = "name")]
    title: Option<String>,
    #[serde(alias = "first_air_date")]
    release_date: Option<String>,
    vote_average: Option<f64>,
    vote_count: Option<i64>,
    #[serde(default)]
    adult: bool,
}

impl RawTitle {
    fn released(&self) -> Option<NaiveDate> {
        self.release_date.as_deref()?.parse().ok()
    }

    fn entry(self) -> Entry {
        let year = singularr_sdk::metadata::year_of(self.release_date.as_deref());
        Entry {
            tmdb: self.id,
            title: self.title.unwrap_or_default(),
            year,
            // No votes, no rating.
            rating: self.vote_average.filter(|_| self.vote_count != Some(0)),
            votes: self.vote_count,
        }
    }
}

async fn tmdb(s: &impl Runtime, list: ListKey, kind: TitleKind) -> AppResult<Vec<Entry>> {
    let records = s.metadata().records(s.pool());
    let mut out = Vec::new();
    for page in 1..=PAGES {
        let answer = records
            .cached(&list.path(page, &records.region), LIST_DAYS)
            .await?
            .unwrap_or_default();
        let last = answer["total_pages"].as_i64().unwrap_or(1) <= i64::from(page);
        let titles = answer["results"].as_array().cloned().unwrap_or_default();
        for title in titles {
            let of = match title["media_type"].as_str() {
                Some("movie") => Some(TitleKind::Movie),
                Some("tv") => Some(TitleKind::Show),
                Some(_) => None,
                None => list.kind(),
            };
            if of == Some(kind)
                && let Ok(raw) = serde_json::from_value::<RawTitle>(title)
                && !raw.adult
            {
                out.push(raw.entry());
            }
        }
        if last {
            break;
        }
    }
    Ok(out)
}

/// The released parts of the collections of the movies this library holds or looks for.
async fn collections(s: &impl Runtime, library: &str) -> AppResult<Vec<Entry>> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT t.collection_tmdb_id FROM titles t
         WHERE t.kind='movie' AND t.collection_tmdb_id IS NOT NULL
           AND (EXISTS (SELECT FROM copies c JOIN defined_plex_sections p
                          ON p.library=c.library_id AND p.source=c.engine
                         WHERE c.title_id=t.id AND p.id=$1)
             OR EXISTS (SELECT FROM native_monitoring m WHERE m.library_id=$1 AND m.kind='movie'
                          AND m.tmdb_id=t.tmdb_id AND m.monitored))
         ORDER BY 1",
    )
    .bind(library)
    .fetch_all(s.pool())
    .await?;
    let records = s.metadata().records(s.pool());
    let paths: Vec<String> = ids.iter().map(|id| collection_path(*id)).collect();
    let (today, mut out, mut unread) = (Utc::now().date_naive(), Vec::new(), 0_usize);
    for some in paths.chunks(AT_ONCE) {
        let mut asked = Vec::with_capacity(AT_ONCE);
        for path in some {
            asked.push(records.cached(path, RECORD_DAYS));
        }
        for answer in futures::future::join_all(asked).await {
            let Ok(answer) = answer else {
                unread += 1;
                continue;
            };
            let parts = answer.unwrap_or_default()["parts"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            out.extend(
                parts
                    .into_iter()
                    .filter_map(|p| serde_json::from_value::<RawTitle>(p).ok())
                    .filter(|p| !p.adult && p.released().is_some_and(|at| at <= today))
                    .map(RawTitle::entry),
            );
        }
    }
    // What was read is kept for a week, so the next try asks for the rest alone.
    if unread > 0 {
        return Err(AppError::Upstream(format!(
            "TMDB did not answer for {unread} of {} collections",
            ids.len()
        )));
    }
    Ok(out)
}

async fn fetched(out: &Outbound, address: &str, kind: TitleKind) -> AppResult<Vec<Entry>> {
    let unread = |why: &str| AppError::Upstream(why.to_string());
    let answer = out
        .send(OutRequest::get(address).header("accept", "application/json"))
        .await
        .map_err(|e| unread(&e.to_string()))?;
    if !answer.ok() {
        return Err(unread(&format!("HTTP {}", answer.status)));
    }
    parse(&answer.body, kind).ok_or_else(|| unread("Not a list of titles"))
}

/// The titles of a public list's file: StevenLu's, or MDBList's.
fn parse(body: &[u8], kind: TitleKind) -> Option<Vec<Entry>> {
    #[derive(Deserialize)]
    struct Listed {
        /// MDBList: the TMDB id.
        id: Option<i64>,
        tmdb_id: Option<i64>,
        title: Option<String>,
        release_year: Option<i32>,
        mediatype: Option<String>,
        #[serde(default)]
        adult: Option<i64>,
    }
    let rows: Vec<serde_json::Value> = serde_json::from_slice(body).ok()?;
    let given = rows.len();
    let read: Vec<Listed> = rows
        .into_iter()
        .filter_map(|r| serde_json::from_value(r).ok())
        .collect();
    if given > 0 && read.is_empty() {
        return None;
    }
    Some(
        read.into_iter()
            .filter(|r| r.adult.unwrap_or(0) == 0)
            .filter(|r| match r.mediatype.as_deref() {
                Some("movie") | None => kind == TitleKind::Movie,
                Some("show") => kind == TitleKind::Show,
                Some(_) => false,
            })
            .filter_map(|r| {
                Some(Entry {
                    tmdb: r.tmdb_id.or(r.id)?,
                    title: r.title?,
                    year: r.release_year.filter(|y| *y > 1800),
                    rating: None,
                    votes: None,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_known_by_its_name_and_kind() {
        let movie = |given: &str| known(given, TitleKind::Movie);
        let show = |given: &str| known(given, TitleKind::Show);
        assert_eq!(movie("collections").as_deref(), Some("collections"));
        assert_eq!(show("collections"), None);
        assert_eq!(movie(" Popular-Movies ").as_deref(), Some("popular-movies"));
        assert_eq!(show("popular-movies"), None);
        assert_eq!(show("trending").as_deref(), Some("trending"));
        assert_eq!(show("genre-show-18").as_deref(), Some("genre-show-18"));
        let list = "https://mdblist.com/lists/someone/week/json";
        assert_eq!(
            show("mdblist.com/lists/someone/week").as_deref(),
            Some(list)
        );
        assert_eq!(of(list), Source::Public(list));
        let popular = "https://popular-movies-data.stevenlu.com/movies.json";
        assert_eq!(movie(popular).as_deref(), Some(popular));
        assert_eq!(show(popular), None);
        assert_eq!(movie("https://example.com/list.json"), None);
        assert_eq!(of("on-the-air"), Source::Tmdb(ListKey::OnTheAir));
    }

    #[test]
    fn both_kinds_of_public_file_are_read() {
        let steven = br#"[{"title":"First","tmdb_id":11,"imdb_id":"tt1","poster_url":"x","genres":["Drama"]},
            {"title":"No id","tmdb_id":null,"imdb_id":"tt2"}]"#;
        let read = parse(steven, TitleKind::Movie).unwrap();
        assert_eq!(
            (read.len(), read[0].tmdb, read[0].title.as_str()),
            (1, 11, "First")
        );
        let mdb = br#"[{"id":21,"rank":1,"adult":0,"title":"A film","tvdbid":null,"imdb_id":"tt3","mediatype":"movie","release_year":2024},
            {"id":22,"rank":2,"adult":0,"title":"A show","tvdbid":9,"imdb_id":"tt4","mediatype":"show","release_year":2023},
            {"id":23,"rank":3,"adult":1,"title":"Neither","mediatype":"movie","release_year":2020}]"#;
        let ids = |kind| {
            parse(mdb, kind)
                .unwrap()
                .iter()
                .map(|e| (e.tmdb, e.year))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(TitleKind::Movie), [(21, Some(2024))]);
        assert_eq!(ids(TitleKind::Show), [(22, Some(2023))]);
        assert_eq!(parse(b"[]", TitleKind::Movie), Some(Vec::new()));
        assert_eq!(parse(br#"{"error":"private"}"#, TitleKind::Movie), None);
        assert_eq!(parse(b"<html>", TitleKind::Movie), None);
        assert_eq!(parse(br#"["a","b"]"#, TitleKind::Movie), None);
    }
}
