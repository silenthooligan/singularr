//! What changed in a library's folders that Singularr did not do: a file somebody put there, took
//! away, renamed or replaced. The history lists it beside Singularr's own acts.
//!
//! A path Singularr has just worked at is in the request of one of its placement acts, whatever the
//! act was: such a change is its own and has its row in the history already.

use super::store::within;
use crate::engines::access::PLACEMENT;
use serde::Serialize;
use sqlx::PgConnection;
use sqlx::types::Json;

/// How long an act of Singularr answers for its paths: a reading follows within the hour.
const OURS: &str = "2 days";
/// The files a row names; it counts them all.
const NAMED: i64 = 50;

/// One file that is not as the last reading left it.
#[derive(Debug, Serialize)]
pub struct Seen<'a> {
    pub what: &'static str,
    /// Its title's folder.
    pub folder: &'a str,
    pub season: Option<i32>,
    pub path: &'a str,
    /// Where it is now, of a renamed one.
    pub to: Option<&'a str>,
    pub size: i64,
}

/// A folder of the library was read for the first time: what was there is one row.
pub async fn first(
    conn: &mut PgConnection,
    library: &str,
    folder: &str,
    count: usize,
    bytes: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO library_outside_changes (library_id, what, folder, count, bytes)
         VALUES ($1, 'read', $2, $3, $4)",
    )
    .bind(library)
    .bind(folder)
    .bind(i32::try_from(count).unwrap_or(i32::MAX))
    .bind(bytes)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Keep what others did, a row for each title's folder and season.
pub async fn note(
    conn: &mut PgConnection,
    library: &str,
    seen: &[Seen<'_>],
) -> Result<(), sqlx::Error> {
    if seen.is_empty() {
        return Ok(());
    }
    let moved: Vec<(String, String)> = sqlx::query_as(
        "SELECT request #>> '{change,folder,from}', request #>> '{change,folder,to}' FROM acts
         WHERE integration = $1 AND updated_at > now() - $2::interval
           AND request #>> '{change,folder,to}' IS NOT NULL
           AND request #>> '{change,folder,from}' IS NOT NULL",
    )
    .bind(PLACEMENT)
    .bind(OURS)
    .fetch_all(&mut *conn)
    .await?;
    let ours = |path: &str| {
        moved
            .iter()
            .any(|(a, b)| within(a, path) || within(b, path))
    };
    let seen: Vec<&Seen<'_>> = seen
        .iter()
        .filter(|s| !ours(s.path) && !s.to.is_some_and(ours))
        .collect();
    sqlx::query(
        "WITH ours AS MATERIALIZED (
             SELECT DISTINCT s #>> '{}' AS path
             FROM acts a CROSS JOIN LATERAL
                  jsonb_path_query(a.request, 'strict $.** ? (@.type() == \"string\")') s
             WHERE a.integration = $3 AND a.updated_at > now() - $4::interval
               AND starts_with(s #>> '{}', '/')),
         theirs AS (
             SELECT x.*, regexp_replace(x.path, '^.*/', '') AS name,
                    regexp_replace(x.\"to\", '^.*/', '') AS now_name
             FROM jsonb_to_recordset($2)
                  AS x (what text, folder text, season int, path text, \"to\" text, size bigint)
             WHERE NOT EXISTS (SELECT FROM ours o WHERE o.path IN (x.path, x.\"to\")))
         INSERT INTO library_outside_changes (library_id, what, folder, season, files, count, bytes)
         SELECT $1, t.what, t.folder, t.season,
                (SELECT jsonb_agg(f.file ORDER BY f.name)
                 FROM (SELECT n.name, jsonb_strip_nulls(jsonb_build_object(
                                  'name', n.name, 'to', n.now_name)) AS file
                       FROM theirs n
                       WHERE n.what = t.what AND n.folder = t.folder
                         AND n.season IS NOT DISTINCT FROM t.season
                       ORDER BY n.name LIMIT $5) f),
                count(*), sum(t.size)::bigint
         FROM theirs t GROUP BY t.what, t.folder, t.season
         ORDER BY t.folder, t.season, t.what",
    )
    .bind(library)
    .bind(Json(seen))
    .bind(PLACEMENT)
    .bind(OURS)
    .bind(NAMED)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Give the rows of a folder its title, before a folder without files is forgotten.
pub async fn name(conn: &mut PgConnection, library: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_outside_changes o SET tmdb_id = l.tmdb_id, title = l.title, year = l.year
         FROM library_folders l
         WHERE o.library_id = $1 AND l.library_id = $1 AND l.folder = o.folder
           AND o.tmdb_id IS NULL AND l.tmdb_id IS NOT NULL",
    )
    .bind(library)
    .execute(conn)
    .await
    .map(|_| ())
}
