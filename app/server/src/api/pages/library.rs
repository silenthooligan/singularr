//! The library tables: every movie or every show as one row of `{columns, rows}`, in three
//! queries (the titles with their lead copy and what their files are, where their downloads
//! are, the open requests), and the words a search finds the names of what a file is by.

use super::cards;
use super::labels::{self, HeldFacts, Motion};
use super::model::LibraryTable;
use crate::catalog::model::TitleKind;
use crate::catalog::store::{self as catalog_store, LibraryRow};
use crate::core::error::AppResult;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};
use singularr_core::Policy;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

/// The movie table's columns, in the order of `web/data/library-movies.json`. `media` is what
/// the title's files are ([`labels::media_profiles`]): each set of names with its count of files.
pub const MOVIE_COLUMNS: [&str; 35] = [
    "id",
    "title",
    "year",
    "poster",
    "rating",
    "imdb",
    "certification",
    "runtime",
    "genres",
    "studio",
    "collection",
    "state",
    "monitored",
    "library",
    "profile",
    "resolution",
    "source",
    "codec",
    "hdr",
    "audio",
    "group",
    "editions",
    "files",
    "size",
    "added",
    "score",
    "cutoffMet",
    "released",
    "collectionId",
    "plays",
    "rt",
    "media",
    "ratingSources",
    "nativeLibraries",
    "titleRank",
];

/// The show table's columns, in the order of `web/data/library-shows.json`. `media` is what the
/// show's episode files are, as on the movie table.
pub const SHOW_COLUMNS: [&str; 23] = [
    "id",
    "title",
    "year",
    "poster",
    "rating",
    "certification",
    "network",
    "status",
    "genres",
    "seasons",
    "episodes",
    "have",
    "nextAir",
    "library",
    "profile",
    "size",
    "added",
    "monitored",
    "state",
    "plays",
    "media",
    "ratingSources",
    "nativeLibraries",
];

fn day(at: Option<DateTime<Utc>>) -> Option<NaiveDate> {
    at.map(|a| a.date_naive())
}

/// One movie as a row of the table.
pub fn movie_row(r: &LibraryRow, motion: Motion, requested: bool, policy: &Policy) -> Vec<Value> {
    let held = HeldFacts::from_json(r.held.as_ref());
    // Held, or on its way; else not out yet, else asked for, else missing.
    let state = if r.files > 0 || motion.any() {
        labels::card_state("movie", r.files, 0, 0, motion, requested)
    } else if !r.native_libraries.is_empty() {
        "inPlex"
    } else if labels::unreleased(r.status.as_deref()) {
        "unreleased"
    } else if requested {
        "requested"
    } else {
        "missing"
    };
    let codec = r
        .probe_codec
        .as_deref()
        .and_then(labels::probe_codec)
        .or_else(|| held.video_codec.map(|c| labels::codec(c).to_string()));
    let hdr = r
        .probe_hdr
        .as_deref()
        .and_then(labels::probe_hdr)
        .or_else(|| labels::hdr(&held.hdr));
    let audio = r
        .probe_audio
        .as_deref()
        .and_then(|a| labels::probe_audio(a, r.probe_channels.as_deref()))
        .or_else(|| labels::release_audio(&held));
    let cutoff_met = r.score.and_then(|score| {
        let lane = policy.lane(r.lane.as_deref()?)?;
        Some(score >= lane.cutoff_score)
    });
    let added = r.server_added.or(r.copy_added).or(r.engine_added);
    vec![
        json!(labels::title_id("movie", r.tmdb_id)),
        json!(r.title),
        json!(r.year),
        json!(labels::poster(r.poster_url.as_deref())),
        json!(r.rating),
        json!(r.imdb_rating),
        json!(r.certification),
        json!(r.runtime_minutes),
        json!(r.genres),
        json!(r.studio),
        json!(r.collection),
        json!(state),
        json!(r.monitored),
        json!(r.library),
        json!(r.profile),
        json!(held.resolution.map(labels::lines)),
        json!(held.source.map(labels::source)),
        json!(codec),
        json!(hdr),
        json!(audio),
        json!(held.group),
        json!(r.editions),
        json!((r.files_known || r.files > 0).then_some(r.files)),
        json!((r.files_known || r.files > 0).then_some(r.size_bytes)),
        json!(added),
        json!(r.score),
        json!(cutoff_met),
        json!(day(r.in_cinemas.or(r.digital_release))),
        json!(r.collection_tmdb_id.map(|n| format!("collection-{n}"))),
        json!(r.plays),
        json!(r.critics),
        json!(labels::media_profiles(r.media.as_ref())),
    ]
}

