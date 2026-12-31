//! What the owner sees of the reading and says to it: the folders without a title, the title of
//! one, and that a folder which lost most of its files did lose them.

use crate::metadata::record::TitleRecord;
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use utoipa::ToSchema;

/// The folders one answer lists.
const LISTED: i64 = 500;

/// What a library holds, as Singularr read it.
#[derive(Debug, Clone, Default, PartialEq, sqlx::FromRow)]
pub struct Totals {
    pub files: i64,
    pub bytes: i64,
    /// Folders without a title.
    pub unnamed: i64,
    /// Videos that could not be read.
    pub unread: i64,
}

pub async fn totals(pool: &PgPool) -> Result<HashMap<String, Totals>, sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct Row {
        library_id: String,
        #[sqlx(flatten)]
        totals: Totals,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT f.library_id, count(*) AS files, sum(f.size_bytes)::bigint AS bytes,
                (SELECT count(*) FROM library_folders l
                 WHERE l.library_id = f.library_id AND l.named_by IS NULL) AS unnamed,
                count(*) FILTER (WHERE f.problem IS NOT NULL) AS unread
         FROM library_files f GROUP BY f.library_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.library_id, r.totals)).collect())
}

/// A folder of a library and the title its files belong to.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TitleFolder {
    /// The folder, or a video that lies in none of its own.
    pub folder: String,
    /// The videos in it.
    pub files: i64,
    pub tmdb_id: Option<i64>,
    pub title: Option<String>,
    pub year: Option<i32>,
    /// The owner said which title it is, or that it is none.
    pub chosen: bool,
    /// Why it has no title.
    pub problem: Option<String>,
}

const FOLDER: &str = "SELECT l.folder,
        (SELECT count(*) FROM library_files f
         WHERE f.library_id = l.library_id AND f.folder = l.folder) AS files,
        l.tmdb_id, l.title, l.year, l.named_by IS NOT DISTINCT FROM 'owner' AS chosen, l.problem
    FROM library_folders l WHERE l.library_id = $1";

/// The folders without a title, then those the owner decided on.
pub async fn folders(pool: &PgPool, library: &str) -> Result<Vec<TitleFolder>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FOLDER} AND (l.named_by IS NULL OR l.named_by = 'owner')
         ORDER BY l.named_by IS NOT NULL, l.folder LIMIT $2"
    )))
    .bind(library)
    .bind(LISTED)
    .fetch_all(pool)
    .await
}

/// A video of a library Singularr could not read.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct UnreadFile {
    pub path: String,
    /// Why.
    pub problem: String,
    pub tmdb_id: Option<i64>,
    pub title: Option<String>,
    pub year: Option<i32>,
}

/// The videos of a library that could not be read.
pub async fn unread(pool: &PgPool, library: &str) -> Result<Vec<UnreadFile>, sqlx::Error> {
    sqlx::query_as(
        "SELECT f.path, f.problem, l.tmdb_id, l.title, l.year FROM library_files f
         LEFT JOIN library_folders l ON l.library_id = f.library_id AND l.folder = f.folder
         WHERE f.library_id = $1 AND f.problem IS NOT NULL ORDER BY f.path LIMIT $2",
    )
    .bind(library)
    .bind(LISTED)
    .fetch_all(pool)
    .await
}

/// What the owner says of a folder.
pub enum Word<'a> {
    /// It holds this title.
    Title(&'a TitleRecord),
    /// It holds none: extras, a home video.
    None,
    /// Singularr finds out by itself.
    Automatic,
}

/// Take the owner's word. `None`: the library has no such folder.
pub async fn say(
    conn: &mut PgConnection,
    library: &str,
    folder: &str,
    word: Word<'_>,
    actor: &str,
) -> Result<Option<TitleFolder>, sqlx::Error> {
    let title = match &word {
        Word::Title(t) => Some(*t),
        Word::None | Word::Automatic => None,
    };
    sqlx::query(
        "UPDATE library_folders SET tmdb_id = $3, tvdb_id = $4, imdb_id = $5, title = $6, year = $7,
                named_by = CASE WHEN $8 THEN NULL ELSE 'owner' END, problem = NULL, asked_at = NULL,
                set_by = CASE WHEN $8 THEN NULL ELSE $9 END, changed_at = now()
         WHERE library_id = $1 AND folder = $2",
    )
    .bind(library)
    .bind(folder)
    .bind(title.map(|t| t.tmdb))
    .bind(title.and_then(|t| t.tvdb))
    .bind(title.and_then(|t| t.imdb.clone()))
    .bind(title.map(|t| t.title.clone()))
    .bind(title.and_then(|t| t.year))
    .bind(matches!(word, Word::Automatic))
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{FOLDER} AND l.folder = $2")))
        .bind(library)
        .bind(folder)
        .fetch_optional(conn)
        .await
}

/// The folder that lost its files did: the next reading takes it as it is.
pub async fn accept(conn: &mut PgConnection, library: &str) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "UPDATE library_places SET inode = refused, refused = NULL, read_at = coalesce(read_at, now())
         WHERE library_id = $1 AND refused IS NOT NULL",
    )
    .bind(library)
    .execute(conn)
    .await
    .map(|r| r.rows_affected() > 0)
}
