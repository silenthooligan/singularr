//! SQL over the table `homemovies` owns: `home_movies`, one row per recording of a home video or
//! other video library, with the library folder it was found in. The reads see the recordings
//! of active libraries only.

use super::scan::{Reading, ScannedTape};
use chrono::{DateTime, Utc};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};

/// One stored tape.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TapeRow {
    pub id: i64,
    pub library_id: String,
    /// The library folder the recording was found in; `path` is relative to it.
    pub root: String,
    pub path: String,
    pub size_bytes: i64,
    pub modified_at: Option<DateTime<Utc>>,
    pub read_title: String,
    pub read_year_from: Option<i32>,
    pub read_year_to: Option<i32>,
    pub read_uncertain: bool,
    pub read_chapters: serde_json::Value,
    pub annotation: serde_json::Value,
    pub annotated_at: Option<DateTime<Utc>>,
    pub missing_since: Option<DateTime<Utc>>,
    pub first_seen_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl TapeRow {
    /// The reading stored in the row, to compare with a fresh one.
    pub fn reading(&self) -> Reading {
        Reading {
            title: self.read_title.clone(),
            year_from: self.read_year_from,
            year_to: self.read_year_to,
            uncertain: self.read_uncertain,
            chapters: serde_json::from_value(self.read_chapters.clone()).unwrap_or_default(),
        }
    }
}

/// The recordings of active libraries, with their library's kind.
const COLUMNS: &str = "SELECT h.id, h.library_id, h.root, h.path, h.size_bytes, h.modified_at,
        h.read_title, h.read_year_from, h.read_year_to, h.read_uncertain, h.read_chapters,
        h.annotation, h.annotated_at, h.missing_since, h.first_seen_at, h.updated_at
     FROM home_movies h
     JOIN defined_libraries hl ON hl.id = h.library_id AND NOT hl.archived";

/// Every recording of the active libraries of these kinds, there or missing. The collection is
/// small, so the lists filter in memory.
pub async fn all(pool: &PgPool, kinds: &[&str]) -> Result<Vec<TapeRow>, sqlx::Error> {
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(COLUMNS);
    qb.push(" WHERE hl.definition->>'kind' = ANY(")
        .push_bind(kinds.iter().map(|k| k.to_string()).collect::<Vec<_>>())
        .push(") ORDER BY h.path, h.id");
    qb.build_query_as::<TapeRow>().fetch_all(pool).await
}

/// Every recording of one active library, there or missing.
pub async fn of_library(pool: &PgPool, library_id: &str) -> Result<Vec<TapeRow>, sqlx::Error> {
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(COLUMNS);
    qb.push(" WHERE h.library_id = ")
        .push_bind(library_id.to_string())
        .push(" ORDER BY h.path, h.id");
    qb.build_query_as::<TapeRow>().fetch_all(pool).await
}

/// Every recording of one library, there or missing, in the scan's transaction. First the library
/// takes, with their notes, the recordings of archived home video and other video libraries
/// whose file lies in one of its folders: one recording per file, the lowest id.
pub async fn of_library_in(
    conn: &mut PgConnection,
    library_id: &str,
    folders: &[String],
) -> Result<Vec<TapeRow>, sqlx::Error> {
    // Recordings of archived home video and other video libraries whose file lies in one of the
    // library's folders: by where the file is, the lowest id of each file, its root and path
    // written in the library's folder. A file the library has a row for already stays.
    sqlx::query(
        "WITH archived AS (
             SELECT h.id, CASE WHEN h.root = '/' THEN '/' || h.path
                               ELSE h.root || '/' || h.path END AS file
             FROM home_movies h JOIN defined_libraries l ON l.id = h.library_id
             WHERE l.archived AND l.definition->>'kind' IN ('homevideo', 'video')
         ), first AS (
             SELECT DISTINCT ON (file) id, file FROM archived ORDER BY file, id
         ), placed AS (
             SELECT f.id, x.folder,
                    CASE WHEN x.folder = '/' THEN substr(f.file, 2)
                         ELSE substr(f.file, length(x.folder) + 2) END AS path
             FROM first f
             CROSS JOIN LATERAL (
                 SELECT folder FROM unnest($2::text[]) AS folder
                 WHERE folder = '/' OR starts_with(f.file, folder || '/')
                 ORDER BY length(folder) DESC LIMIT 1
             ) x
         )
         UPDATE home_movies h
         SET library_id = $1, root = p.folder, path = p.path, updated_at = now()
         FROM placed p
         WHERE h.id = p.id
           AND NOT EXISTS (SELECT FROM home_movies o
                           WHERE o.library_id = $1 AND o.root = p.folder AND o.path = p.path)",
    )
    .bind(library_id)
    .bind(folders)
    .execute(&mut *conn)
    .await?;
    sqlx::query_as::<_, TapeRow>(
        "SELECT id, library_id, root, path, size_bytes, modified_at, read_title, read_year_from,
                read_year_to, read_uncertain, read_chapters, annotation, annotated_at,
                missing_since, first_seen_at, updated_at
         FROM home_movies WHERE library_id = $1 ORDER BY root, path",
    )
    .bind(library_id)
    .fetch_all(conn)
    .await
}

