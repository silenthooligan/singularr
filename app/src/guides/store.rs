//! SQL over `guide_sources`, `guide_blobs` and `guide_items` (migration 0035).

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;

/// A source and the revision its catalog is at.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SourceRow {
    pub id: String,
    pub label: String,
    /// `github` or `folder`.
    pub kind: String,
    /// A repository and a branch (`TRaSH-Guides/Guides@master`), or the folder.
    pub location: String,
    /// The commit the items are of. A folder: the SHA-256 of its listing.
    pub revision: Option<String>,
    pub revised_at: Option<DateTime<Utc>>,
    pub etag: Option<String>,
    pub license: Option<String>,
    pub checked_at: Option<DateTime<Utc>>,
    pub changed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    /// The passes that failed since the last one that did not.
    pub failures: i32,
    /// A revision whose own files failed a pass. Beside it the version of the readers that
    /// failed.
    pub failed_revision: Option<String>,
    pub failed_readers: Option<i32>,
    /// The version of the readers that wrote the items.
    pub readers: Option<i32>,
    /// The keys of `metadata.json` the last pass did not know, as one line.
    pub unread: Option<String>,
}

/// The columns of a source, in the order [`SourceRow`] reads them.
const SOURCE: &str = "id, label, kind, location, revision, revised_at, etag, license, checked_at, \
                      changed_at, last_error, failures, failed_revision, failed_readers, readers, \
                      unread";

/// One source.
pub async fn source(pool: &PgPool, id: &str) -> Result<Option<SourceRow>, sqlx::Error> {
    sqlx::query_as::<_, SourceRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {SOURCE} FROM guide_sources WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Every source, by id.
pub async fn sources(pool: &PgPool) -> Result<Vec<SourceRow>, sqlx::Error> {
    sqlx::query_as::<_, SourceRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {SOURCE} FROM guide_sources ORDER BY id"
    )))
    .fetch_all(pool)
    .await
}

/// The source's row, made at the configured place when it is missing. A row that is there
/// stays as it is: a source that moved to another place keeps its old place beside its items
/// until a pass of the new place succeeds ([`revised`]).
pub async fn ensure_source(
    pool: &PgPool,
    id: &str,
    label: &str,
    kind: &str,
    location: &str,
) -> Result<SourceRow, sqlx::Error> {
    sqlx::query(
        "INSERT INTO guide_sources (id, label, kind, location) VALUES ($1, $2, $3, $4)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(label)
    .bind(kind)
    .bind(location)
    .execute(pool)
    .await?;
    sqlx::query_as::<_, SourceRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {SOURCE} FROM guide_sources WHERE id = $1"
    )))
    .bind(id)
    .fetch_one(pool)
    .await
}

/// A pass reached the source and found nothing new, in the pass's transaction. `etag` is the
/// answer about the branch to carry into the next question, when the source gave one.
pub async fn checked(
    conn: &mut PgConnection,
    id: &str,
    etag: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE guide_sources
         SET checked_at = now(), last_error = NULL, etag = COALESCE($2, etag),
             failures = 0, failed_revision = NULL, failed_readers = NULL
         WHERE id = $1",
    )
    .bind(id)
    .bind(etag)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A pass failed, in the pass's transaction. The items and the revision stay as they were.
/// `commit` names the revision when the failure is in that revision's own files: the next pass
/// of these readers stops there. A failure that names none leaves a revision named before in
/// place. Returns how many passes failed in a row, this one counted. None: the source has no
/// row.
pub async fn failed(
    conn: &mut PgConnection,
    id: &str,
    error: &str,
    commit: Option<&str>,
    readers: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar::<_, i32>(
        "UPDATE guide_sources
         SET last_error = $2, failures = LEAST(failures, 1000000) + 1,
             failed_revision = COALESCE($3::text, failed_revision),
             failed_readers = CASE WHEN $3::text IS NULL THEN failed_readers ELSE $4 END
         WHERE id = $1
         RETURNING failures",
    )
    .bind(id)
    .bind(error)
    .bind(commit)
    .bind(readers)
    .fetch_optional(conn)
    .await
}

