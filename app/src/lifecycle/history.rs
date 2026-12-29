//! What each manager (Radarr, Sonarr) did, kept in Singularr. A manager takes its history along
//! when it is removed: the History page then reads the rows of `manager_history`.
//!
//! The history job of a manager reads it ([`keep`]): the first time as far back as
//! [`FIRST_PAGES`] pages, later its newest records down to the first one already kept. A row holds
//! the title's TMDB id and name, not a number of the catalog, which a title loses when it leaves.

use super::claims;
use crate::catalog::model::TitleKind;
use crate::core::markers;
use crate::core::runtime::Lease;
use crate::engines::{EpisodeRef, HistoryEntry, LibraryEngine};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// The marker of a manager whose history was read as far back as it is kept: when that was.
pub const KEPT: &str = "history.kept";

/// The first read: this many pages of this many records at most.
const FIRST_PAGES: u32 = 20;
const FIRST_PAGE: u32 = 500;
/// A later read asks for pages of this many records.
const NEWEST_PAGE: u32 = 100;
/// Between two pages: the history is a manager's largest table.
const PAUSE: Duration = Duration::from_millis(250);

/// Which title a kept record is about, as the catalog named it when it was kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptTitle {
    pub tmdb_id: Option<i64>,
    pub name: Option<String>,
    pub year: Option<i32>,
    /// The catalog's title by that TMDB id today.
    pub title_id: Option<i64>,
}

/// One kept record of a manager.
#[derive(Debug, Clone)]
pub struct Kept {
    pub manager: String,
    pub kind: TitleKind,
    pub title: KeptTitle,
    pub entry: HistoryEntry,
}

