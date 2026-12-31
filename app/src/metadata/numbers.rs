//! Which record a title has at TMDB, asked by its other ids, and what stands in for it when TMDB
//! has none that fits.
//!
//! A number is taken only when its record proves it: it names one of the title's own ids (IMDb's or
//! TVDB's), and for a show it lists the seasons the title has. TMDB counts some shows another way
//! (two shows where TVDB has two seasons of one) and links a few to another show, so neither an id
//! nor a name is enough by itself. A show without such a record is read from TVDB, else TVmaze.

use super::service::ProviderSet;
use super::{MetadataError, TitleIds};
use crate::catalog::model::TitleKind;
use serde_json::Value;
use singularr_connector_metadata::standin::Show;
use singularr_core::decision::title_key;
use singularr_sdk::numbers::Source;
use std::collections::{BTreeMap, BTreeSet};

/// What is known of a title without TMDB.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Known {
    pub show: bool,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
    pub title: String,
    pub year: Option<i32>,
    /// The regular seasons there are files of, with how many episodes. Empty: none, or not known. A
    /// season only announced is not named: TMDB may list it later than TVDB.
    pub seasons: BTreeMap<i32, usize>,
}

/// The number a title goes by, and what found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settled {
    pub number: i64,
    pub by: &'static str,
}

/// TMDB's own word, or that it is not asked here.
fn unasked<T>(e: Result<Option<T>, MetadataError>) -> Result<Option<T>, MetadataError> {
    match e {
        Err(MetadataError::Unsupported(_)) => Ok(None),
        other => other,
    }
}

/// A record names one of the title's own ids. An IMDb id that differs outweighs a TVDB id that is
/// the same: TMDB's links to TVDB are the ones that go wrong.
fn is(known: &Known, raw: &Value) -> bool {
    let ids = &raw["external_ids"];
    let imdb = ids["imdb_id"].as_str().or_else(|| raw["imdb_id"].as_str());
    match (known.imdb.as_deref(), imdb.filter(|s| !s.is_empty())) {
        (Some(ours), Some(theirs)) => ours == theirs,
        _ => known.tvdb.is_some() && ids["tvdb_id"].as_i64() == known.tvdb,
    }
}

/// The regular seasons of a record that have episodes.
fn listed(raw: &Value) -> BTreeMap<i32, usize> {
    raw["seasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let n = i32::try_from(s["season_number"].as_i64()?).ok()?;
            let count = usize::try_from(s["episode_count"].as_i64()?).ok()?;
            (n > 0 && count > 0).then_some((n, count))
        })
        .collect()
}

/// Every season the title has is there.
fn covers(known: &Known, seasons: &BTreeMap<i32, usize>) -> bool {
    let ours: BTreeSet<i32> = known
        .seasons
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|(n, _)| *n)
        .collect();
    !seasons.is_empty() && ours.iter().all(|n| seasons.contains_key(n))
}

/// The record of the same name, the same year and the same seasons, where no id says anything.
fn called(known: &Known, raw: &Value) -> bool {
    let name = raw["name"].as_str().or_else(|| raw["title"].as_str());
    let day = raw["first_air_date"]
        .as_str()
        .or_else(|| raw["release_date"].as_str());
    let year = day.and_then(|d| d.get(..4)?.parse::<i32>().ok());
    let imdb = raw["external_ids"]["imdb_id"]
        .as_str()
        .filter(|s| !s.is_empty());
    let seasons = listed(raw);
    let within = |(n, count): (&i32, &usize)| seasons.get(n).is_some_and(|all| all >= count);
    !known.title.is_empty()
        && name.is_some_and(|n| title_key(n) == title_key(&known.title))
        && known.year.is_some()
        && year == known.year
        // The title's IMDb id was asked and found nothing: a record with one is another title's.
        && (known.imdb.is_none() || imdb.is_none())
        && (!known.show || (!known.seasons.is_empty() && known.seasons.iter().all(within)))
}