/// Of these blob ids, the ones no stored blob has.
pub async fn missing(pool: &PgPool, shas: &[String]) -> Result<Vec<String>, sqlx::Error> {
    if shas.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT s FROM unnest($1::text[]) AS s
         WHERE NOT EXISTS (SELECT 1 FROM guide_blobs b WHERE b.sha = s)
         ORDER BY s",
    )
    .bind(shas)
    .fetch_all(pool)
    .await
}

/// Store one file by the git blob id of its bytes. A blob stored before stays as it is.
pub async fn put_blob(pool: &PgPool, sha: &str, body: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO guide_blobs (sha, body, bytes) VALUES ($1, $2, $3)
         ON CONFLICT (sha) DO NOTHING",
    )
    .bind(sha)
    .bind(body)
    .bind(i32::try_from(body.len()).unwrap_or(i32::MAX))
    .execute(pool)
    .await
    .map(|_| ())
}

/// The bodies of these blobs, by id.
pub async fn bodies(
    pool: &PgPool,
    shas: &[String],
) -> Result<HashMap<String, String>, sqlx::Error> {
    if shas.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT sha, body FROM guide_blobs WHERE sha = ANY($1)")
            .bind(shas)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().collect())
}

/// How many blobs are stored.
pub async fn blob_count(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM guide_blobs")
        .fetch_one(pool)
        .await
}

/// One item of a source's catalog as its row holds it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ItemRow {
    pub app: String,
    pub kind: String,
    pub key: String,
    pub name: String,
    pub path: String,
    /// None: no text of the file is held.
    pub blob: Option<String>,
    pub revision: String,
    pub problem: Option<String>,
}

/// The items of a source, by app, kind and path.
pub async fn items(pool: &PgPool, source: &str) -> Result<Vec<ItemRow>, sqlx::Error> {
    sqlx::query_as::<_, ItemRow>(
        "SELECT app, kind, key, name, path, blob, revision, problem
         FROM guide_items WHERE source = $1 ORDER BY app, kind, path",
    )
    .bind(source)
    .fetch_all(pool)
    .await
}

/// An item's row with its file's body, for the catalog a start reads. An item of which no
/// text is held has no blob and no body: its row's key, name and reason stand.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct StoredFile {
    pub app: String,
    pub kind: String,
    pub key: String,
    pub name: String,
    pub path: String,
    pub blob: Option<String>,
    pub body: Option<String>,
    pub problem: Option<String>,
}

/// Every item of a source's catalog with its file's body, by app, kind and path.
pub async fn files(pool: &PgPool, source: &str) -> Result<Vec<StoredFile>, sqlx::Error> {
    sqlx::query_as::<_, StoredFile>(
        "SELECT i.app, i.kind, i.key, i.name, i.path, i.blob, b.body, i.problem
         FROM guide_items i LEFT JOIN guide_blobs b ON b.sha = i.blob
         WHERE i.source = $1 ORDER BY i.app, i.kind, i.path",
    )
    .bind(source)
    .fetch_all(pool)
    .await
}

/// An item a pass writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItem {
    pub app: String,
    pub kind: String,
    pub key: String,
    pub name: String,
    pub path: String,
    /// None: no text of the file is held. The item then has its reason.
    pub blob: Option<String>,
    pub problem: Option<String>,
}

/// How a replacement changed a source's items. An item is an app, a kind and a key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Replaced {
    /// Items the source did not have.
    pub added: usize,
    /// Items whose file is another.
    pub changed: usize,
    /// Items the source no longer has.
    pub removed: usize,
}

impl Replaced {
    pub fn any(&self) -> bool {
        self.added + self.changed + self.removed > 0
    }
}

