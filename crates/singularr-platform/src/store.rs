//! SQL over the platform's tables: `events` and `api_keys`, plus the two health questions.

use super::model::{ApiKeyInfo, Area, Event, EventQuery, Grant, Paging};
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

/// Serializes every transaction that appends to the journal, so ids are committed in order.
const JOURNAL_LOCK: i64 = 0x4d51_4a52_4e4c;

/// What a writer is told when another session holds the journal's lock past the wait.
pub const JOURNAL_HELD: &str =
    "Another database session holds the journal's lock: the change was not saved. Try again.";

/// Whether an error is PostgreSQL's `lock_timeout` (55P03, lock_not_available).
pub fn lock_timed_out(e: &sqlx::Error) -> bool {
    e.as_database_error().and_then(|d| d.code()).as_deref() == Some("55P03")
}

/// Take the journal's lock for the transaction, waiting at most `wait`. The transaction's own
/// `lock_timeout` is as it was afterwards. A wait that runs out is [`JOURNAL_HELD`], and the
/// transaction is then aborted.
async fn lock_journal(
    conn: &mut PgConnection,
    wait: std::time::Duration,
) -> Result<(), sqlx::Error> {
    let millis = wait.as_millis().clamp(1, i32::MAX as u128);
    // One round trip: keep the setting, bound the wait, take the lock, put the setting back.
    let statement = format!(
        "SELECT set_config('singularr.lock_timeout_before', current_setting('lock_timeout'), true);
         SET LOCAL lock_timeout = {millis};
         SELECT pg_advisory_xact_lock({JOURNAL_LOCK});
         SELECT set_config('lock_timeout', current_setting('singularr.lock_timeout_before'), true);"
    );
    match sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
        .execute(&mut *conn)
        .await
    {
        Ok(_) => Ok(()),
        Err(e) if lock_timed_out(&e) => {
            tracing::warn!("{JOURNAL_HELD}");
            Err(sqlx::Error::InvalidArgument(JOURNAL_HELD.to_string()))
        }
        Err(e) => Err(e),
    }
}

pub async fn ping(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1").execute(pool).await.map(|_| ())
}

/// Versions of the migrations the database has applied, in order.
pub async fn applied_migrations(pool: &PgPool) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT version FROM _sqlx_migrations WHERE success ORDER BY version",
    )
    .fetch_all(pool)
    .await
}

/// An event that is not stored yet.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub kind: String,
    pub subject_type: String,
    pub subject_id: String,
    pub actor: String,
    pub cause: Option<i64>,
    pub body: serde_json::Value,
}

const EVENT_COLUMNS: &str = "id, at, kind, subject_type, subject_id, actor, cause, body";

/// Append events, in order, inside the caller's transaction. Returns them with their ids. The
/// journal's lock is waited for at most `wait` ([`JOURNAL_HELD`] after that).
pub async fn append_events(
    conn: &mut PgConnection,
    events: &[NewEvent],
    wait: std::time::Duration,
) -> Result<Vec<Event>, sqlx::Error> {
    if events.is_empty() {
        return Ok(Vec::new());
    }
    lock_journal(conn, wait).await?;
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    let subject_types: Vec<&str> = events.iter().map(|e| e.subject_type.as_str()).collect();
    let subject_ids: Vec<&str> = events.iter().map(|e| e.subject_id.as_str()).collect();
    let actors: Vec<&str> = events.iter().map(|e| e.actor.as_str()).collect();
    let causes: Vec<Option<i64>> = events.iter().map(|e| e.cause).collect();
    let bodies: Vec<String> = events.iter().map(|e| e.body.to_string()).collect();
    sqlx::query_as::<_, Event>(
        "INSERT INTO events (kind, subject_type, subject_id, actor, cause, body)
         SELECT t.kind, t.subject_type, t.subject_id, t.actor, t.cause, t.body::jsonb
         FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::bigint[], $6::text[])
              WITH ORDINALITY AS t(kind, subject_type, subject_id, actor, cause, body, ord)
         ORDER BY t.ord
         RETURNING id, at, kind, subject_type, subject_id, actor, cause, body",
    )
    .bind(kinds)
    .bind(subject_types)
    .bind(subject_ids)
    .bind(actors)
    .bind(causes)
    .bind(bodies)
    .fetch_all(&mut *conn)
    .await
    .map(|mut rows| {
        rows.sort_by_key(|e| e.id);
        rows
    })
}