/// One show as a row of the table.
pub fn show_row(r: &LibraryRow, motion: Motion, requested: bool, now: DateTime<Utc>) -> Vec<Value> {
    let episodes = r.episodes.unwrap_or(0);
    let have = r.have.unwrap_or(0);
    // Held (all or part), or on its way; else nothing aired yet, else asked for, else missing.
    let state = if have > 0 || motion.any() {
        labels::card_state("show", i64::from(have), have, episodes, motion, requested)
    } else if !r.native_libraries.is_empty() {
        "inPlex"
    } else if episodes == 0
        || r.status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("upcoming"))
    {
        "unaired"
    } else if requested {
        "requested"
    } else {
        "missing"
    };
    vec![
        json!(labels::title_id("show", r.tmdb_id)),
        json!(r.title),
        json!(r.year),
        json!(labels::poster(r.poster_url.as_deref())),
        json!(r.rating),
        json!(r.certification),
        json!(r.network),
        json!(r.status.as_deref().map(str::to_ascii_lowercase)),
        json!(r.genres),
        json!((r.files_known || r.seasons > 0).then_some(r.seasons)),
        json!(r.episodes),
        json!(r.have),
        json!(day(r.next_airing.filter(|n| *n > now))),
        json!(r.library),
        json!(r.profile),
        json!((r.files_known || r.files > 0).then_some(r.size_bytes)),
        json!(r.server_added.or(r.engine_added)),
        json!(r.monitored),
        json!(state),
        json!(r.plays),
        json!(labels::media_profiles(r.media.as_ref())),
    ]
}

// Keep the established provider sort and row id as stable ties for identical display keys.
pub(super) fn movie_sort_key(title: &str) -> Option<Vec<u8>> {
    use icu_collator::{
        Collator, CollatorBorrowed,
        options::{CollatorOptions, Strength},
    };
    use std::sync::LazyLock;
    static PREFIX: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^[^\p{L}\p{N}]*(?:(?i-u:the|a|an)[\p{Zs}\t\n\x0b\x0c\r\u{2028}\u{2029}\u{feff}]+)?[^\p{L}\p{N}]*").expect("movie title prefix")
    });
    static COLLATOR: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| {
        let mut options = CollatorOptions::default();
        options.strength = Some(Strength::Primary);
        let locale: icu_locale_core::Locale =
            "en-u-kn-true".parse().expect("English numeric locale");
        Collator::try_new(locale.into(), options).expect("compiled English collation data")
    });
    let display = PREFIX.replace(title, "").to_lowercase();
    if display.is_empty() {
        return None;
    }
    let mut key = Vec::new();
    let Ok(()) = COLLATOR.write_sort_key_to(&display, &mut key);
    Some(key)
}

fn movie_order<'a>(titles: impl Iterator<Item = &'a str>) -> (Vec<usize>, Vec<Option<usize>>) {
    let keys: Vec<_> = titles.map(movie_sort_key).collect();
    let cmp = |a: usize, b: usize| {
        keys[a]
            .is_none()
            .cmp(&keys[b].is_none())
            .then_with(|| keys[a].cmp(&keys[b]))
    };
    let mut order: Vec<_> = (0..keys.len()).collect();
    order.sort_by(|&a, &b| cmp(a, b));
    let mut ranks = vec![None; keys.len()];
    let mut last = None;
    let mut rank = 0;
    for &i in &order {
        if keys[i].is_none() {
            break;
        }
        if last.is_none_or(|j| !cmp(i, j).is_eq()) {
            rank += 1;
        }
        ranks[i] = Some(rank);
        last = Some(i);
    }
    (order, ranks)
}

