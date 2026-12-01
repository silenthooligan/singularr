//! Keep the browsing summary current independently of requests and connector polling.
use super::{browse, library};
use crate::api::state::AppState;
use crate::catalog::model::TitleKind;
use crate::core::error::{AppError, AppResult};
use serde_json::{Map, Value, json};
use singularr_core::Policy;
use sqlx::PgPool;
use std::time::{Duration, Instant};

const BATCH: i64 = 128;
// Bump when the persisted cells, facet semantics or ICU sort keys change.
const INDEX_FORMAT: &str = "1-icu2.4";

/// The owner serves its persisted catalog even when integration sync is disabled.
pub fn spawn_movie_browse(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut warmed = None;
        loop {
            let active = state.policy.current();
            let version = format!("{INDEX_FORMAT}:{}", active.hash);
            let wait = match refresh_batch(&state.pool, &active.policy, &version).await {
                Ok((busy, ready, generation)) => {
                    let due = warmed.is_none_or(|(last, at): (i64, Instant)| {
                        (last != generation && (!busy || at.elapsed() >= Duration::from_secs(10)))
                            || at.elapsed() >= Duration::from_secs(60)
                    });
                    if ready && due {
                        match browse::warm(&state).await {
                            Ok(()) => warmed = Some((generation, Instant::now())),
                            Err(error) => {
                                tracing::warn!(%error, "could not warm movie browse views")
                            }
                        }
                    }
                    if busy {
                        Duration::from_millis(10)
                    } else {
                        Duration::from_secs(2)
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "movie browse refresh will retry");
                    Duration::from_secs(5)
                }
            };
            tokio::time::sleep(wait).await;
        }
    })
}