fn fits(known: &Known, raw: &Value) -> bool {
    !known.show || covers(known, &listed(raw))
}

/// Whether the record a title goes by is still its own: what a wrong number, an emptied record or
/// a missing season says no to. `None`: TMDB has no such record.
pub fn holds(known: &Known, raw: Option<&Value>) -> bool {
    raw.is_some_and(|raw| {
        let ids = &raw["external_ids"];
        let silent = ids["imdb_id"].as_str().is_none_or(str::is_empty)
            && ids["tvdb_id"].as_i64().is_none_or(|n| n <= 0);
        (silent || is(known, raw)) && fits(known, raw)
    })
}

fn of_show(known: &Known, show: &Show) -> bool {
    let mut seasons = BTreeMap::new();
    for e in show.episodes.iter().filter(|e| e.season > 0) {
        *seasons.entry(e.season).or_insert(0) += 1;
    }
    covers(known, &seasons)
}

/// The number a title goes by. `Ok(None)`: no source has a record that proves to be its own.
pub async fn identify(set: &ProviderSet, known: &Known) -> Result<Option<Settled>, MetadataError> {
    let kind = if known.show {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    let read = async |id: i64| {
        let word = if known.show { "tv" } else { "movie" };
        let path = format!("/{word}/{id}?append_to_response=external_ids");
        unasked(set.tmdb.get_json(&path).await)
    };
    let ids = |tvdb: Option<i64>, imdb: Option<String>| TitleIds {
        kind,
        tmdb: None,
        tvdb,
        imdb,
    };
    let mut asks = Vec::new();
    if let Some(imdb) = known.imdb.clone() {
        asks.push(("imdb", ids(None, Some(imdb))));
    }
    if known.show && known.tvdb.is_some() {
        asks.push(("tvdb", ids(known.tvdb, None)));
    }
    let mut seen = BTreeSet::new();
    for (by, ids) in asks {
        let Some(id) = unasked(set.tmdb.resolve(&ids).await)?.filter(|id| seen.insert(*id)) else {
            continue;
        };
        if let Some(raw) = read(id).await?
            && is(known, &raw)
            && fits(known, &raw)
        {
            return Ok(Some(Settled { number: id, by }));
        }
    }
    if seen.is_empty() && !known.title.is_empty() && known.year.is_some() {
        let found = match set.tmdb.search(&known.title, 1).await {
            Ok(found) => found,
            Err(MetadataError::Unsupported(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        let mut same = Vec::new();
        for r in found.iter().filter(|r| r.kind == kind).take(5) {
            if title_key(&r.title) == title_key(&known.title)
                && let Some(raw) = read(r.tmdb_id).await?
                && called(known, &raw)
            {
                same.push(r.tmdb_id);
            }
        }
        if let [number] = same[..] {
            return Ok(Some(Settled { number, by: "name" }));
        }
    }
    if known.show {
        return stand_in(set, known).await;
    }
    Ok(None)
}

/// The show at TVDB, else at TVmaze. A source that cannot be asked is passed over; one that did
/// not answer ends it, so a show is not given a second choice for good because of a bad minute.
async fn stand_in(set: &ProviderSet, known: &Known) -> Result<Option<Settled>, MetadataError> {
    if let Some(id) = known.tvdb {
        let source = Source::Tvdb(id);
        if let Some(show) = unasked(set.tmdb.elsewhere(source).await)?
            && of_show(known, &show)
        {
            return Ok(Some(Settled {
                number: source.number(),
                by: "tvdb",
            }));
        }
    }
    let found = unasked(set.tmdb.at_tvmaze(known.tvdb, known.imdb.as_deref()).await)?;
    if let Some(id) = found {
        let source = Source::Tvmaze(id);
        if let Some(show) = set.tmdb.elsewhere(source).await?
            && of_show(known, &show)
        {
            return Ok(Some(Settled {
                number: source.number(),
                by: "tvmaze",
            }));
        }
    }
    Ok(None)
}
