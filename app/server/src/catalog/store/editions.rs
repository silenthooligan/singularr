//! Editions, the movie folders and the files no engine tracks.
use super::*;

// Editions ---------------------------------------------------------------------------------------

/// Work a movie's editions out again from what it holds: every edition a copy or an untracked
/// file belongs to is a wanted row; a worked-out row whose edition is no longer held goes; the
/// default is `default_key` when it is held, else the held edition first in the list's order.
/// Rows the owner set are left as they are. For a show it removes worked-out rows only.
pub async fn refresh_editions(
    conn: &mut PgConnection,
    title_id: i64,
    default_key: &str,
) -> Result<(), sqlx::Error> {
    const HELD: &str = "WITH held AS (
             SELECT edition_key AS key, edition_label AS label, edition_rank AS rank
             FROM copies WHERE title_id = $1
             UNION ALL
             SELECT edition_key, edition_label, edition_rank FROM untracked_files WHERE title_id = $1),
         movie AS (SELECT 1 FROM titles WHERE id = $1 AND kind = 'movie')";
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "{HELD}
         DELETE FROM title_editions te
         WHERE te.title_id = $1 AND te.set_by IS NULL
           AND (NOT EXISTS (SELECT 1 FROM movie) OR te.key NOT IN (SELECT key FROM held))"
    )))
    .bind(title_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "{HELD}
         INSERT INTO title_editions (title_id, key, label, wanted, is_default, rank)
         SELECT DISTINCT ON (key) $1, key, label, true, false, rank
         FROM held WHERE EXISTS (SELECT 1 FROM movie)
         ORDER BY key, rank, label
         ON CONFLICT (title_id, key) DO UPDATE SET
             label = EXCLUDED.label, rank = EXCLUDED.rank, updated_at = now()
         WHERE title_editions.set_by IS NULL
           AND (title_editions.label, title_editions.rank)
               IS DISTINCT FROM (EXCLUDED.label, EXCLUDED.rank)"
    )))
    .bind(title_id)
    .execute(&mut *conn)
    .await?;
    let owner_chose: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM title_editions
                        WHERE title_id = $1 AND is_default AND set_by IS NOT NULL)",
    )
    .bind(title_id)
    .fetch_one(&mut *conn)
    .await?;
    if owner_chose {
        return Ok(());
    }
    let chosen: Option<String> = sqlx::query_scalar(
        "SELECT key FROM title_editions WHERE title_id = $1
         ORDER BY (key <> $2), rank, key LIMIT 1",
    )
    .bind(title_id)
    .bind(default_key)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(chosen) = chosen else {
        return Ok(());
    };
    // Two statements: the one-default index is checked row by row.
    sqlx::query(
        "UPDATE title_editions SET is_default = false, updated_at = now()
         WHERE title_id = $1 AND is_default AND key <> $2",
    )
    .bind(title_id)
    .bind(&chosen)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE title_editions SET is_default = true, updated_at = now()
         WHERE title_id = $1 AND key = $2 AND NOT is_default",
    )
    .bind(title_id)
    .bind(&chosen)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// One row of `title_editions`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TitleEditionRow {
    pub key: String,
    pub label: String,
    pub wanted: bool,
    pub is_default: bool,
    pub set_by: Option<String>,
    pub rank: i32,
}