async fn refresh_batch(
    pool: &PgPool,
    policy: &Policy,
    version: &str,
) -> AppResult<(bool, bool, i64)> {
    let seeding = seed_batch(pool, version).await?;
    let expanded: i64 = sqlx::query_scalar("SELECT movie_browse_expand_sources($1)")
        .bind(BATCH as i32)
        .fetch_one(pool)
        .await?;
    let pending: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT title_id,revision FROM movie_browse_dirty WHERE queued_at <= now() ORDER BY queued_at,title_id LIMIT $1",
    )
    .bind(BATCH)
    .fetch_all(pool)
    .await?;
    let count = pending.len();
    let (ids, revisions): (Vec<i64>, Vec<i64>) = pending.into_iter().unzip();
    if !ids.is_empty() {
        let mut batches = vec![(ids.as_slice(), revisions.as_slice())];
        while let Some((ids, revisions)) = batches.pop() {
            match refresh_titles(pool, policy, version, ids, revisions).await {
                Ok(()) => {}
                Err(error) if row_data_error(&error) => {
                    if ids.len() == 1 {
                        // Keep the last good summary. New source data makes this row eligible
                        // immediately; a durable deadline also retries it without another edit.
                        sqlx::query(
                            "UPDATE movie_browse_dirty SET queued_at=now()+interval '1 minute'
                            WHERE title_id=$1 AND revision=$2",
                        )
                        .bind(ids[0])
                        .bind(revisions[0])
                        .execute(pool)
                        .await?;
                        tracing::warn!(title_id=ids[0], %error, "movie browse could not index this revision");
                    } else {
                        let mid = ids.len() / 2;
                        batches.push((&ids[mid..], &revisions[mid..]));
                        batches.push((&ids[..mid], &revisions[..mid]));
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }
    // Empty installations also become ready. A later policy rescan continues serving its
    // last completed index and replaces each affected title atomically.
    sqlx::query("UPDATE movie_browse_state SET ready=true,generation=generation+1,updated_at=now()
        WHERE singleton AND NOT ready AND bootstrap_complete
        AND NOT EXISTS (SELECT FROM movie_browse_dirty) AND NOT EXISTS (SELECT FROM movie_browse_source_dirty)")
        .execute(pool).await?;
    let (ready, generation) =
        sqlx::query_as("SELECT ready,generation FROM movie_browse_state WHERE singleton")
            .fetch_one(pool)
            .await?;
    Ok((
        seeding || expanded > 0 || count == BATCH as usize,
        ready,
        generation,
    ))
}

// Data/constraint errors can belong to a single source record. An unavailable pool,
// failed transaction or incompatible schema must retry as a group.
fn row_data_error(error: &AppError) -> bool {
    match error {
        AppError::Db(sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) => true,
        AppError::Db(sqlx::Error::Database(db)) => db
            .code()
            .is_some_and(|s| s.starts_with("22") || s == "23514"),
        _ => false,
    }
}

async fn refresh_titles(
    pool: &PgPool,
    policy: &Policy,
    version: &str,
    ids: &[i64],
    revisions: &[i64],
) -> AppResult<()> {
    let cells = library::library_cells(pool, TitleKind::Movie, policy, Some(ids)).await?;
    let mut entries = Vec::with_capacity(cells.len());
    let mut present = Vec::with_capacity(cells.len());
    for (id, sort_title, row) in cells {
        let item = Value::Object(
            library::MOVIE_COLUMNS
                .iter()
                .map(|key| (*key).to_owned())
                .zip(row)
                .collect::<Map<_, _>>(),
        );
        let (facets, search_text) = browse::projection_fields(&item);
        let key =
            library::movie_sort_key(item["title"].as_str().unwrap_or_default()).map(hex::encode);
        entries.push(json!({"title_id":id,"sort_title":sort_title,"sort_hex":key,"item":item,"facets":facets,"search_text":search_text}));
        present.push(id);
    }
    publish(
        pool,
        version,
        ids,
        revisions,
        &present,
        Value::Array(entries),
    )
    .await?;
    Ok(())
}

async fn seed_batch(pool: &PgPool, version: &str) -> AppResult<bool> {
    let mut tx = pool.begin().await?;
    let state: Option<(i64, String)> = sqlx::query_as(
        "SELECT bootstrap_cursor,policy_hash FROM movie_browse_state
         WHERE singleton AND (NOT bootstrap_complete OR policy_hash<>$1) FOR UPDATE",
    )
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((cursor, previous)) = state else {
        tx.commit().await?;
        return Ok(false);
    };
    let cursor = if previous == version { cursor } else { 0 };
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM titles WHERE kind='movie' AND id>$1 ORDER BY id LIMIT $2",
    )
    .bind(cursor)
    .bind(BATCH)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO movie_browse_dirty(title_id) SELECT unnest($1::bigint[])
                 ON CONFLICT(title_id) DO UPDATE SET revision=EXCLUDED.revision,queued_at=LEAST(movie_browse_dirty.queued_at,now())",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    let more = ids.len() == BATCH as usize;
    sqlx::query(
        "UPDATE movie_browse_state SET bootstrap_cursor=$1,bootstrap_complete=$2,policy_hash=$3
                 WHERE singleton",
    )
    .bind(ids.last().copied().unwrap_or(cursor))
    .bind(!more)
    .bind(version)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(more)
}

// Reading the rich rows needs no claim and never holds a source writer's lock.
// Claim only unchanged revisions before writing the summaries and acknowledging them.
// Source changes after this commit enqueue new revisions in the source transaction.
async fn publish(
    pool: &PgPool,
    version: &str,
    ids: &[i64],
    revisions: &[i64],
    present: &[i64],
    entries: Value,
) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    let current: String =
        sqlx::query_scalar("SELECT policy_hash FROM movie_browse_state WHERE singleton FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
    if current != version {
        tx.rollback().await?;
        return Ok(());
    }
    let claimed: Vec<i64> = sqlx::query_scalar(
        "SELECT d.title_id FROM movie_browse_dirty d
         JOIN unnest($1::bigint[],$2::bigint[]) AS p(id,rev) ON p.id=d.title_id AND p.rev=d.revision
         ORDER BY d.title_id FOR UPDATE OF d",
    )
    .bind(ids)
    .bind(revisions)
    .fetch_all(&mut *tx)
    .await?;
    let upserts=sqlx::query(
        "INSERT INTO movie_browse_titles AS prev(title_id,sort_title,sort_key,item,facets,search_text)
         SELECT p.title_id,p.sort_title,decode(p.sort_hex,'hex'),p.item,p.facets,p.search_text
         FROM jsonb_to_recordset($1::jsonb) AS p(title_id bigint,sort_title text,sort_hex text,item jsonb,facets jsonb,search_text text)
         WHERE p.title_id=ANY($2)
         ON CONFLICT(title_id) DO UPDATE SET sort_title=EXCLUDED.sort_title,sort_key=EXCLUDED.sort_key,
            item=EXCLUDED.item,facets=EXCLUDED.facets,search_text=EXCLUDED.search_text,updated_at=now()
         WHERE (prev.sort_title,prev.sort_key,prev.item,prev.facets,prev.search_text) IS DISTINCT FROM
             (EXCLUDED.sort_title,EXCLUDED.sort_key,EXCLUDED.item,EXCLUDED.facets,EXCLUDED.search_text)",
    ).bind(entries).bind(&claimed).execute(&mut *tx).await?.rows_affected();
    let removals = sqlx::query(
        "DELETE FROM movie_browse_titles WHERE title_id=ANY($1) AND NOT(title_id=ANY($2))",
    )
    .bind(&claimed)
    .bind(present)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query("DELETE FROM movie_browse_dirty WHERE title_id=ANY($1)")
        .bind(&claimed)
        .execute(&mut *tx)
        .await?;
    if upserts + removals > 0 {
        sqlx::query("UPDATE movie_browse_state SET generation=generation+1,updated_at=now() WHERE singleton").execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