pub async fn get(pool: &PgPool, id: i64) -> Result<Option<TapeRow>, sqlx::Error> {
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(COLUMNS);
    qb.push(" WHERE h.id = ").push_bind(id);
    qb.build_query_as::<TapeRow>().fetch_optional(pool).await
}

pub async fn get_in(conn: &mut PgConnection, id: i64) -> Result<Option<TapeRow>, sqlx::Error> {
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(COLUMNS);
    qb.push(" WHERE h.id = ")
        .push_bind(id)
        .push(" FOR UPDATE OF h");
    qb.build_query_as::<TapeRow>().fetch_optional(conn).await
}

pub async fn insert(
    conn: &mut PgConnection,
    library_id: &str,
    root: &str,
    t: &ScannedTape,
    r: &Reading,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO home_movies (library_id, root, path, size_bytes, modified_at, read_title,
                                 read_year_from, read_year_to, read_uncertain, read_chapters)
         VALUES ($9, $10, $1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
    )
    .bind(&t.path)
    .bind(t.size_bytes)
    .bind(t.modified_at)
    .bind(&r.title)
    .bind(r.year_from)
    .bind(r.year_to)
    .bind(r.uncertain)
    .bind(Json(&r.chapters))
    .bind(library_id)
    .bind(root)
    .fetch_one(conn)
    .await
}

/// Write the file's facts and its reading into a tape that is there (again): the same path,
/// or the new path (and library folder) of a tape that was moved. The annotation stays.
pub async fn refresh(
    conn: &mut PgConnection,
    id: i64,
    root: &str,
    t: &ScannedTape,
    r: &Reading,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE home_movies SET path = $2, size_bytes = $3, modified_at = $4, read_title = $5,
                read_year_from = $6, read_year_to = $7, read_uncertain = $8, read_chapters = $9,
                root = $10, missing_since = NULL, updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(&t.path)
    .bind(t.size_bytes)
    .bind(t.modified_at)
    .bind(&r.title)
    .bind(r.year_from)
    .bind(r.year_to)
    .bind(r.uncertain)
    .bind(Json(&r.chapters))
    .bind(root)
    .execute(conn)
    .await
    .map(|_| ())
}

pub async fn mark_missing(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE home_movies SET missing_since = now(), updated_at = now()
         WHERE id = $1 AND missing_since IS NULL",
    )
    .bind(id)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Store the owner's annotation and mark the tape annotated.
pub async fn annotate(
    conn: &mut PgConnection,
    id: i64,
    annotation: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE home_movies SET annotation = $2, annotated_at = now(), updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(annotation)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Recordings of active home video libraries that are there and were never annotated.
pub async fn inbox_count(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM home_movies h
         JOIN defined_libraries hl ON hl.id = h.library_id AND NOT hl.archived
         WHERE hl.definition->>'kind' = 'homevideo'
           AND h.annotated_at IS NULL AND h.missing_since IS NULL",
    )
    .fetch_one(pool)
    .await
}

/// The recordings there and their bytes, by library.
pub async fn library_totals(
    pool: &PgPool,
) -> Result<std::collections::HashMap<String, (i64, i64)>, sqlx::Error> {
    let rows: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT library_id, count(*) FILTER (WHERE missing_since IS NULL),
                COALESCE(sum(size_bytes) FILTER (WHERE missing_since IS NULL), 0)::bigint
         FROM home_movies GROUP BY library_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, recordings, bytes)| (id, (recordings, bytes)))
        .collect())
}
