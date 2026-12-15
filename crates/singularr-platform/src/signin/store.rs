//! SQL over the sign-in's tables (migration 0077): `owner_account`, `owner_sessions`,
//! `owner_recovery_codes`, `owner_devices` and `owner_codes`. Every token and code is bound as
//! its digest; nothing here sees one in the clear.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AccountRow {
    pub email: String,
    pub password_hash: String,
    pub password_changed_at: DateTime<Utc>,
    pub totp_key: Option<Vec<u8>>,
    pub totp_pending: Option<Vec<u8>>,
    pub totp_last_step: Option<i64>,
}

const ACCOUNT: &str = "SELECT email, password_hash, password_changed_at, totp_key, totp_pending, \
    totp_last_step FROM owner_account WHERE id = 1";

pub async fn account(pool: &PgPool) -> Result<Option<AccountRow>, sqlx::Error> {
    sqlx::query_as::<_, AccountRow>(ACCOUNT)
        .fetch_optional(pool)
        .await
}

/// The account, held for the transaction: two changes of it never interleave.
pub async fn account_for_update(
    conn: &mut PgConnection,
) -> Result<Option<AccountRow>, sqlx::Error> {
    sqlx::query_as::<_, AccountRow>(
        "SELECT email, password_hash, password_changed_at, totp_key, totp_pending, \
         totp_last_step FROM owner_account WHERE id = 1 FOR UPDATE",
    )
    .fetch_optional(conn)
    .await
}

/// Make the account. `false` when one exists.
pub async fn create_account(
    conn: &mut PgConnection,
    email: &str,
    password_hash: &str,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let made = sqlx::query(
        "INSERT INTO owner_account (id, email, password_hash, password_changed_at, created_at)
         VALUES (1, $1, $2, $3, $3) ON CONFLICT (id) DO NOTHING",
    )
    .bind(email)
    .bind(password_hash)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(made.rows_affected() == 1)
}

pub async fn set_password(
    conn: &mut PgConnection,
    password_hash: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE owner_account SET password_hash = $1, password_changed_at = $2 WHERE id = 1",
    )
    .bind(password_hash)
    .bind(now)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A hash made again under the parameters in force, when the stored one is the same as read.
pub async fn rehash(pool: &PgPool, old: &str, new: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE owner_account SET password_hash = $2 WHERE id = 1 AND password_hash = $1")
        .bind(old)
        .bind(new)
        .execute(pool)
        .await
        .map(|_| ())
}

pub async fn set_totp_pending(pool: &PgPool, key: Option<&[u8]>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE owner_account SET totp_pending = $1 WHERE id = 1")
        .bind(key)
        .execute(pool)
        .await
        .map(|_| ())
}

/// The second factor on with `key`, its first code's step taken.
pub async fn totp_on(conn: &mut PgConnection, key: &[u8], step: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE owner_account SET totp_key = $1, totp_pending = NULL, totp_last_step = $2
         WHERE id = 1",
    )
    .bind(key)
    .bind(step)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The second factor off: its key, its pending key, its last step and the recovery codes go.
pub async fn totp_off(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE owner_account SET totp_key = NULL, totp_pending = NULL, totp_last_step = NULL
         WHERE id = 1",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM owner_recovery_codes")
        .execute(conn)
        .await
        .map(|_| ())
}

/// Take a step: `false` when a step at or after it was taken already (a replay, or two sign-ins
/// with one code at once).
pub async fn take_step(conn: &mut PgConnection, step: i64) -> Result<bool, sqlx::Error> {
    let taken = sqlx::query(
        "UPDATE owner_account SET totp_last_step = $1
         WHERE id = 1 AND totp_key IS NOT NULL
           AND (totp_last_step IS NULL OR totp_last_step < $1)",
    )
    .bind(step)
    .execute(conn)
    .await?;
    Ok(taken.rows_affected() == 1)
}

pub async fn replace_recovery_codes(
    conn: &mut PgConnection,
    digests: &[String],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM owner_recovery_codes")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO owner_recovery_codes (code_sha256, made_at)
         SELECT d, $2 FROM unnest($1::text[]) AS d",
    )
    .bind(digests)
    .bind(now)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Use a recovery code: `true` when it was there, and it is gone.
pub async fn use_recovery_code(conn: &mut PgConnection, digest: &str) -> Result<bool, sqlx::Error> {
    let used = sqlx::query("DELETE FROM owner_recovery_codes WHERE code_sha256 = $1")
        .bind(digest)
        .execute(conn)
        .await?;
    Ok(used.rows_affected() == 1)
}

pub async fn recovery_codes_left(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM owner_recovery_codes")
        .fetch_one(pool)
        .await
}

// Codes -------------------------------------------------------------------------------------------

/// The one code of a kind, replacing any earlier one.
pub async fn put_code(
    conn: &mut PgConnection,
    kind: &str,
    digest: &str,
    now: DateTime<Utc>,
    expires: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO owner_codes (kind, code_sha256, made_at, expires_at) VALUES ($1, $2, $3, $4)
         ON CONFLICT (kind) DO UPDATE SET code_sha256 = EXCLUDED.code_sha256,
             made_at = EXCLUDED.made_at, expires_at = EXCLUDED.expires_at",
    )
    .bind(kind)
    .bind(digest)
    .bind(now)
    .bind(expires)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Use the code of a kind: `true` when `digest` is it and it has not expired. It is gone either
