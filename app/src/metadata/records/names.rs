//! The names a title is released under, as TMDB has them, and the other titles of each name
//! ([`Known`]): what tells `Shogun.2024.S01E01` from the show of 1980, and knows `Redemption`
//! as another name of `Hummingbird`. Asked in English, whatever the installation's language:
//! release names are.

use super::{RECORD_TTL, Records, arr, int, text, year};
use crate::catalog::model::TitleKind;
use crate::core::error::{AppError, AppResult};
use crate::core::outbound::encode_component;
use crate::metadata::record::Dates;
use serde_json::Value;
use singularr_core::decision::{Known, Name, Namesake, bare_title, title_key};

/// How long a title's names and namesakes are kept, in days.
const NAMES_TTL: i64 = 14;
/// The other names read of one title.
const NAMES: usize = 80;
/// The names whose other titles one search asks for.
const ASKED: usize = 4;
/// The titles of a year whose other names are read to find one name.
const OTHERS: usize = 4;

/// What release names call a country: `The.Office.US`, `Ghosts.UK`.
fn country(code: &str) -> Vec<&str> {
    match code {
        "GB" => vec!["UK", "GB"],
        code => vec![code],
    }
}

fn path_of(kind: TitleKind, tmdb: i64) -> String {
    match kind {
        TitleKind::Movie => {
            format!("/movie/{tmdb}?append_to_response=alternative_titles,release_dates")
        }
        TitleKind::Show => format!("/tv/{tmdb}?append_to_response=alternative_titles"),
    }
}

fn search_path(kind: TitleKind, name: &str) -> String {
    let of = match kind {
        TitleKind::Movie => "movie",
        TitleKind::Show => "tv",
    };
    let q = encode_component(name);
    format!("/search/{of}?query={q}&include_adult=false&page=1")
}

fn date_of(kind: TitleKind) -> &'static str {
    match kind {
        TitleKind::Movie => "release_date",
        TitleKind::Show => "first_air_date",
    }
}

/// A title's name and the one it was first released under.
fn names_of(kind: TitleKind, v: &Value) -> [Option<String>; 2] {
    match kind {
        TitleKind::Movie => [text(v, "title"), text(v, "original_title")],
        TitleKind::Show => [text(v, "name"), text(v, "original_name")],
    }
}

/// The titles of a search that go by `name`, without the title itself, each with the countries
/// it comes from.
fn same_name(
    kind: TitleKind,
    tmdb: i64,
    name: &str,
    answer: &Value,
) -> Vec<(Namesake, Vec<String>)> {
    let key = title_key(name);
    arr(answer, "results")
        .iter()
        .filter(|v| int(v, "id") != Some(tmdb))
        .filter(|v| {
            let mut names = names_of(kind, v).into_iter().flatten();
            names.any(|n| title_key(&n) == key)
        })
        .map(|v| {
            let of = Namesake {
                year: year(text(v, date_of(kind)).as_deref()),
                votes: int(v, "vote_count").unwrap_or(0),
            };
            let from = arr(v, "origin_country").iter();
            let from = from.filter_map(Value::as_str).map(str::to_string);
            (of, from.collect())
        })
        .collect()
}

/// The years of a movie's first releases beside its own: a festival's the year before.
fn years_of(body: &Value, own: Option<i32>) -> Vec<i32> {
    let Some(own) = own else {
        return Vec::new();
    };
    let lists = body
        .get("release_dates")
        .map_or(&[][..], |r| arr(r, "results"));
    let mut years: Vec<i32> = lists
        .iter()
        .flat_map(|r| arr(r, "release_dates"))
        // Premieres, cinemas and digital releases: a disc comes later.
        .filter(|d| int(d, "type").is_some_and(|t| (1..=4).contains(&t)))
        .filter_map(|d| year(text(d, "release_date").as_deref()))
        // A later showing of an old movie names no release of it.
        .filter(|y| *y != own && (own - 2..=own + 1).contains(y))
        .collect();
    years.sort_unstable();
    years.dedup();
    years
}

