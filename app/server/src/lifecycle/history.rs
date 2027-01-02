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
use crate::engines::{HistoryEntry, LibraryEngine};
use chrono::Utc;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// The marker of a manager whose history was read as far back as it is kept: when that was.
pub const KEPT: &str = "history.kept";

/// The first read: this many pages of this many records at most.
const FIRST_PAGES: u32 = 200;
const FIRST_PAGE: u32 = 500;
/// A later read asks for pages of this many records.
const NEWEST_PAGE: u32 = 100;
/// Between two pages: the history is a manager's largest table.
const PAUSE: Duration = Duration::from_millis(250);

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
/// now, one kept before 0177 the file it was of and the name that file had. Returns how many were not kept yet.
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
                release_group, size, indexer, reason, path, file_id, source_file)
         SELECT DISTINCT ON (r.id, r.at) $1, r.id, r.at, $2, r.event, r.engine_title_id, t.tmdb_id,
                t.title, t.year, r.season, r.episode, r.episode_title, r.release, r.quality,
                r.release_group, r.size, r.indexer, r.reason, r.path, r.file_id, r.source_file
           FROM UNNEST($3::bigint[], $4::timestamptz[], $5::text[], $6::bigint[], $7::int[],
                       $8::int[], $9::text[], $10::text[], $11::text[], $12::text[], $13::bigint[],
                       $14::text[], $15::text[], $16::text[], $17::bigint[], $18::text[])
                AS r (id, at, event, engine_title_id, season, episode, episode_title, release,
                      quality, release_group, size, indexer, reason, path, file_id, source_file)
           LEFT JOIN title_engines e ON e.engine = $1 AND e.engine_title_id = r.engine_title_id
           LEFT JOIN titles t ON t.id = e.title_id
             ON CONFLICT (manager, record_id, at) DO UPDATE
            SET tmdb_id = CASE WHEN h.title IS NULL THEN EXCLUDED.tmdb_id ELSE h.tmdb_id END,
                title = coalesce(h.title, EXCLUDED.title),
                year = CASE WHEN h.title IS NULL THEN EXCLUDED.year ELSE h.year END,
                file_id = coalesce(h.file_id, EXCLUDED.file_id),
                source_file = coalesce(h.source_file, EXCLUDED.source_file)
          WHERE h.title IS NULL AND EXCLUDED.title IS NOT NULL
             OR h.file_id IS NULL AND EXCLUDED.file_id IS NOT NULL
             OR h.source_file IS NULL AND EXCLUDED.source_file IS NOT NULL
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
    .bind(entries.iter().map(|e| e.file_id).collect::<Vec<_>>())
    .bind(of(|e| e.source_file.clone()))
    .fetch_all(conn)
    .await?;
    Ok(new.into_iter().filter(|n| *n).count() as u64)
}
