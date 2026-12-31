//! A person's own devices, told about their own requests (Web Push, migration 0165).
//!
//! - The request site reads its viewer's devices and writes what the viewer chose. The database
//!   judges both against the session. The address of a device is written once and never read back.
//! - The full process announces a device that was turned on, and sends what waits
//!   (`notify::service`).
use crate::core::journal::{Journal, event};
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::PgPool;

/// A device as its owner sees it in the list. `mark` is the SHA-256 of its address.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ViewerDevice {
    pub id: i64,
    pub name: String,
    pub mark: String,
    pub created_at: DateTime<Utc>,
    pub last_at: Option<DateTime<Utc>>,
    pub last_ok: Option<bool>,
}

/// What a person can do about their devices.
#[derive(Debug, Clone, Default)]
pub struct Devices {
    /// What a browser subscribes with. None: this person is told nothing here.
    pub key: Option<String>,
    pub mine: Vec<ViewerDevice>,
}

/// A browser's subscription, and what the list calls it.
#[derive(Debug, Clone, Copy)]
pub struct Given<'a> {
    pub name: &'a str,
    pub endpoint: &'a str,
    pub p256dh: &'a str,
    pub auth: &'a str,
    /// The request site's own address.
    pub origin: &'a str,
}

pub async fn of_session(pool: &PgPool, token: &str) -> Result<Devices, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let key = sqlx::query_scalar("SELECT public_key FROM face_push_key")
        .fetch_optional(&mut *tx)
        .await?;
    let mine =
        sqlx::query_as("SELECT * FROM face_request_devices ORDER BY created_at DESC, id DESC")
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(Devices { key, mine })
}

/// One choice of the signed-in person. False: the database refused it.
async fn choose(
    pool: &PgPool,
    token: &str,
    action: &str,
    device: Option<i64>,
    given: Option<Given<'_>>,
) -> Result<bool, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let made = sqlx::query(
        "INSERT INTO request_device_choices (action, device, name, endpoint, p256dh, auth, origin)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(action)
    .bind(device)
    .bind(given.map(|g| g.name))
    .bind(given.map(|g| g.endpoint))
    .bind(given.map(|g| g.p256dh))
    .bind(given.map(|g| g.auth))
    .bind(given.map(|g| g.origin))
    .execute(&mut *tx)
    .await;
    match made {
        Ok(_) => {
            tx.commit().await?;
            Ok(true)
        }
        Err(sqlx::Error::Database(e))
            if matches!(
                e.code().as_deref(),
                Some("28000" | "23502" | "23514" | "55P03")
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Turn a device on for the signed-in person. It gets a first notice that says so.
pub async fn turn_on(pool: &PgPool, token: &str, given: Given<'_>) -> Result<bool, sqlx::Error> {
    choose(pool, token, "on", None, Some(given)).await
}

/// Turn one of the person's own devices off. One that is gone already is off.
pub async fn turn_off(pool: &PgPool, token: &str, id: i64) -> Result<bool, sqlx::Error> {
    choose(pool, token, "off", Some(id), None).await
}

/// Ask for a test on one of the person's own devices.
pub async fn test(pool: &PgPool, token: &str, id: i64) -> Result<bool, sqlx::Error> {
    choose(pool, token, "test", Some(id), None).await
}

/// Record the devices turned on since the last run. Returns whether a notice waits to be sent now.
pub async fn publish(pool: &PgPool, journal: &Journal) -> Result<bool, sqlx::Error> {
    let fresh: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM request_devices WHERE announced_at IS NULL)",
    )
    .fetch_one(pool)
    .await?;
    if fresh {
        let mut tx = journal.begin(pool).await?;
        let on: Vec<(i64, String)> = sqlx::query_as(
            "UPDATE request_devices SET announced_at=clock_timestamp()
             WHERE announced_at IS NULL RETURNING id, name",
        )
        .fetch_all(tx.conn())
        .await?;
        for (id, name) in on {
            tx.append_one(event(
                "request_device_on",
                "request_device",
                id,
                "requests:viewer",
                json!({"name": name}),
            ))
            .await?;
        }
        tx.commit().await?;
    }
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM request_device_notices WHERE next_at <= now())")
        .fetch_one(pool)
        .await
}