/// A title's names, its own first: `title` as the catalog has it, then TMDB's. `same`: the
/// titles that go by TMDB's name for it.
fn known(
    kind: TitleKind,
    title: &str,
    own_year: Option<i32>,
    body: &Value,
    same: Option<&[(Namesake, Vec<String>)]>,
) -> Known {
    let mut names: Vec<Name> = Vec::new();
    let mut put = |title: &str, namesakes: Option<Vec<Namesake>>| {
        let key = title_key(title);
        if key.is_empty() {
            return;
        }
        if let Some(n) = names.iter_mut().find(|n| title_key(&n.title) == key) {
            n.namesakes = n.namesakes.take().or(namesakes);
        } else if names.len() < NAMES {
            names.push(Name {
                title: title.to_string(),
                namesakes,
            });
        }
    };
    put(bare_title(title).0, None);
    let [name, original] = names_of(kind, body);
    if let Some(name) = &name {
        put(name, same.map(|s| s.iter().map(|(n, _)| *n).collect()));
        // With its country only the others from there share the name.
        for code in arr(body, "origin_country").iter().filter_map(Value::as_str) {
            if kind == TitleKind::Movie {
                break;
            }
            let there = same.map(|s| {
                let of = s.iter().filter(|(_, from)| from.iter().any(|c| c == code));
                of.map(|(n, _)| *n).collect::<Vec<_>>()
            });
            for word in country(code) {
                put(&format!("{name} {word}"), there.clone());
            }
        }
    }
    if let Some(original) = &original {
        put(original, None);
    }
    let list = body.get("alternative_titles").unwrap_or(&Value::Null);
    for v in arr(list, "titles").iter().chain(arr(list, "results")) {
        if let Some(name) = text(v, "title") {
            put(&name, None);
        }
    }
    Known {
        names,
        years: years_of(body, own_year),
        votes: int(body, "vote_count").unwrap_or(0),
    }
}

/// A title that goes by a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Called {
    pub tmdb: i64,
    pub title: String,
    pub year: Option<i32>,
}

/// The titles of a search whose name or first name has this key: of the year, else of a year
/// beside it.
fn called(kind: TitleKind, key: &str, own_year: Option<i32>, answer: &Value) -> Vec<Called> {
    let all: Vec<Called> = arr(answer, "results")
        .iter()
        .filter_map(|v| {
            let names = names_of(kind, v);
            if !names.iter().flatten().any(|n| title_key(n) == key) {
                return None;
            }
            let title = names.into_iter().flatten().next()?;
            Some(Called {
                tmdb: int(v, "id")?,
                title,
                year: year(text(v, date_of(kind)).as_deref()),
            })
        })
        .collect();
    let Some(own) = own_year else {
        return all;
    };
    let off = |by: i32| -> Vec<Called> {
        let of = |c: &&Called| c.year.is_some_and(|y| (y - own).abs() == by);
        all.iter().filter(of).cloned().collect()
    };
    Some(off(0))
        .filter(|same| !same.is_empty())
        .unwrap_or_else(|| off(1))
}