/// Replace the items of a source by those of a new revision, in the caller's transaction. An
/// item whose file did not change keeps the revision at which this installation first held it.
/// Every other item is of `revision`. Returns how the items changed.
pub async fn replace_items(
    conn: &mut PgConnection,
    source: &str,
    revision: &str,
    items: &[NewItem],
) -> Result<Replaced, sqlx::Error> {
    let before: Vec<(String, String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT app, kind, key, blob, revision FROM guide_items WHERE source = $1 FOR UPDATE",
    )
    .bind(source)
    .fetch_all(&mut *conn)
    .await?;
    let held: HashMap<(&str, &str, &str, Option<&str>), &str> = before
        .iter()
        .map(|(app, kind, key, blob, revision)| {
            (
                (app.as_str(), kind.as_str(), key.as_str(), blob.as_deref()),
                revision.as_str(),
            )
        })
        .collect();
    let was: HashMap<(&str, &str, &str), Option<&str>> = before
        .iter()
        .map(|(app, kind, key, blob, _)| {
            ((app.as_str(), kind.as_str(), key.as_str()), blob.as_deref())
        })
        .collect();
    let mut replaced = Replaced::default();
    for item in items {
        match was.get(&(item.app.as_str(), item.kind.as_str(), item.key.as_str())) {
            None => replaced.added += 1,
            Some(blob) if *blob != item.blob.as_deref() => replaced.changed += 1,
            Some(_) => {}
        }
    }
    let now: std::collections::HashSet<(&str, &str, &str)> = items
        .iter()
        .map(|i| (i.app.as_str(), i.kind.as_str(), i.key.as_str()))
        .collect();
    replaced.removed = was.keys().filter(|key| !now.contains(*key)).count();
    sqlx::query("DELETE FROM guide_items WHERE source = $1")
        .bind(source)
        .execute(&mut *conn)
        .await?;
    if items.is_empty() {
        return Ok(replaced);
    }
    let apps: Vec<&str> = items.iter().map(|i| i.app.as_str()).collect();
    let kinds: Vec<&str> = items.iter().map(|i| i.kind.as_str()).collect();
    let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
    let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
    let paths: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
    let blobs: Vec<Option<&str>> = items.iter().map(|i| i.blob.as_deref()).collect();
    let revisions: Vec<&str> = items
        .iter()
        .map(|i| {
            held.get(&(
                i.app.as_str(),
                i.kind.as_str(),
                i.key.as_str(),
                i.blob.as_deref(),
            ))
            .copied()
            .unwrap_or(revision)
        })
        .collect();
    let problems: Vec<Option<&str>> = items.iter().map(|i| i.problem.as_deref()).collect();
    sqlx::query(
        "INSERT INTO guide_items (source, app, kind, key, name, path, blob, revision, problem)
         SELECT $1, i.app, i.kind, i.key, i.name, i.path, i.blob, i.revision, i.problem
         FROM unnest($2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[],
                     $8::text[], $9::text[])
              AS i(app, kind, key, name, path, blob, revision, problem)",
    )
    .bind(source)
    .bind(&apps)
    .bind(&kinds)
    .bind(&keys)
    .bind(&names)
    .bind(&paths)
    .bind(&blobs)
    .bind(&revisions)
    .bind(&problems)
    .execute(conn)
    .await?;
    Ok(replaced)
}

/// What a pass that succeeded writes on its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revised<'a> {
    /// `github` or `folder`. Then the place the items were read from.
    pub kind: &'a str,
    pub location: &'a str,
    pub revision: &'a str,
    pub revised_at: Option<DateTime<Utc>>,
    pub etag: Option<&'a str>,
    pub license: Option<&'a str>,
    /// An item was added, changed or removed.
    pub changed: bool,
    /// The version of the readers that read the items.
    pub readers: i32,
    /// The keys of `metadata.json` the pass did not know, as one line. None: it knew them all.
    pub unread: Option<&'a str>,
}

/// The source is at a new revision, in the transaction that replaced its items. Its place
/// moves with it: a change of repository or folder shows once its pass succeeded.
pub async fn revised(
    conn: &mut PgConnection,
    id: &str,
    new: Revised<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE guide_sources
         SET kind = $2, location = $3, revision = $4, revised_at = $5, etag = $6, license = $7,
             checked_at = now(), last_error = NULL,
             changed_at = CASE WHEN $8 THEN now() ELSE changed_at END,
             failures = 0, failed_revision = NULL, failed_readers = NULL,
             readers = $9, unread = $10
         WHERE id = $1",
    )
    .bind(id)
    .bind(new.kind)
    .bind(new.location)
    .bind(new.revision)
    .bind(new.revised_at)
    .bind(new.etag)
    .bind(new.license)
    .bind(new.changed)
    .bind(new.readers)
    .bind(new.unread)
    .execute(conn)
    .await
    .map(|_| ())
}