/// A notice taken to be sent: its row, its device, the person, the update and the attempt.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Claimed {
    pub id: i64,
    pub device_id: i64,
    pub account: i64,
    pub update_id: Option<i64>,
    pub attempts: i32,
}

/// Take the notice that is due first. Another worker leaves it alone for two minutes, and then
/// takes it again: a device shows a second send of one notice in place of the first.
pub(crate) async fn claim(pool: &PgPool) -> Result<Option<Claimed>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if crate::core::hold::held_locked(&mut *tx).await?.is_some() {
        return Ok(None);
    }
    let claimed = sqlx::query_as(
        "UPDATE request_device_notices n SET attempts=n.attempts+1, next_at=now()+interval '2 minutes'
         FROM request_devices d WHERE d.id=n.device_id AND n.id=(
             SELECT q.id FROM request_device_notices q WHERE q.next_at<=now()
             ORDER BY q.next_at, q.id LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING n.id, n.device_id, d.plex_account_id AS account, n.update_id, n.attempts",
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(claimed)
}

/// A device's address and keys, for the one send.
#[derive(sqlx::FromRow)]
pub(crate) struct Address {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub origin: String,
}

/// The address of a device whose owner still has the access it was turned on with.
pub(crate) async fn address(
    conn: &mut sqlx::PgConnection,
    device: i64,
) -> Result<Option<Address>, sqlx::Error> {
    sqlx::query_as("SELECT endpoint, p256dh, auth, origin FROM request_current_devices WHERE id=$1")
        .bind(device)
        .fetch_optional(conn)
        .await
}

/// The update a notice tells, unless a later one of the same request made it untrue or says more.
/// A download that failed and is tried again takes nothing back from an approval.
pub(crate) async fn told(
    conn: &mut sqlx::PgConnection,
    update: i64,
) -> Result<Option<super::updates::Update>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.* FROM request_update_details d WHERE d.id=$1
         AND (d.stage='issueResolved' OR NOT EXISTS (
             SELECT FROM request_updates n WHERE n.intent_id=d.intent_id AND n.id>d.id
             AND (n.stage IN ('unavailable','withdrawn')
                 OR (n.stage IN ('failed','reopened') AND d.stage NOT IN ('approved','scopeChanged'))
                 OR (n.stage<>'issueResolved' AND request_update_told(n.stage, n.decision)))))",
    )
    .bind(update)
    .fetch_optional(conn)
    .await
}

/// The end of a notice. `ok` is what its device's list says of the last one. None: it was not
/// sent, and the list says nothing of it.
pub(crate) async fn ended(
    pool: &PgPool,
    notice: &Claimed,
    ok: Option<bool>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM request_device_notices WHERE id=$1")
        .bind(notice.id)
        .execute(&mut *tx)
        .await?;
    if ok.is_some() {
        sqlx::query("UPDATE request_devices SET last_at=clock_timestamp(), last_ok=$2 WHERE id=$1")
            .bind(notice.device_id)
            .bind(ok)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// Try a notice again after `seconds`.
pub(crate) async fn again(pool: &PgPool, notice: i64, seconds: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE request_device_notices SET next_at=now()+make_interval(secs => $2::float8) WHERE id=$1",
    )
    .bind(notice)
    .bind(seconds)
    .execute(pool)
    .await?;
    Ok(())
}

/// A device its push service no longer knows is off, and what waited for it goes with it.
pub(crate) async fn gone(pool: &PgPool, device: i64, endpoint: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM request_devices WHERE id=$1 AND endpoint=$2")
        .bind(device)
        .bind(endpoint)
        .execute(pool)
        .await?;
    Ok(())
}

/// When the next notice is due.
pub(crate) async fn next_due(pool: &PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar("SELECT min(next_at) FROM request_device_notices")
        .fetch_one(pool)
        .await
}