/// A title's editions in the list's order.
pub async fn title_editions(
    pool: &PgPool,
    title_id: i64,
) -> Result<Vec<TitleEditionRow>, sqlx::Error> {
    sqlx::query_as::<_, TitleEditionRow>(
        "SELECT key, label, wanted, is_default, set_by, rank FROM title_editions
         WHERE title_id = $1 ORDER BY rank, key",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

/// The editions of a movie the active Native libraries that monitor it want, held or not, by key
/// and label.
pub async fn wanted_editions(
    pool: &PgPool,
    title_id: i64,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT e.key, min(e.label) FROM titles t
         JOIN native_title_editions e ON e.tmdb_id = t.tmdb_id
         JOIN defined_libraries d ON d.id = e.library_id AND NOT d.archived
          AND d.definition->'choices'->>'mode'='native'
         JOIN native_monitoring m ON m.library_id = e.library_id AND m.kind = 'movie'
          AND m.tmdb_id = e.tmdb_id AND m.monitored
         WHERE t.id = $1 AND t.kind = 'movie' GROUP BY e.key",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

/// One file that holds an edition: a copy, or an untracked file.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HoldingRow {
    pub edition_key: String,
    pub library_id: String,
    pub engine: String,
    pub copy_id: Option<i64>,
    pub lane: Option<String>,
    pub quality: Option<String>,
    pub resolution: Option<String>,
    pub file_name: String,
    pub size_bytes: i64,
}

/// Every file of a title with the edition it belongs to: its copies first, then the files in
/// its folders that no engine tracks.
pub async fn edition_holdings(
    pool: &PgPool,
    title_id: i64,
) -> Result<Vec<HoldingRow>, sqlx::Error> {
    sqlx::query_as::<_, HoldingRow>(
        "SELECT edition_key, library_id, engine, copy_id, lane, quality, resolution, file_name,
                size_bytes
         FROM (
             SELECT c.edition_key, c.library_id, c.engine, c.id AS copy_id, c.lane,
                    COALESCE(c.verdict ->> 'quality', c.arr_quality) AS quality,
                    NULL::text AS resolution, c.relative_path AS file_name, c.size_bytes,
                    0 AS untracked, c.id AS ord
             FROM copies c WHERE c.title_id = $1
             UNION ALL
             SELECT u.edition_key, u.library_id, u.engine, NULL, NULL, NULL, u.resolution,
                    u.file_name, u.size_bytes, 1, u.id
             FROM untracked_files u WHERE u.title_id = $1
         ) f
         ORDER BY untracked, library_id DESC, ord",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

/// A movie folder as an engine names it, and the files the engine tracks in it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MovieFolder {
    pub engine: String,
    pub library_id: String,
    pub title_id: i64,
    pub title: String,
    pub path: String,
    /// The tracked files, as paths below the folder.
    pub tracked: Vec<String>,
}

/// Every movie folder an engine names, with its tracked files.
pub async fn movie_folders(pool: &PgPool) -> Result<Vec<MovieFolder>, sqlx::Error> {
    sqlx::query_as::<_, MovieFolder>(
        "SELECT te.engine, te.library_id, te.title_id, t.title, te.path,
                COALESCE(array_agg(c.relative_path ORDER BY c.id)
                         FILTER (WHERE c.id IS NOT NULL), '{}') AS tracked
         FROM title_engines te
         JOIN titles t ON t.id = te.title_id AND t.kind = 'movie'
         LEFT JOIN copies c ON c.engine = te.engine AND c.engine_title_id = te.engine_title_id
         WHERE te.path IS NOT NULL
         GROUP BY te.engine, te.engine_title_id, te.library_id, te.title_id, t.title, te.path
         ORDER BY te.title_id, te.engine",
    )
    .fetch_all(pool)
    .await
}

/// An untracked file as stored.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct UntrackedRow {
    pub id: i64,
    pub engine: String,
    pub title_id: i64,
    pub path: String,
    pub file_name: String,
    pub size_bytes: i64,
    pub edition_key: String,
}

/// Every untracked file known.
pub async fn all_untracked(pool: &PgPool) -> Result<Vec<UntrackedRow>, sqlx::Error> {
    sqlx::query_as::<_, UntrackedRow>(
        "SELECT id, engine, title_id, path, file_name, size_bytes, edition_key
         FROM untracked_files ORDER BY id",
    )
    .fetch_all(pool)
    .await
}

/// What an untracked file row is written from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrackedWrite {
    pub engine: String,
    pub library_id: String,
    pub title_id: i64,
    pub path: String,
    pub file_name: String,
    pub size_bytes: i64,
    pub modified_at: Option<DateTime<Utc>>,
    pub edition_key: String,
    pub edition_label: String,
    pub edition_marked: bool,
    pub edition_rank: i32,
    pub resolution: Option<String>,
}

/// Insert or refresh an untracked file. Returns its id.
pub async fn upsert_untracked(
    conn: &mut PgConnection,
    w: &UntrackedWrite,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO untracked_files (title_id, engine, library_id, path, file_name, size_bytes,
                                      modified_at, edition_key, edition_label, edition_marked,
                                      edition_rank, resolution)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         ON CONFLICT (engine, path) DO UPDATE SET
             title_id = EXCLUDED.title_id, library_id = EXCLUDED.library_id,
             file_name = EXCLUDED.file_name, size_bytes = EXCLUDED.size_bytes,
             modified_at = EXCLUDED.modified_at, edition_key = EXCLUDED.edition_key,
             edition_label = EXCLUDED.edition_label, edition_marked = EXCLUDED.edition_marked,
             edition_rank = EXCLUDED.edition_rank, resolution = EXCLUDED.resolution,
             seen_at = now()
         RETURNING id",
    )
    .bind(w.title_id)
    .bind(&w.engine)
    .bind(&w.library_id)
    .bind(&w.path)
    .bind(&w.file_name)
    .bind(w.size_bytes)
    .bind(w.modified_at)
    .bind(&w.edition_key)
    .bind(&w.edition_label)
    .bind(w.edition_marked)
    .bind(w.edition_rank)
    .bind(&w.resolution)
    .fetch_one(conn)
    .await
}

pub async fn delete_untracked(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM untracked_files WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Record the outcome of a movie folder scan.
pub async fn record_folder_scan(
    pool: &PgPool,
    roots: &[String],
    ok: bool,
    took_ms: i64,
    error: Option<&str>,
    counts: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO movie_folder_scan (id, roots, ok, last_scan_at, last_ok_at, took_ms, error, counts)
         VALUES (1, $1, $2, now(), CASE WHEN $2 THEN now() END, $3, $4, $5)
         ON CONFLICT (id) DO UPDATE SET
             roots = EXCLUDED.roots, ok = EXCLUDED.ok, last_scan_at = EXCLUDED.last_scan_at,
             last_ok_at = COALESCE(EXCLUDED.last_ok_at, movie_folder_scan.last_ok_at),
             took_ms = EXCLUDED.took_ms, error = EXCLUDED.error, counts = EXCLUDED.counts",
    )
    .bind(roots)
    .bind(ok)
    .bind(took_ms)
    .bind(error)
    .bind(Json(counts))
    .execute(pool)
    .await
    .map(|_| ())
}

pub async fn folder_scan_status(pool: &PgPool) -> Result<Option<FolderScanStatus>, sqlx::Error> {
    sqlx::query_as::<_, FolderScanStatus>(
        "SELECT roots, ok, last_scan_at, last_ok_at, took_ms, error, counts
         FROM movie_folder_scan WHERE id = 1",
    )
    .fetch_optional(pool)
    .await
}