/// Keep what is new in a manager's history. Returns how many records are new.
pub async fn keep(
    pool: &PgPool,
    lease: &Lease,
    engine: &Arc<dyn LibraryEngine>,
) -> Result<u64, String> {
    let id = engine.engine().id.clone();
    let kind = engine.engine().kind;
    let could_not = |e: &dyn std::fmt::Display| format!("the history could not be kept: {e}");
    let first = markers::get(pool, &id, KEPT)
        .await
        .map_err(|e| could_not(&e))?
        .is_none();
    let size = if first { FIRST_PAGE } else { NEWEST_PAGE };
    let mut new = 0;
    for page in 1..=FIRST_PAGES {
        let entries = engine
            .history_page(page, size)
            .await
            .map_err(|e| e.to_string())?;
        let mut tx = pool.begin().await.map_err(|e| could_not(&e))?;
        lease.prove(&mut tx).await.map_err(|e| could_not(&e))?;
        let added = store(&mut tx, &id, kind, &entries)
            .await
            .map_err(|e| could_not(&e))?;
        tx.commit().await.map_err(|e| could_not(&e))?;
        new += added;
        let end = entries.len() < size as usize;
        // A first read cut short left its newest records: it goes on past them.
        let met = !first && added < entries.len() as u64;
        if end || met {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    if first {
        let mut tx = pool.begin().await.map_err(|e| could_not(&e))?;
        lease.prove(&mut tx).await.map_err(|e| could_not(&e))?;
        claims::mark(&mut tx, &id, KEPT, Utc::now())
            .await
            .map_err(|e| could_not(&e))?;
        tx.commit().await.map_err(|e| could_not(&e))?;
        tracing::info!(engine = %id, records = new, "the manager's history is kept");
    }
    Ok(new)
}

/// Store records of a manager. A record kept before its title was in the catalog takes the title
/// now. Returns how many were not kept yet.
async fn store(
    conn: &mut sqlx::PgConnection,
    manager: &str,
    kind: TitleKind,
    entries: &[HistoryEntry],
) -> Result<u64, sqlx::Error> {
    let of = |f: fn(&HistoryEntry) -> Option<String>| entries.iter().map(f).collect::<Vec<_>>();
    let number = |f: fn(&HistoryEntry) -> Option<i32>| entries.iter().map(f).collect::<Vec<_>>();
    let new: Vec<bool> = sqlx::query_scalar(
        "INSERT INTO manager_history AS h (manager, record_id, at, kind, event, engine_title_id,
                tmdb_id, title, year, season, episode, episode_title, release, quality,
                release_group, size, indexer, reason, path)
         SELECT DISTINCT ON (r.id, r.at) $1, r.id, r.at, $2, r.event, r.engine_title_id, t.tmdb_id,
                t.title, t.year, r.season, r.episode, r.episode_title, r.release, r.quality,
                r.release_group, r.size, r.indexer, r.reason, r.path
           FROM UNNEST($3::bigint[], $4::timestamptz[], $5::text[], $6::bigint[], $7::int[],
                       $8::int[], $9::text[], $10::text[], $11::text[], $12::text[], $13::bigint[],
                       $14::text[], $15::text[], $16::text[])
                AS r (id, at, event, engine_title_id, season, episode, episode_title, release,
                      quality, release_group, size, indexer, reason, path)
           LEFT JOIN title_engines e ON e.engine = $1 AND e.engine_title_id = r.engine_title_id
           LEFT JOIN titles t ON t.id = e.title_id
             ON CONFLICT (manager, record_id, at) DO UPDATE
            SET tmdb_id = EXCLUDED.tmdb_id, title = EXCLUDED.title, year = EXCLUDED.year
          WHERE h.title IS NULL AND EXCLUDED.title IS NOT NULL
         RETURNING (h.xmax = 0)",
    )
    .bind(manager)
    .bind(kind.as_str())
    .bind(entries.iter().map(|e| e.id).collect::<Vec<_>>())
    .bind(entries.iter().map(|e| e.at).collect::<Vec<_>>())
    .bind(entries.iter().map(|e| e.event.clone()).collect::<Vec<_>>())
    .bind(
        entries
            .iter()
            .map(|e| e.engine_title_id)
            .collect::<Vec<_>>(),
    )
    .bind(number(|e| e.episode.as_ref().map(|x| x.season)))
    .bind(number(|e| e.episode.as_ref().map(|x| x.number)))
    .bind(of(|e| e.episode.as_ref().and_then(|x| x.title.clone())))
    .bind(of(|e| e.source_title.clone()))
    .bind(of(|e| e.quality.clone()))
    .bind(of(|e| e.group.clone()))
    .bind(entries.iter().map(|e| e.size).collect::<Vec<_>>())
    .bind(of(|e| e.indexer.clone()))
    .bind(of(|e| e.reason.clone()))
    .bind(of(|e| e.imported_path.clone()))
    .fetch_all(conn)
    .await?;
    Ok(new.into_iter().filter(|n| *n).count() as u64)
}

#[derive(sqlx::FromRow)]
struct Row {
    manager: String,
    record_id: i64,
    at: DateTime<Utc>,
    kind: String,
    event: String,
    engine_title_id: Option<i64>,
    tmdb_id: Option<i64>,
    title: Option<String>,
    year: Option<i32>,
    season: Option<i32>,
    episode: Option<i32>,
    episode_title: Option<String>,
    release: Option<String>,
    quality: Option<String>,
    release_group: Option<String>,
    size: Option<i64>,
    indexer: Option<String>,
    reason: Option<String>,
    path: Option<String>,
    title_id: Option<i64>,
}

/// The newest `limit` kept records of each manager, newest first.
pub async fn newest(pool: &PgPool, limit: i64) -> Result<Vec<Kept>, sqlx::Error> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT h.*, t.id AS title_id
           FROM (SELECT DISTINCT manager FROM manager_history) m
           CROSS JOIN LATERAL (SELECT * FROM manager_history WHERE manager = m.manager
                                ORDER BY at DESC, record_id DESC LIMIT $1) h
           LEFT JOIN LATERAL (SELECT id FROM titles
                               WHERE titles.kind = h.kind AND titles.tmdb_id = h.tmdb_id
                               ORDER BY id LIMIT 1) t ON true
          ORDER BY h.at DESC, h.record_id DESC",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            Some(Kept {
                manager: r.manager,
                kind: TitleKind::parse(&r.kind)?,
                title: KeptTitle {
                    tmdb_id: r.tmdb_id,
                    name: r.title,
                    year: r.year,
                    title_id: r.title_id,
                },
                entry: HistoryEntry {
                    download_id: None,
                    release_guid: None,
                    id: r.record_id,
                    engine_title_id: r.engine_title_id,
                    episode: r.season.zip(r.episode).map(|(season, number)| EpisodeRef {
                        season,
                        number,
                        title: r.episode_title,
                    }),
                    event: r.event,
                    at: r.at,
                    source_title: r.release,
                    quality: r.quality,
                    group: r.release_group,
                    size: r.size,
                    indexer: r.indexer,
                    reason: r.reason,
                    imported_path: r.path,
                },
            })
        })
        .collect())
}