/// way once it matched: a code works once.
pub async fn use_code(
    conn: &mut PgConnection,
    kind: &str,
    digest: &str,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let row: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        "DELETE FROM owner_codes WHERE kind = $1 AND code_sha256 = $2 RETURNING expires_at",
    )
    .bind(kind)
    .bind(digest)
    .fetch_optional(conn)
    .await?;
    Ok(matches!(row, Some(expires) if expires.is_none_or(|e| e > now)))
}

pub async fn drop_code(pool: &PgPool, kind: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM owner_codes WHERE kind = $1")
        .bind(kind)
        .execute(pool)
        .await
        .map(|_| ())
}

// Sessions ----------------------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionRow {
    pub id: i64,
    pub csrf_sha256: String,
    pub started_at: DateTime<Utc>,
    pub seen_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub browser: String,
    pub address: String,
}

const SESSION: &str = "id, csrf_sha256, started_at, seen_at, ends_at, browser, address";

pub async fn insert_session(
    conn: &mut PgConnection,
    token_digest: &str,
    csrf_digest: &str,
    now: DateTime<Utc>,
    ends: DateTime<Utc>,
    browser: &str,
    address: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO owner_sessions
             (token_sha256, csrf_sha256, started_at, seen_at, ends_at, browser, address)
         VALUES ($1, $2, $3, $3, $4, $5, $6) RETURNING id",
    )
    .bind(token_digest)
    .bind(csrf_digest)
    .bind(now)
    .bind(ends)
    .bind(browser)
    .bind(address)
    .fetch_one(conn)
    .await
}

/// A session found by its token's digest, with the account's address.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Found {
    pub id: i64,
    pub csrf_sha256: String,
    pub seen_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub email: String,
}

pub async fn session_by_token(
    pool: &PgPool,
    token_digest: &str,
) -> Result<Option<Found>, sqlx::Error> {
    sqlx::query_as::<_, Found>(
        "SELECT s.id, s.csrf_sha256, s.seen_at, s.ends_at, a.email
         FROM owner_sessions s CROSS JOIN owner_account a
         WHERE s.token_sha256 = $1 AND a.id = 1",
    )
    .bind(token_digest)
    .fetch_optional(pool)
    .await
}

/// Record a use, at most once a minute.
pub async fn touch_session(pool: &PgPool, id: i64, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE owner_sessions SET seen_at = $2
         WHERE id = $1 AND seen_at < $2 - interval '1 minute'",
    )
    .bind(id)
    .bind(now)
    .execute(pool)
    .await
    .map(|_| ())
}

pub async fn sessions(pool: &PgPool) -> Result<Vec<SessionRow>, sqlx::Error> {
    sqlx::query_as::<_, SessionRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {SESSION} FROM owner_sessions ORDER BY seen_at DESC, id DESC"
    )))
    .fetch_all(pool)
    .await
}

/// Whether a session is still there, held for the transaction: it cannot end before the
/// transaction does.
pub async fn session_held(conn: &mut PgConnection, id: i64) -> Result<bool, sqlx::Error> {
    let held: Option<i64> =
        sqlx::query_scalar("SELECT id FROM owner_sessions WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(conn)
            .await?;
    Ok(held.is_some())
}

/// End one session: `true` when it was there.
pub async fn end_session(conn: &mut PgConnection, id: i64) -> Result<bool, sqlx::Error> {
    let ended = sqlx::query("DELETE FROM owner_sessions WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(ended.rows_affected() == 1)
}

/// End every session but `keep`: how many ended.
pub async fn end_sessions_but(
    conn: &mut PgConnection,
    keep: Option<i64>,
) -> Result<u64, sqlx::Error> {
    let ended = sqlx::query("DELETE FROM owner_sessions WHERE $1::bigint IS NULL OR id <> $1")
        .bind(keep)
        .execute(conn)
        .await?;
    Ok(ended.rows_affected())
}

/// Sessions past either limit go.
pub async fn prune_sessions(
    pool: &PgPool,
    now: DateTime<Utc>,
    idle_since: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let pruned = sqlx::query("DELETE FROM owner_sessions WHERE ends_at <= $1 OR seen_at <= $2")
        .bind(now)
        .bind(idle_since)
        .execute(pool)
        .await?;
    Ok(pruned.rows_affected())
}

// Known devices -----------------------------------------------------------------------------------

/// Whether a device token is known (made within the year), recording its use.
pub async fn known_device(
    pool: &PgPool,
    digest: &str,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let seen = sqlx::query(
        "UPDATE owner_devices SET seen_at = $2
         WHERE token_sha256 = $1 AND made_at > $2 - interval '365 days'",
    )
    .bind(digest)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(seen.rows_affected() == 1)
}

pub async fn add_device(
    conn: &mut PgConnection,
    digest: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO owner_devices (token_sha256, made_at, seen_at) VALUES ($1, $2, $2)
         ON CONFLICT (token_sha256) DO UPDATE SET seen_at = EXCLUDED.seen_at",
    )
    .bind(digest)
    .bind(now)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Forget every known device but `keep`.
pub async fn forget_devices_but(
    conn: &mut PgConnection,
    keep: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM owner_devices WHERE $1::text IS NULL OR token_sha256 <> $1")
        .bind(keep)
        .execute(conn)
        .await
        .map(|_| ())
}