/// The kinds of subject whose events only the owner reads: the keys' (`key_created`,
/// `key_revoked`) and the owner's sign-in (the account and its codes, the sessions). A key reads
/// none of them, in the list of events, the journal or the stream (`api::hidden_for`).
pub const OWNER_ONLY_SUBJECTS: &[&str] = &[
    "key",
    "owner_account",
    "owner_session",
    "recording_run",
    "native_replacement",
    "native_files",
    "request_viewer",
];

/// Project before filtering, counting or ordering, so a search cannot recover an audit
/// identity that the response would hide.
fn events_from(qb: &mut QueryBuilder<Postgres>, caller: Option<&super::auth::Caller>) {
    let Some(caller @ super::auth::Caller::Key { id, .. }) = caller else {
        qb.push(" FROM events");
        return;
    };
    qb.push(" FROM (SELECT id, at, kind, subject_type, subject_id, cause, body, CASE ");
    if !caller.allows(super::model::Need::read(Area::Settings)) {
        qb.push("WHEN actor LIKE 'user:%' THEN 'user:Owner' ");
    }
    qb.push("WHEN actor LIKE 'key:%' AND actor NOT LIKE ")
        .push_bind(format!("key:{id}:%"))
        .push(" THEN 'key:API key' ELSE actor END AS actor FROM events WHERE subject_type <> ALL(")
        .push_bind(
            OWNER_ONLY_SUBJECTS
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<String>>(),
        )
        .push(")) visible");
}

fn event_filters(qb: &mut QueryBuilder<Postgres>, q: &EventQuery) {
    qb.push(" WHERE true");
    if let Some(kind) = q.kind.as_deref().filter(|k| !k.trim().is_empty()) {
        let kinds: Vec<String> = kind
            .split(',')
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect();
        qb.push(" AND kind = ANY(").push_bind(kinds).push(")");
    }
    if let Some(v) = q.subject_type.as_deref().filter(|v| !v.is_empty()) {
        qb.push(" AND subject_type = ").push_bind(v.to_string());
    }
    if let Some(v) = q.subject_id.as_deref().filter(|v| !v.is_empty()) {
        qb.push(" AND subject_id = ").push_bind(v.to_string());
    }
    if let Some(v) = q.actor.as_deref().filter(|v| !v.is_empty()) {
        qb.push(" AND actor = ").push_bind(v.to_string());
    }
    let mut title = q.title;
    if let Some((kind, id)) = q.subject.as_deref().and_then(|s| s.split_once(':')) {
        match (kind.trim(), id.trim().parse::<i64>()) {
            // A title's history covers its copies and downloads too.
            ("title", Ok(id)) => title = Some(id),
            (kind, _) => {
                qb.push(" AND subject_type = ")
                    .push_bind(kind.to_string())
                    .push(" AND subject_id = ")
                    .push_bind(id.trim().to_string());
            }
        }
    }
    if let Some(title) = title {
        qb.push(" AND ((subject_type = 'title' AND subject_id = ")
            .push_bind(title.to_string())
            .push(") OR body ->> 'title_id' = ")
            .push_bind(title.to_string())
            .push(")");
    }
    if let Some(after) = q.after {
        qb.push(" AND id > ").push_bind(after);
    }
    if let Some(before) = q.before {
        qb.push(" AND id < ").push_bind(before);
    }
}

pub async fn list_events(
    pool: &PgPool,
    q: &EventQuery,
    paging: Paging,
) -> Result<(Vec<Event>, i64), sqlx::Error> {
    list_events_hiding(pool, q, paging, None).await
}

