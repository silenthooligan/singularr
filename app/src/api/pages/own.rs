//! What the libraries Singularr manages miss, and what was done for them: the rows of Wanted and
//! History no manager has.
//!
//! What is wanted is what a library's scheduled search last read (`acquire::schedule`), on trial
//! too: a missing movie or episode that is out, and a file below the cutoff quality. A library
//! whose search is off has none.

use super::activity::{HISTORY_ROWS, parent, sentence, wants};
use super::cards::Cards;
use super::labels;
use super::managers::WANTED_LIMIT;
use super::model::{EpisodeLine, HistoryRow, TitleCard, WantedRow};
use crate::acquire::schedule;
use crate::api::state::AppState;
use crate::core::error::AppResult;
use chrono::{DateTime, NaiveDate, Utc};
use singularr_core::release::{self, Quality};
use sqlx::PgPool;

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
pub async fn wanted_total(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT CASE WHEN EXISTS (SELECT FROM {SEARCHING}) THEN
            (SELECT count(*) FROM {SEARCHING}
             JOIN native_search_checks c ON c.library_id=s.library_id WHERE {}) END",
        wanted_now()
    )))
    .fetch_one(pool)
    .await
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
            coalesce(p.profile,d.definition->'choices'->>'profile') AS profile,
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

/// What a row of several episodes covers: `Season 2, 8 episodes. `.
fn covers(season: Option<i32>, episodes: &[i32]) -> String {
    match (season, episodes.len()) {
        (Some(season), 0) => format!("Season {season}. "),
        (Some(season), n) if n > 1 => format!("Season {season}, {n} episodes. "),
        _ => String::new(),
    }
}

#[derive(sqlx::FromRow)]
struct Done {
    id: String,
    at: DateTime<Utc>,
    event: String,
    kind: String,
    tmdb_id: i64,
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    release: Option<String>,
    indexer: Option<String>,
    path: Option<String>,
    original: Option<String>,
    reason: Option<String>,
    size: Option<i64>,
    title_id: Option<i64>,
}

/// Each kind of record by its own newest rows, then the newest of them all.
const DONE: &str = "WITH done AS (
     (SELECT 'grab-'||g.act_id AS id,coalesce(a.sent_at,g.created_at) AS at,'grabbed' AS event,
             g.kind,g.tmdb_id,g.title,g.season,g.episodes,g.release,g.indexer,NULL::text AS path,
             NULL::text AS original,NULL::text AS reason,g.size_bytes AS size
        FROM native_grabs g JOIN acts a ON a.id=g.act_id
       WHERE a.state IN ('sent','confirmed') ORDER BY 2 DESC LIMIT $1)
     UNION ALL
     (SELECT CASE WHEN i.grab_act_id IS NULL THEN 'hand-' ELSE 'file-' END||i.id||'-'||f.ordinal,
             f.placed_at,CASE WHEN r.act_id IS NULL THEN 'imported' ELSE 'upgraded' END,
             i.kind,i.tmdb_id,i.title,coalesce(f.season,i.season),f.episodes,i.release,NULL,
             f.destination,r.original,r.reason,f.size_bytes
        FROM native_import_files f JOIN native_imports i ON i.id=f.import_id
        LEFT JOIN native_replacements r ON r.import_id=f.import_id AND r.ordinal=f.ordinal
       WHERE f.placed_at IS NOT NULL AND f.kind='video' ORDER BY 2 DESC LIMIT $1)
     UNION ALL
     (SELECT 'processed-'||r.act_id,r.replaced_at,'processed',r.kind,r.tmdb_id,r.title,r.season,
             r.episodes,r.release,NULL,r.installed,NULL,r.reason,r.bytes
        FROM native_replacements r WHERE r.import_id IS NULL ORDER BY 2 DESC LIMIT $1)
     UNION ALL
     (SELECT 'failed-'||f.act_id,f.failed_at,'failed',f.kind,f.tmdb_id,f.title,f.season,f.episodes,
             f.release,f.indexer,NULL,NULL,f.message,NULL
        FROM failed_releases f ORDER BY 2 DESC LIMIT $1)
     UNION ALL
     (SELECT 'deleted-'||c.id,c.done_at,'removed',c.kind,c.tmdb_id,c.title,NULL,'{}',NULL,NULL,NULL,
             NULL,CASE jsonb_array_length(c.files) WHEN 1 THEN '1 file deleted'
                  ELSE jsonb_array_length(c.files)||' files deleted' END,c.bytes
        FROM native_file_changes c
       WHERE c.action='delete' AND c.done_at IS NOT NULL AND c.undone_at IS NULL
       ORDER BY 2 DESC LIMIT $1))
 SELECT d.*,(SELECT min(t.id) FROM titles t WHERE t.kind=d.kind AND t.tmdb_id=d.tmdb_id) AS title_id
   FROM done d ORDER BY d.at DESC,d.id LIMIT $1";

/// The quality a path's file name says.
fn quality_of(path: &str) -> Option<String> {
    release::parse(labels::file_name(path))
        .quality()
        .map(Quality::label)
}

/// What was sent, imported, replaced, processed and deleted for these libraries, and what
/// failed, newest first.
pub async fn history(state: &AppState) -> AppResult<Vec<HistoryRow>> {
    let rows: Vec<Done> = sqlx::query_as(DONE)
        .bind(HISTORY_ROWS as i64)
        .fetch_all(&state.pool)
        .await?;
    let ids: Vec<i64> = rows.iter().filter_map(|r| r.title_id).collect();
    let cards = Cards::of_titles(&state.pool, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let release = r.release.clone().unwrap_or_default();
            let read = release::parse(&release);
            let words = match (r.event.as_str(), &r.path, &r.reason) {
                ("grabbed", _, _) => match &r.indexer {
                    Some(from) => format!("From {from}: {release}"),
                    None => release.clone(),
                },
                ("processed", _, Some(by)) => by.clone(),
                ("imported" | "upgraded", Some(path), _) => {
                    format!("{} into {}", labels::file_name(path), parent(path))
                }
                (_, _, Some(why)) => sentence(why),
                _ => release.clone(),
            };
            let quality = read
                .quality()
                .map(Quality::label)
                .or_else(|| r.path.as_deref().and_then(quality_of));
            HistoryRow {
                id: format!("h-singularr-{}", r.id),
                at: r.at,
                title: card(&cards, r.title_id, &r.kind, r.tmdb_id, &r.title),
                kind: r.kind,
                episode: episode(r.season, &r.episodes),
                detail: format!("{}{words}", covers(r.season, &r.episodes)),
                source: quality
                    .as_deref()
                    .and_then(labels::source_of_quality)
                    .map(str::to_string),
                quality,
                from: r.original.as_deref().and_then(quality_of),
                event: r.event,
                size: r.size,
                group: read.group,
                indexer: r.indexer,
            }
        })
        .collect())
}
