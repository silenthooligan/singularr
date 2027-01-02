//! What the libraries Singularr manages miss: the rows of Wanted no manager has.
//!
//! What is wanted is what a library's scheduled search last read (`acquire::schedule`), on trial
//! too: a missing movie or episode that is out, and a file below the cutoff quality. A library
//! whose search is off has none.

use super::activity::wants;
use super::cards::Cards;
use super::labels;
use super::managers::{WANTED_LIMIT, WantedTotal};
use super::model::{EpisodeLine, TitleCard, WantedRow};
use crate::acquire::schedule;
use crate::api::state::AppState;
use crate::core::error::AppResult;
use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;
use std::collections::HashSet;

/// The libraries that search by themselves.
const SEARCHING: &str = "native_search_schedules s
    JOIN defined_libraries d ON d.id=s.library_id AND NOT d.archived
     AND d.definition->'choices'->>'mode'='native' AND s.mode<>'off'";

/// What of a library's checks is wanted now, as the managers' two lists hold it.
fn wanted_now() -> String {
    format!(
        "c.wanted AND {} AND {}",
        schedule::is_out(),
        schedule::ASKED_FOR
    )
}

/// How much these libraries want. None: no library searches by itself.
pub async fn wanted_total(pool: &PgPool) -> Result<Option<WantedTotal>, sqlx::Error> {
    let counted: Option<(i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT count(c.id) FILTER (WHERE NOT c.upgrade),count(c.id) FILTER (WHERE c.upgrade)
         FROM {SEARCHING}
         LEFT JOIN native_search_checks c ON c.library_id=s.library_id AND {}
         HAVING count(*)>0",
        wanted_now()
    )))
    .fetch_optional(pool)
    .await?;
    Ok(counted.map(|(missing, upgrades)| WantedTotal { missing, upgrades }))
}

/// The managers' titles such a library monitors too, by manager and the manager's id. Singularr
/// looks for them, so a manager that is still connected lists them for itself alone.
pub async fn searched_here(pool: &PgPool) -> Result<HashSet<(String, i64)>, sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT e.engine,e.engine_title_id FROM title_engines e JOIN titles t ON t.id=e.title_id
         WHERE EXISTS (SELECT FROM {SEARCHING}
              JOIN native_monitoring m ON m.library_id=s.library_id
              WHERE m.kind=t.kind AND m.tmdb_id=t.tmdb_id)"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

#[derive(sqlx::FromRow)]
struct Want {
    id: i64,
    kind: String,
    tmdb_id: i64,
    season: Option<i32>,
    episode: Option<i32>,
    edition: Option<String>,
    out_on: Option<NaiveDate>,
    upgrade: bool,
    last_search: Option<DateTime<Utc>>,
    profile: Option<String>,
    title_id: Option<i64>,
    have: Option<String>,
}

/// The card of a title, or a bare one of what is known of a title the catalog does not hold.
pub(super) fn card(
    cards: &Cards,
    title_id: Option<i64>,
    kind: &str,
    tmdb: i64,
    name: &str,
) -> TitleCard {
    title_id
        .and_then(|id| cards.card(id))
        .unwrap_or_else(|| TitleCard {
            id: labels::title_id(kind, Some(tmdb)),
            kind: kind.to_string(),
            title: name.to_string(),
            year: None,
            poster: None,
            rating: None,
            rating_sources: Vec::new(),
            state: None,
        })
}

/// What these libraries want: what is missing first, then the newest.
pub async fn wanted(state: &AppState) -> AppResult<Vec<WantedRow>> {
    let rows: Vec<Want> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.id,d.definition->>'kind' AS kind,c.tmdb_id,c.season,c.episode,
            c.edition_label AS edition,c.out_on,c.upgrade,
            greatest(c.checked_at,c.live_at) AS last_search,
            coalesce((SELECT e.profile FROM native_title_editions e WHERE e.library_id=c.library_id
                       AND e.tmdb_id=c.tmdb_id AND e.key=c.edition),
                p.profile,d.definition->'choices'->>'profile') AS profile,
            t.id AS title_id,
            CASE WHEN c.upgrade THEN (SELECT f.mq_quality FROM copies f
                 WHERE f.title_id=t.id AND f.engine=x.source AND f.library_id=x.library
                   AND (c.season IS NULL
                        OR (f.season_number=c.season AND c.episode=ANY(f.episode_numbers)))
                   AND (c.edition IS NULL OR f.edition_key=c.edition)
                 ORDER BY f.id LIMIT 1) END AS have
         FROM {SEARCHING} JOIN native_search_checks c ON c.library_id=s.library_id
         LEFT JOIN defined_plex_sections x ON x.id=c.library_id
         LEFT JOIN native_title_profiles p ON p.library_id=c.library_id
              AND p.kind=d.definition->>'kind' AND p.tmdb_id=c.tmdb_id
         LEFT JOIN LATERAL (SELECT min(n.id) AS id FROM titles n
              WHERE n.kind=d.definition->>'kind' AND n.tmdb_id=c.tmdb_id) t ON true
         WHERE {} ORDER BY c.upgrade,c.out_on DESC NULLS LAST,c.id LIMIT $1",
        wanted_now()
    )))
    .bind(i64::from(WANTED_LIMIT))
    .fetch_all(&state.pool)
    .await?;
    let ids: Vec<i64> = rows.iter().filter_map(|r| r.title_id).collect();
    let cards = Cards::of_titles(&state.pool, &ids).await?;
    let active = state.policy.current();
    let policy = &active.policy;
    Ok(rows
        .into_iter()
        .map(|r| {
            let lane = r.profile.as_deref().and_then(|p| policy.lane(p));
            WantedRow {
                id: format!("w-singularr-{}", r.id),
                title: card(&cards, r.title_id, &r.kind, r.tmdb_id, "Unknown title"),
                kind: r.kind,
                episode: episode(r.season, r.episode.as_slice()),
                edition: r.edition,
                why: if r.upgrade { "upgrade" } else { "missing" }.to_string(),
                released: r.out_on,
                profile: lane.map(|l| l.label.clone()),
                have: r.have,
                want: lane.and_then(wants),
                last_search: r.last_search,
                monitored: true,
            }
        })
        .collect())
}

/// The one episode a row is about. None for a movie, a season or several episodes.
fn episode(season: Option<i32>, episodes: &[i32]) -> Option<EpisodeLine> {
    match (season, episodes) {
        (Some(season), [number]) => Some(EpisodeLine {
            season,
            number: *number,
            title: None,
        }),
        _ => None,
    }
}