/// [`list_events`] as `caller` reads it: a key reads none of the events about
/// [`OWNER_ONLY_SUBJECTS`].
pub async fn list_events_hiding(
    pool: &PgPool,
    q: &EventQuery,
    paging: Paging,
    caller: Option<&super::auth::Caller>,
) -> Result<(Vec<Event>, i64), sqlx::Error> {
    let mut count = QueryBuilder::<Postgres>::new("SELECT count(*)");
    events_from(&mut count, caller);
    event_filters(&mut count, q);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut list = QueryBuilder::<Postgres>::new(format!("SELECT {EVENT_COLUMNS}"));
    events_from(&mut list, caller);
    event_filters(&mut list, q);
    let ascending = q
        .order
        .as_deref()
        .is_some_and(|o| o.eq_ignore_ascii_case("asc"));
    list.push(if ascending {
        " ORDER BY id ASC"
    } else {
        " ORDER BY id DESC"
    });
    list.push(" LIMIT ")
        .push_bind(paging.limit())
        .push(" OFFSET ")
        .push_bind(paging.offset());
    let rows = list.build_query_as::<Event>().fetch_all(pool).await?;
    Ok((rows, total))
}

/// Events after an id, oldest first. The stream replays from here.
pub async fn events_after(
    pool: &PgPool,
    after: i64,
    limit: i64,
) -> Result<Vec<Event>, sqlx::Error> {
    sqlx::query_as::<_, Event>(
        "SELECT id, at, kind, subject_type, subject_id, actor, cause, body
         FROM events WHERE id > $1 ORDER BY id ASC LIMIT $2",
    )
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The Journal page's reading of the journal: newest first, below an id, of these kinds and
/// actors (none: all), with these words in the kind, the subject, the actor or the body.
pub async fn find_events(
    pool: &PgPool,
    kinds: &[String],
    actors: &[String],
    words: Option<&str>,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Event>, sqlx::Error> {
    find_events_hiding(pool, kinds, actors, words, before, limit, None).await
}

/// [`find_events`] as `caller` reads it: a key reads none of the events about
/// [`OWNER_ONLY_SUBJECTS`].
pub async fn find_events_hiding(
    pool: &PgPool,
    kinds: &[String],
    actors: &[String],
    words: Option<&str>,
    before: Option<i64>,
    limit: i64,
    caller: Option<&super::auth::Caller>,
) -> Result<Vec<Event>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(format!("SELECT {EVENT_COLUMNS}"));
    events_from(&mut qb, caller);
    qb.push(" WHERE true");
    if !kinds.is_empty() {
        qb.push(" AND kind = ANY(")
            .push_bind(kinds.to_vec())
            .push(")");
    }
    if !actors.is_empty() {
        qb.push(" AND actor = ANY(")
            .push_bind(actors.to_vec())
            .push(")");
    }
    if let Some(words) = words.map(str::trim).filter(|w| !w.is_empty()) {
        let pattern = format!(
            "%{}%",
            words
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        qb.push(" AND (kind ILIKE ")
            .push_bind(pattern.clone())
            .push(" OR subject_id ILIKE ")
            .push_bind(pattern.clone())
            .push(" OR actor ILIKE ")
            .push_bind(pattern.clone())
            .push(" OR body::text ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(before) = before {
        qb.push(" AND id < ").push_bind(before);
    }
    qb.push(" ORDER BY id DESC LIMIT ").push_bind(limit);
    qb.build_query_as::<Event>().fetch_all(pool).await
}

/// The newest events about these subjects of one type, at most `limit`, oldest first.
pub async fn subject_events(
    pool: &PgPool,
    subject_type: &str,
    subject_ids: &[String],
    limit: i64,
) -> Result<Vec<Event>, sqlx::Error> {
    if subject_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, Event>(
        "SELECT * FROM (
             SELECT id, at, kind, subject_type, subject_id, actor, cause, body
             FROM events WHERE subject_type = $1 AND subject_id = ANY($2)
             ORDER BY id DESC LIMIT $3
         ) newest ORDER BY id ASC",
    )
    .bind(subject_type)
    .bind(subject_ids.to_vec())
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn latest_event_id(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT COALESCE(max(id), 0) FROM events")
        .fetch_one(pool)
        .await
}

pub async fn count_events(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM events")
        .fetch_one(pool)
        .await
}

// API keys ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ApiKeyRow {
    pub id: i64,
    pub name: String,
    pub prefix: String,
    pub sha256: String,
    /// The scopes of a key made before grants; `read` alone for one made since. A key without
    /// `read` is refused every route.
    pub scopes: Vec<String>,
    /// What it may do beyond reading (migration 0036), as stored: read per row ([`Self::grants`]),
    /// so that one row that does not read breaks no listing.
    pub grants: serde_json::Value,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl ApiKeyRow {
    /// It reads: every key made since grants, and a key made before them with `read`.
    pub fn reads(&self) -> bool {
        self.scopes.iter().any(|s| s == "read")
    }

    /// Its grants. `None` when they do not read as grants (an area of a later version, a hand
    /// edit) or name `all` with actions, which no key is made with: such a key is refused every
    /// route.
    pub fn grants(&self) -> Option<Vec<Grant>> {
        serde_json::from_value::<Vec<Grant>>(self.grants.clone())
            .ok()
            .filter(|gs| {
                !gs.iter()
                    .any(|g| g.area == Area::All && g.actions.is_some())
            })
    }

    pub fn info(&self) -> ApiKeyInfo {
        let grants = self.grants();
        ApiKeyInfo {
            id: self.id,
            name: self.name.clone(),
            prefix: self.prefix.clone(),
            grants_valid: grants.is_some(),
            grants: grants.unwrap_or_default(),
            reads: self.reads(),
            created_by: self.created_by.clone(),
            created_at: self.created_at,
            last_used: self.last_used,
            revoked_at: self.revoked_at,
        }
    }
}

const KEY_COLUMNS: &str =
    "id, name, prefix, sha256, scopes, grants, created_by, created_at, last_used, revoked_at";

/// A new key: it reads (`scopes` is `read`) and holds `grants`.
pub async fn insert_api_key(
    conn: &mut PgConnection,
    name: &str,
    prefix: &str,
    sha256: &str,
    grants: &[Grant],
    created_by: &str,
) -> Result<ApiKeyRow, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO api_keys (name, prefix, sha256, scopes, grants, created_by)
         VALUES ($1, $2, $3, ARRAY['read'], $4, $5)
         RETURNING {KEY_COLUMNS}"
    )))
    .bind(name)
    .bind(prefix)
    .bind(sha256)
    .bind(sqlx::types::Json(grants))
    .bind(created_by)
    .fetch_one(conn)
    .await
}