/// Lightweight identity and cover artwork for the first library paint.
pub async fn poster_index(
    pool: &PgPool,
    kind: TitleKind,
    first_page: bool,
) -> AppResult<LibraryTable> {
    let (mut titles, total) = if first_page {
        // Both reads must see the same catalog even when discovery is replacing titles.
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        let keys: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id,title FROM titles WHERE kind = 'movie' ORDER BY sort_title,id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let (order, _) = movie_order(keys.iter().map(|(_, name)| name.as_str()));
        let ids: Vec<i64> = order.iter().take(24).map(|&i| keys[i].0).collect();
        let posters = sqlx::query_as::<_,catalog_store::PosterIndexRow>(
            "SELECT t.tmdb_id, t.title, t.year, t.poster_url,
                EXISTS(SELECT 1 FROM title_server s WHERE s.title_id=t.id AND s.native_holding) AS native
             FROM unnest($1::bigint[]) WITH ORDINALITY AS p(id, position)
             JOIN titles t ON t.id=p.id ORDER BY p.position")
            .bind(&ids).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        (posters, Some(keys.len() as i64))
    } else {
        (
            catalog_store::poster_index(pool, kind.as_str()).await?,
            None,
        )
    };
    crate::api::artwork::fill(
        pool,
        titles
            .iter_mut()
            .filter(|r| r.native)
            .filter_map(|r| Some((kind, r.tmdb_id?, &mut r.poster_url))),
    )
    .await?;
    Ok(LibraryTable {
        total,
        columns: ["id", "title", "year", "poster"]
            .into_iter()
            .map(String::from)
            .collect(),
        rows: titles
            .into_iter()
            .map(|r| {
                vec![
                    json!(labels::title_id(kind.as_str(), r.tmdb_id)),
                    json!(r.title),
                    json!(r.year),
                    json!(labels::poster(r.poster_url.as_deref())),
                ]
            })
            .collect(),
        words: Default::default(),
    })
}

/// The whole table of one kind.
pub async fn table(
    pool: &PgPool,
    kind: TitleKind,
    policy: &Policy,
    ids: Option<&[i64]>,
) -> AppResult<LibraryTable> {
    let rows = library_cells(pool, kind, policy, ids).await?;
    let columns: &[&str] = match kind {
        TitleKind::Movie => &MOVIE_COLUMNS,
        TitleKind::Show => &SHOW_COLUMNS,
    };
    Ok(LibraryTable {
        total: None,
        columns: columns.iter().map(|c| c.to_string()).collect(),
        rows: rows.into_iter().map(|(_, _, cells)| cells).collect(),
        words: labels::media_words(),
    })
}

/// Build display cells for a complete legacy table or for just the movies being reindexed.
pub(super) async fn library_cells(
    pool: &PgPool,
    kind: TitleKind,
    policy: &Policy,
    ids: Option<&[i64]>,
) -> AppResult<Vec<(i64, String, Vec<Value>)>> {
    cells(pool, kind, policy, ids, true).await
}

/// Show indexing needs the facts used by filters and ordering, but only the
/// requested page resolves artwork from the metadata catalog.
pub(super) async fn cells(
    pool: &PgPool,
    kind: TitleKind,
    policy: &Policy,
    ids: Option<&[i64]>,
    artwork: bool,
) -> AppResult<Vec<(i64, String, Vec<Value>)>> {
    let mut titles = catalog_store::library_rows_for(pool, kind.as_str(), ids).await?;
    if artwork {
        crate::api::artwork::fill(
            pool,
            titles
                .iter_mut()
                .filter(|r| !r.native_libraries.is_empty())
                .filter_map(|r| Some((kind, r.tmdb_id?, &mut r.poster_url))),
        )
        .await?;
    }
    // A profile here goes by its name, as a manager's does.
    for row in titles.iter_mut().filter(|r| r.profile.is_none()) {
        row.profile = row
            .own_profile
            .as_deref()
            .and_then(|id| policy.lane(id))
            .map(|l| l.label.clone());
    }
    let motions: HashMap<i64, Motion> = cards::motions(pool, ids).await?;
    let tmdb: Vec<i64> = titles.iter().filter_map(|r| r.tmdb_id).collect();
    let requested: HashSet<(String, i64)> = cards::requested(pool, &tmdb).await?;
    let now = Utc::now();
    let is_requested = |r: &LibraryRow| {
        r.tmdb_id
            .is_some_and(|t| requested.contains(&(kind.as_str().to_string(), t)))
    };
    let motion = |r: &LibraryRow| motions.get(&r.id).copied().unwrap_or_default();
    let keys: Vec<_> = tmdb
        .iter()
        .map(|id| (kind.as_str().to_string(), *id))
        .collect();
    let sources = crate::requests::store::face_ratings(pool, &keys).await?;
    let ranks = (kind == TitleKind::Movie && ids.is_none())
        .then(|| movie_order(titles.iter().map(|r| r.title.as_str())).1);
    let rows = titles
        .into_iter()
        .enumerate()
        .map(|(index, r)| {
            let mut row = match kind {
                TitleKind::Movie => movie_row(&r, motion(&r), is_requested(&r), policy),
                TitleKind::Show => show_row(&r, motion(&r), is_requested(&r), now),
            };
            let readings = r
                .tmdb_id
                .and_then(|id| sources.get(&(kind.as_str().to_string(), id)))
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut ratings = json!(readings);
            if kind == TitleKind::Movie
                && ids.is_some()
                && let Some(values) = ratings.as_array_mut()
            {
                for reading in values {
                    if let Some(fact) = reading.as_object_mut() {
                        fact.retain(|key, _| {
                            matches!(
                                key.as_str(),
                                "source" | "score" | "scale" | "classification" | "url"
                            )
                        });
                    }
                }
            }
            row.push(ratings);
            row.push(json!(r.native_libraries));
            if kind == TitleKind::Movie {
                row.push(json!(ranks.as_ref().and_then(|ranks| ranks[index])));
            }
            (r.id, r.sort_title, row)
        })
        .collect();
    Ok(rows)
}

#[cfg(test)]
mod order_tests {
    #[test]
    fn numbers_outside_ascii_stay_in_the_display_title() {
        let (_, ranks) =
            super::movie_order(["Fast", "½ Nelson", "Nelson", "² Fast", "!!!"].into_iter());
        assert!(ranks[1].unwrap() < ranks[0].unwrap());
        assert!(ranks[3].unwrap() < ranks[0].unwrap());
        assert!(ranks[0].unwrap() < ranks[2].unwrap());
        assert_eq!(ranks[4], None);
    }
}