impl Records<'_> {
    /// The titles TMDB has under a name: under its own or its first name, else, with a year, under
    /// any other name of a title of that year.
    pub async fn called(
        &self,
        kind: TitleKind,
        name: &str,
        own_year: Option<i32>,
    ) -> AppResult<Vec<Called>> {
        let key = title_key(name);
        let path = search_path(kind, name);
        let answer = self.kept(&path, NAMES_TTL).await?.unwrap_or_default();
        let found = called(kind, &key, own_year, &answer);
        let Some(own) = own_year.filter(|_| found.is_empty()) else {
            return Ok(found);
        };
        let of = match kind {
            TitleKind::Movie => "year",
            TitleKind::Show => "first_air_date_year",
        };
        let path = format!("{path}&{of}={own}");
        let answer = self.kept(&path, NAMES_TTL).await?.unwrap_or_default();
        let mut found = called(kind, &key, own_year, &answer);
        if !found.is_empty() {
            return Ok(found);
        }
        for v in arr(&answer, "results").iter().take(OTHERS) {
            let at = year(text(v, date_of(kind)).as_deref());
            let (Some(tmdb), Some(title)) =
                (int(v, "id"), names_of(kind, v).into_iter().flatten().next())
            else {
                continue;
            };
            if at != own_year {
                continue;
            }
            let names = self.names(kind, tmdb, &title, at).await;
            if names.is_some_and(|k| k.names.iter().any(|n| title_key(&n.title) == key)) {
                found.push(Called {
                    tmdb,
                    title,
                    year: at,
                });
            }
        }
        Ok(found)
    }

    /// What TMDB knows of a title's names. None when it did not answer: names are then compared
    /// with the catalog's title alone.
    pub async fn names(
        &self,
        kind: TitleKind,
        tmdb: i64,
        title: &str,
        own_year: Option<i32>,
    ) -> Option<Known> {
        let body = self.asked(&path_of(kind, tmdb)).await?;
        let [name, _] = names_of(kind, &body);
        let same = match &name {
            Some(name) => self.same_name(kind, tmdb, name).await,
            None => None,
        };
        Some(known(kind, title, own_year, &body, same.as_deref()))
    }

    /// The other titles of the names a search came upon (`Identity::asks`).
    pub async fn ask_names(&self, kind: TitleKind, tmdb: i64, known: &mut Known, asks: &[String]) {
        for name in asks.iter().take(ASKED) {
            let Some(same) = self.same_name(kind, tmdb, name).await else {
                continue;
            };
            if let Some(n) = known.names.iter_mut().find(|n| n.title == *name) {
                n.namesakes = Some(same.into_iter().map(|(of, _)| of).collect());
            }
        }
    }

    /// [`Records::names`] without who shares them, from one request: enough to find releases by.
    pub async fn names_alone(
        &self,
        kind: TitleKind,
        tmdb: i64,
        title: &str,
        own_year: Option<i32>,
    ) -> Option<Known> {
        let body = self.asked(&path_of(kind, tmdb)).await?;
        Some(known(kind, title, own_year, &body, None))
    }

    /// When a movie comes out, from the answer its names are read from: one request for both.
    pub async fn movie_dates(&self, tmdb: i64) -> AppResult<Dates> {
        let path = path_of(TitleKind::Movie, tmdb);
        let body = self.kept(&path, RECORD_TTL).await?;
        let body = body.ok_or_else(|| {
            AppError::not_found(format!("TMDB has no {} {tmdb}.", TitleKind::Movie.as_str()))
        })?;
        Ok(super::movie_dates(&body, &self.region).1)
    }

    async fn same_name(
        &self,
        kind: TitleKind,
        tmdb: i64,
        name: &str,
    ) -> Option<Vec<(Namesake, Vec<String>)>> {
        let answer = self.asked(&search_path(kind, name)).await?;
        Some(same_name(kind, tmdb, name, &answer))
    }

    async fn asked(&self, path: &str) -> Option<Value> {
        match self.kept(path, NAMES_TTL).await {
            Ok(body) => body,
            Err(e) => {
                tracing::debug!(path, error = %e, "a title's names could not be read");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_shows_names_carry_who_shares_them() {
        let body = json!({"id": 1, "name": "Ghost House", "original_name": "Geisterhaus",
            "origin_country": ["GB"], "first_air_date": "2019-04-15", "vote_count": 300,
            "alternative_titles": {"results": [{"iso_3166_1": "DE", "title": "Geister"}]}});
        let answer = json!({"results": [
            {"id": 1, "name": "Ghost House", "vote_count": 300},
            {"id": 2, "name": "Ghost  House", "first_air_date": "2021-10-07", "vote_count": 540,
             "origin_country": ["US"]},
            {"id": 3, "name": "The Ghost House Club", "vote_count": 9}]});
        let same = same_name(TitleKind::Show, 1, "Ghost House", &answer);
        let us = Namesake {
            year: Some(2021),
            votes: 540,
        };
        assert_eq!(same, [(us, vec!["US".to_string()])]);
        let k = known(
            TitleKind::Show,
            "Ghost House (2019)",
            Some(2019),
            &body,
            Some(&same),
        );
        let of = |name: &str| {
            let n = k.names.iter().find(|n| n.title == name);
            n.map(|n| n.namesakes.clone())
        };
        assert_eq!(of("Ghost House"), Some(Some(vec![us])));
        // No other show of the name comes from there.
        assert_eq!(of("Ghost House UK"), Some(Some(Vec::new())));
        assert_eq!(of("Geister"), Some(None));
        assert_eq!(k.votes, 300);
        assert_eq!(k.names[0].title, "Ghost House");
    }

    #[test]
    fn a_name_and_its_year_find_a_title() {
        let answer = json!({"results": [
            {"id": 1, "title": "The Orbit", "release_date": "2019-03-01"},
            {"id": 2, "title": "Orbit", "release_date": "2004-03-01"},
            {"id": 3, "title": "Another", "original_title": "Orbit", "release_date": "2020-03-01"},
            {"id": 4, "title": "Orbit Two", "release_date": "2019-03-01"}]});
        let of = |year| -> Vec<i64> {
            let found = called(TitleKind::Movie, &title_key("Orbit"), year, &answer);
            found.iter().map(|c| c.tmdb).collect()
        };
        assert_eq!(of(Some(2019)), [1]);
        assert_eq!(of(Some(2003)), [2]);
        assert_eq!(of(Some(2021)), [3]);
        assert_eq!(of(Some(2010)), [0; 0]);
        assert_eq!(of(None), [1, 2, 3]);
    }

    #[test]
    fn a_movies_first_showings_give_its_years() {
        let at = |date: &str, of: i64| json!({"release_date": date, "type": of});
        let body = json!({"release_dates": {"results": [
            {"iso_3166_1": "CA", "release_dates": [at("2011-09-15T00:00:00.000Z", 1)]},
            {"iso_3166_1": "US", "release_dates": [at("2013-05-02T00:00:00.000Z", 3),
                                                   at("2014-01-02T00:00:00.000Z", 5)]},
            {"iso_3166_1": "GB", "release_dates": [at("2024-06-01T00:00:00.000Z", 3)]}]}});
        assert_eq!(years_of(&body, Some(2013)), [2011]);
        assert_eq!(years_of(&body, None), [0; 0]);
    }
}