pub async fn list_api_keys(pool: &PgPool) -> Result<Vec<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {KEY_COLUMNS} FROM api_keys ORDER BY revoked_at IS NOT NULL, created_at DESC"
    )))
    .fetch_all(pool)
    .await
}

/// The key with this id, revoked or not.
pub async fn api_key(pool: &PgPool, id: i64) -> Result<Option<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {KEY_COLUMNS} FROM api_keys WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Hold an active key's current grants through a local commit. Revocation
/// either wins the row first or waits until the caller finishes.
pub async fn active_key_locked(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {KEY_COLUMNS} FROM api_keys WHERE id = $1 AND revoked_at IS NULL FOR SHARE"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// The key with this prefix, revoked or not. The caller compares the hash.
pub async fn api_key_by_prefix(
    pool: &PgPool,
    prefix: &str,
) -> Result<Option<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {KEY_COLUMNS} FROM api_keys WHERE prefix = $1"
    )))
    .bind(prefix)
    .fetch_optional(pool)
    .await
}

/// Mark a key revoked. `None` when there is no such key or it was revoked before.
pub async fn revoke_api_key(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(sqlx::AssertSqlSafe(format!(
        "UPDATE api_keys SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL
         RETURNING {KEY_COLUMNS}"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Record that a key was used, at most once a minute per key.
pub async fn touch_api_key(pool: &PgPool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE api_keys SET last_used = now()
         WHERE id = $1 AND (last_used IS NULL OR last_used < now() - interval '1 minute')",
    )
    .bind(id)
    .execute(pool)
    .await
    .map(|_| ())
}
