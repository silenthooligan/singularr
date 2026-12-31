//! The hold after a restore (backup part B2, #313). A restore asks for it in its last
//! transaction: its `workspace_restored` event carries `"hold": true` with the backup's time and
//! digest. The first start after it writes the hold ([`take_up`], the table `workspace_holds` of
//! migration 0092) right after the migrations, before anything runs.
//!
//! While a hold is open the process starts, serves every page and read, and keeps reading the
//! services, and it sends nothing outward: each sender asks [`held`], one function, and waits or
//! refuses. Every API key is refused, reads included. The owner ends it ([`resume`]), signed in;
//! the acts and notifications that waited then go by their usual rules.
//!
//! A hold is set only while no process runs: a restore needs an empty database, and a running
//! process has migrated its own. So a hold only ever ends under a running process, and a sender
//! that finds none sends.

use crate::journal::{self, Journal};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::json;
use sqlx::{PgExecutor, PgPool};

/// The kind of the restore's event (`singularr::backup`).
pub const RESTORED: &str = "workspace_restored";

/// The kind of the event of a resume.
pub const RESUMED: &str = "workspace_resumed";

/// The field of a restore's event that asks for the hold.
pub const ASKED: &str = "hold";

/// The problem code of a refusal while a hold is open.
pub const CODE: &str = "singularr.held";

/// The class a job's row carries while it waits for a resume ([`crate::outbox`]): a resume
/// brings those jobs forward.
pub const WAITING: &str = "held";

/// The journal's actor of a hold a later restore replaced.
pub const REPLACED_BY: &str = "restore";

/// An open hold.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Hold {
    pub id: i64,
    /// When it was set: the first start after the restore.
    pub set_at: DateTime<Utc>,
    /// When the backup the restore loaded was taken.
    pub backup_taken_at: DateTime<Utc>,
    /// The SHA-256 of that backup's dump.
    pub backup_sha256: String,
    /// That backup's folder, as the restore was given it.
    pub backup_folder: String,
}

impl Hold {
    /// What a refusal says while it is open.
    pub fn refusal(&self) -> String {
        format!(
            "Restored from the backup of {}: nothing is sent and no API key is taken until the owner resumes on the Resume page.",
            self.backup_taken_at
                .to_rfc3339_opts(SecondsFormat::Secs, true)
        )
    }
}

/// The open hold, if any: the one check every sender makes.
pub async fn held<'c, E: PgExecutor<'c>>(conn: E) -> Result<Option<Hold>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, set_at, backup_taken_at, backup_sha256, backup_folder
         FROM workspace_holds WHERE resumed_at IS NULL",
    )
    .fetch_optional(conn)
    .await
}

/// [`held`] under a share lock on the hold's row, in the caller's transaction: a resume that
/// commits first is seen, and one that commits after waits for the caller's commit.
pub async fn held_locked<'c, E: PgExecutor<'c>>(conn: E) -> Result<Option<Hold>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, set_at, backup_taken_at, backup_sha256, backup_folder
         FROM workspace_holds WHERE resumed_at IS NULL FOR SHARE",
    )
    .fetch_optional(conn)
    .await
}

/// A restore that asked for a hold no start has written yet: its event and its backup's time.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Asked {
    pub event: i64,
    pub backup_taken_at: DateTime<Utc>,
}

/// The newest restore, when it asked for a hold that has no row and that no resume followed.
pub async fn asked<'c, E: PgExecutor<'c>>(conn: E) -> Result<Option<Asked>, sqlx::Error> {
    sqlx::query_as(
        "SELECT e.id AS event, (e.body ->> 'taken_at')::timestamptz AS backup_taken_at
         FROM events e
         WHERE e.id = (SELECT max(id) FROM events WHERE kind = $1)
           AND (e.body -> $3) = 'true'::jsonb
           AND NOT EXISTS (SELECT FROM workspace_holds h WHERE h.restored_event = e.id)
           AND NOT EXISTS (SELECT FROM events r WHERE r.kind = $2 AND r.id > e.id)",
    )
    .bind(RESTORED)
    .bind(RESUMED)
    .bind(ASKED)
    .fetch_optional(conn)
    .await
}

/// At a start, after the migrations: the hold the newest restore asked for, written once. A
/// hold the backup carried (one taken while its own restore held) gives way to it. `None` when
/// no restore asks for one: a fresh install, an upgrade, every start after the first.
pub async fn take_up(pool: &PgPool) -> Result<Option<Hold>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Two starts at once write one hold.
    sqlx::query("LOCK TABLE workspace_holds IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let Some(asked) = asked(&mut *tx).await? else {
        tx.commit().await?;
        return Ok(None);
    };
    sqlx::query(
        "UPDATE workspace_holds SET resumed_at = now(), resumed_by = $1
         WHERE resumed_at IS NULL",
    )
    .bind(REPLACED_BY)
    .execute(&mut *tx)
    .await?;
    let hold: Hold = sqlx::query_as(
        "INSERT INTO workspace_holds (restored_event, backup_taken_at, backup_sha256, backup_folder)
         SELECT e.id, (e.body ->> 'taken_at')::timestamptz, e.body ->> 'dump_sha256',
                coalesce(e.body ->> 'folder', '')
         FROM events e WHERE e.id = $1
         RETURNING id, set_at, backup_taken_at, backup_sha256, backup_folder",
    )
    .bind(asked.event)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(hold))
}

/// What a resume did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resumed {
    /// The hold ended: the waiting sends go.
    Ended(Hold),
    /// No hold was open: nothing changed.
    NotHeld,
    /// The backup time given is not the open hold's: nothing changed.
    Stale(Hold),
}

/// End the open hold, by `by` (the journal's actor), when `shown` is its backup's time as the
/// owner was shown it. In one transaction: the hold's row, the event `workspace_resumed`, and
/// the send jobs that waited brought forward (`runtime::store::bring_forward`). The
/// notifications that waited go at the dispatcher's next round, which the event's commit asks
/// for.
pub async fn resume(
    pool: &PgPool,
    journal: &Journal,
    by: &str,
    shown: DateTime<Utc>,
) -> Result<Resumed, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let open: Option<Hold> = sqlx::query_as(
        "SELECT id, set_at, backup_taken_at, backup_sha256, backup_folder
         FROM workspace_holds WHERE resumed_at IS NULL FOR UPDATE",
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(hold) = open else {
        return Ok(Resumed::NotHeld);
    };
    if hold.backup_taken_at != shown {
        return Ok(Resumed::Stale(hold));
    }
    sqlx::query("UPDATE workspace_holds SET resumed_at = now(), resumed_by = $2 WHERE id = $1")
        .bind(hold.id)
        .bind(by)
        .execute(tx.conn())
        .await?;
    tx.append_one(journal::event(
        RESUMED,
        "workspace",
        "workspace",
        by,
        json!({
            "backup_taken_at": hold.backup_taken_at,
            "backup_sha256": hold.backup_sha256,
            "held_since": hold.set_at,
        }),
    ))
    .await?;
    crate::runtime::store::bring_forward(tx.conn(), WAITING).await?;
    tx.commit().await?;
    Ok(Resumed::Ended(hold))
}
