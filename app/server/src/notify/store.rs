//! SQL over `notification_channels`, `notification_deliveries` and `notification_held`.
//!
//! The caller chooses which pending deliveries are due. PostgreSQL alone
//! times a sending attempt, including any time spent waiting for a row lock.

use super::rules::Rules;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;

/// While sending, (id, attempts) identifies the owner and next_at holds
/// the start of its lease. Recovery and completion use the same lifetime
/// even when two dispatchers have different job deadlines.
const ATTEMPT_SECONDS: i32 = 120;

/// A channel as stored. Its secrets are in it: it has no `Debug` that would print them.
#[derive(Clone, PartialEq, sqlx::FromRow)]
pub struct ChannelRow {
    pub id: i64,
    #[sqlx(rename = "type")]
    pub kind: String,
    pub name: String,
    pub enabled: bool,
    #[sqlx(json)]
    pub settings: Map<String, Value>,
    #[sqlx(json)]
    pub secrets: Map<String, Value>,
    pub events: Vec<String>,
    pub kinds: Vec<String>,
    /// What else narrows it, and when it is told.
    #[sqlx(json)]
    pub rules: Rules,
    /// The journal event the dispatcher has gone through for this channel.
    pub last_event: i64,
    pub created_at: DateTime<Utc>,
    pub created_by: String,
    pub updated_at: DateTime<Utc>,
    pub updated_by: String,
    /// Who set where it sends, as the journal names them: what its destination is judged by.
    pub destination_by: String,
}

/// A channel shows its secrets' names, never their values.
impl std::fmt::Debug for ChannelRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelRow")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("settings", &self.settings)
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .field("events", &self.events)
            .field("kinds", &self.kinds)
            .field("rules", &self.rules)
            .field("last_event", &self.last_event)
            .finish_non_exhaustive()
    }
}

const CHANNEL: &str = "id, type, name, enabled, settings, secrets, events, kinds, rules,
    last_event, created_at, created_by, updated_at, updated_by, destination_by";

/// What a channel is written with.
pub struct ChannelWrite<'a> {
    pub kind: &'a str,
    pub name: &'a str,
    pub enabled: bool,
    pub settings: &'a Map<String, Value>,
    pub secrets: &'a Map<String, Value>,
    pub events: &'a [String],
    pub kinds: &'a [String],
    pub rules: &'a Rules,
    /// Who writes it, as the journal names them.
    pub by: &'a str,
    /// Who set where it sends: the writer when the destination is new, else as it was.
    pub destination_by: &'a str,
}

pub async fn insert_channel(
    conn: &mut PgConnection,
    c: &ChannelWrite<'_>,
) -> Result<ChannelRow, sqlx::Error> {
    sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO notification_channels
             (type, name, enabled, settings, secrets, events, kinds, created_by, updated_by,
              destination_by, rules)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9, $10)
         RETURNING {CHANNEL}"
    )))
    .bind(c.kind)
    .bind(c.name)
    .bind(c.enabled)
    .bind(Json(c.settings))
    .bind(Json(c.secrets))
    .bind(c.events)
    .bind(c.kinds)
    .bind(c.by)
    .bind(c.destination_by)
    .bind(Json(c.rules))
    .fetch_one(conn)
    .await
}

/// Write a channel again. `None` when there is no such channel.
pub async fn update_channel(
    conn: &mut PgConnection,
    id: i64,
    c: &ChannelWrite<'_>,
) -> Result<Option<ChannelRow>, sqlx::Error> {
    sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "UPDATE notification_channels
         SET type = $2, name = $3, enabled = $4, settings = $5, secrets = $6, events = $7,
             kinds = $8, updated_by = $9, updated_at = now(), destination_by = $10, rules = $11
         WHERE id = $1
         RETURNING {CHANNEL}"
    )))
    .bind(id)
    .bind(c.kind)
    .bind(c.name)
    .bind(c.enabled)
    .bind(Json(c.settings))
    .bind(Json(c.secrets))
    .bind(c.events)
    .bind(c.kinds)
    .bind(c.by)
    .bind(c.destination_by)
    .bind(Json(c.rules))
    .fetch_optional(conn)
    .await
}

/// Devices are turned on one at a time: a double click is one device.
pub async fn lock_devices(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('singularr:notification-devices'))")
        .execute(conn)
        .await
        .map(|_| ())
}

/// The channel of a device, by its mark.
pub async fn device(
    conn: &mut PgConnection,
    mark: &str,
) -> Result<Option<ChannelRow>, sqlx::Error> {
    sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {CHANNEL} FROM notification_channels
         WHERE type = 'push' AND settings->>'mark' = $1 FOR UPDATE"
    )))
    .bind(mark)
    .fetch_optional(conn)
    .await
}

/// Nothing at or before `event` is sent to this channel.
pub async fn start_at(conn: &mut PgConnection, id: i64, event: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE notification_channels SET last_event = $2 WHERE id = $1")
        .bind(id)
        .bind(event)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Remove a channel with its deliveries. `None` when there is no such channel.
pub async fn delete_channel(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<ChannelRow>, sqlx::Error> {
    sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "DELETE FROM notification_channels WHERE id = $1 RETURNING {CHANNEL}"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

pub async fn channels(pool: &PgPool) -> Result<Vec<ChannelRow>, sqlx::Error> {
    sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {CHANNEL} FROM notification_channels ORDER BY id"
    )))
    .fetch_all(pool)
    .await
}

pub async fn channel(pool: &PgPool, id: i64) -> Result<Option<ChannelRow>, sqlx::Error> {
    sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {CHANNEL} FROM notification_channels WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Lock the subscription before the delivery, in the same order as a channel change.
/// A replay cannot race an edit or a different attempt at replaying this delivery.
pub(super) async fn for_replay(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<(ChannelRow, DeliveryRow)>, sqlx::Error> {
    let Some(channel) = sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {CHANNEL} FROM notification_channels
         WHERE id = (SELECT channel_id FROM notification_deliveries WHERE id = $1)
         FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let delivery = sqlx::query_as::<_, DeliveryRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {DELIVERY} FROM notification_deliveries WHERE id = $1 AND channel_id = $2 FOR UPDATE"
    )))
    .bind(id)
    .bind(channel.id)
    .fetch_optional(conn)
    .await?;
    Ok(delivery.map(|d| (channel, d)))
}

/// Leave the attempt counter intact. The next claim is a new owner of the same delivery.
pub(super) async fn requeue(
    conn: &mut PgConnection,
    id: i64,
    attempts: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "UPDATE notification_deliveries
         SET state = 'replay_pending', next_at = clock_timestamp(), finished_at = NULL,
             status = NULL, detail = NULL,
             notice = jsonb_set(notice, '{manualReplay}', 'true'::jsonb)
         WHERE id = $1 AND attempts = $2 AND state IN ('sent', 'failed')
           AND NOT test AND event_id IS NOT NULL AND NOT (notice ? 'manualReplay')",
    )
    .bind(id)
    .bind(attempts)
    .execute(conn)
    .await
    .map(|r| r.rows_affected() == 1)
}

/// The dispatcher went through the journal up to `event` for these channels.
pub async fn advance(conn: &mut PgConnection, ids: &[i64], event: i64) -> Result<(), sqlx::Error> {
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE notification_channels SET last_event = $2
         WHERE id = ANY($1) AND last_event < $2",
    )
    .bind(ids)
    .bind(event)
    .execute(conn)
    .await
    .map(|_| ())
}

// Deliveries -------------------------------------------------------------------------------------

/// Waiting for its next attempt.
pub const PENDING: &str = "pending";
/// An attempt is under way.
pub const SENDING: &str = "sending";
pub const SENT: &str = "sent";
pub const FAILED: &str = "failed";

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DeliveryRow {
    pub id: i64,
    pub channel_id: i64,
    /// The journal event; `None` for a test.
    pub event_id: Option<i64>,
    /// The notification event, or `test`.
    pub event: String,
    /// What the message is made from.
    pub notice: Value,
    pub state: String,
    pub attempts: i32,
    pub next_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The destination's status, when it answered.
    pub status: Option<i32>,
    /// The destination's own words, or why nothing reached it.
    pub detail: Option<String>,
    pub test: bool,
}

const DELIVERY: &str = "id, channel_id, event_id, event, notice,
    CASE state WHEN 'replay_pending' THEN 'pending' WHEN 'replay_sending' THEN 'sending'
               ELSE state END AS state, attempts, next_at,
    created_at, finished_at, status, detail, test";

/// A message to send.
#[derive(Debug, Clone, PartialEq)]
pub struct NewDelivery {
    pub channel_id: i64,
    pub event_id: Option<i64>,
    pub event: String,
    pub notice: Value,
}

/// Messages to send, due at `at`. One event is sent to one channel once: a delivery that is
/// there already stays as it is. Returns how many were added.
pub async fn insert_deliveries(
    conn: &mut PgConnection,
    rows: &[NewDelivery],
    at: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let channels: Vec<i64> = rows.iter().map(|r| r.channel_id).collect();
    let events: Vec<Option<i64>> = rows.iter().map(|r| r.event_id).collect();
    let kinds: Vec<&str> = rows.iter().map(|r| r.event.as_str()).collect();
    let notices: Vec<String> = rows.iter().map(|r| r.notice.to_string()).collect();
    sqlx::query(
        "INSERT INTO notification_deliveries
             (channel_id, event_id, event, notice, state, next_at, created_at)
         SELECT t.channel_id, t.event_id, t.event, t.notice::jsonb, 'pending', $5, $5
         FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::text[])
              AS t(channel_id, event_id, event, notice)
         ON CONFLICT (channel_id, event_id) DO NOTHING",
    )
    .bind(channels)
    .bind(events)
    .bind(kinds)
    .bind(notices)
    .bind(at)
    .execute(conn)
    .await
    .map(|r| r.rows_affected())
}

/// A delivery that is sent now, outside the queue (a test): it starts as an attempt under way.
pub async fn insert_attempt(
    pool: &PgPool,
    channel_id: i64,
    event: &str,
    notice: &Value,
    at: DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO notification_deliveries
             (channel_id, event_id, event, notice, state, attempts, next_at, created_at, test)
         VALUES ($1, NULL, $2, $3, 'sending', 1, clock_timestamp(), $4, true)
         RETURNING id",
    )
    .bind(channel_id)
    .bind(event)
    .bind(notice)
    .bind(at)
    .fetch_one(pool)
    .await
}

/// A round's deliveries of one channel at most: one channel's backlog leaves the others room.
const PER_CHANNEL: i64 = 10;

/// The deliveries due at `now`, the longest waiting first, [`PER_CHANNEL`] of each channel at
/// most.
pub async fn due(
    pool: &PgPool,
    now: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<DeliveryRow>, sqlx::Error> {
    sqlx::query_as::<_, DeliveryRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {DELIVERY} FROM (
             SELECT *, row_number() OVER (PARTITION BY channel_id ORDER BY next_at, id) AS place
             FROM notification_deliveries
             WHERE state IN ('pending', 'replay_pending') AND next_at <= $1
         ) due
         WHERE place <= $3
         ORDER BY next_at, id LIMIT $2"
    )))
    .bind(now)
    .bind(limit)
    .bind(PER_CHANNEL)
    .fetch_all(pool)
    .await
}

/// When the next waiting delivery is due, or the next channel's messages have waited long enough.
pub async fn next_due(pool: &PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        "SELECT LEAST(
             (SELECT min(next_at) FROM notification_deliveries
              WHERE state IN ('pending', 'replay_pending')),
             (SELECT min(due_at) FROM notification_held))",
    )
    .fetch_one(pool)
    .await
}

/// A channel's waiting deliveries wait until `until` at least: its destination asked to wait.
/// No attempt is counted.
pub async fn postpone(
    pool: &PgPool,
    channel_id: i64,
    until: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    sqlx::query(
        "UPDATE notification_deliveries SET next_at = $2
         WHERE channel_id = $1 AND state IN ('pending', 'replay_pending') AND next_at < $2",
    )
    .bind(channel_id)
    .bind(until)
    .execute(pool)
    .await
    .map(|r| r.rows_affected())
}

/// Take a waiting delivery for an attempt, before anything is sent. Returns the number of the
/// attempt; `None` when it is not waiting (another round took it). While it is sending,
/// `next_at` holds when the attempt began.
pub async fn claim(
    pool: &PgPool,
    id: i64,
    previous_attempts: i32,
    due_at: DateTime<Utc>,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar::<_, i32>(
        "WITH waiting AS MATERIALIZED (
             SELECT id FROM notification_deliveries
             WHERE id = $1 AND state IN ('pending', 'replay_pending') AND attempts = $2 AND next_at <= $3
             FOR UPDATE
         )
         UPDATE notification_deliveries AS d
         SET state = CASE WHEN d.state = 'replay_pending' THEN 'replay_sending' ELSE 'sending' END,
             attempts = attempts + 1, next_at = clock_timestamp(),
             status = NULL, detail = NULL
         FROM waiting WHERE d.id = waiting.id
         RETURNING d.attempts",
    )
    .bind(id)
    .bind(previous_attempts)
    .bind(due_at)
    .fetch_optional(pool)
    .await
}

/// How an attempt ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Ended {
    /// `sent`, `pending` (another attempt at `next_at`) or `failed`.
    pub state: &'static str,
    pub next_at: Option<DateTime<Utc>>,
    pub at: DateTime<Utc>,
    pub status: Option<i32>,
    pub detail: Option<String>,
}

/// Lock before checking the deadline. A reply that waited on the row
/// can expire during that wait, even before a dispatcher recovers it.
pub async fn finish(
    pool: &PgPool,
    id: i64,
    attempt: i32,
    ended: &Ended,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "WITH owned AS MATERIALIZED (
             SELECT id, next_at FROM notification_deliveries
             WHERE id = $1 AND attempts = $7
               AND (state = 'sending' OR (state = 'replay_sending' AND $2 IN ('failed', 'sent')))
             FOR UPDATE
         )
         UPDATE notification_deliveries AS d
         SET state = $2,
             next_at = COALESCE($3, d.next_at),
             finished_at = CASE WHEN $2 = 'pending' THEN NULL ELSE $4 END,
             status = $5,
             detail = $6
         FROM owned WHERE d.id = owned.id
             AND owned.next_at + make_interval(secs => $8::int) > clock_timestamp()",
    )
    .bind(id)
    .bind(ended.state)
    .bind(ended.next_at)
    .bind(ended.at)
    .bind(ended.status)
    .bind(&ended.detail)
    .bind(attempt)
    .bind(ATTEMPT_SECONDS)
    .execute(pool)
    .await
    .map(|result| result.rows_affected() == 1)
}

/// Requeue expired attempts. A replay, saved test or final attempt ends in failure.
pub async fn reset_stranded(pool: &PgPool, attempts: i32) -> Result<u64, sqlx::Error> {
    sqlx::query(
        "UPDATE notification_deliveries
         SET state = CASE WHEN attempts >= $1 OR test OR state = 'replay_sending' THEN 'failed' ELSE 'pending' END,
             finished_at = CASE WHEN attempts >= $1 OR test OR state = 'replay_sending' THEN now() END,
             next_at = now(),
             status = NULL, detail = 'Interrupted'
         WHERE state IN ('sending', 'replay_sending') AND next_at + make_interval(secs => $2::int) <= clock_timestamp()",
    )
    .bind(attempts)
    .bind(ATTEMPT_SECONDS)
    .execute(pool)
    .await
    .map(|r| r.rows_affected())
}

// Held -------------------------------------------------------------------------------------------

/// Until when a channel with these rules is told nothing, on the clock of `zone` (an IANA name):
/// the next time of its daily message, or the end of the quiet hours `now` lies in. `None`: it
/// is told at once.
pub async fn held_until(
    conn: &mut PgConnection,
    rules: &Rules,
    zone: &str,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let (from, to) = match (&rules.daily, &rules.quiet) {
        (Some(at), _) => (None, at),
        (None, Some(quiet)) => (Some(&quiet.from), &quiet.to),
        (None, None) => return Ok(None),
    };
    sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        "WITH here AS (
             SELECT ($1::timestamptz AT TIME ZONE $2) AS at, $3::time AS begins, $4::time AS ends
         ), next AS (
             SELECT min(((h.at::date + d) + h.ends) AT TIME ZONE $2) AS at
             FROM here h, generate_series(0, 2) AS d
             WHERE ((h.at::date + d) + h.ends) AT TIME ZONE $2 > $1
         )
         SELECT CASE
             WHEN h.begins IS NULL THEN n.at
             WHEN h.begins < h.ends AND h.at::time >= h.begins AND h.at::time < h.ends THEN n.at
             WHEN h.begins > h.ends AND (h.at::time >= h.begins OR h.at::time < h.ends) THEN n.at
         END FROM here h, next n",
    )
    .bind(now)
    .bind(zone)
    .bind(from)
    .bind(to)
    .fetch_one(conn)
    .await
}

/// A message that waits for its channel's time.
#[derive(Debug, Clone, PartialEq)]
pub struct NewHeld {
    pub channel_id: i64,
    pub event_id: i64,
    pub event: String,
    pub notice: Value,
    pub due_at: DateTime<Utc>,
}

/// Messages that wait. One event waits for one channel once. Returns how many were added.
pub async fn insert_held(conn: &mut PgConnection, rows: &[NewHeld]) -> Result<u64, sqlx::Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let channels: Vec<i64> = rows.iter().map(|r| r.channel_id).collect();
    let ids: Vec<i64> = rows.iter().map(|r| r.event_id).collect();
    let events: Vec<&str> = rows.iter().map(|r| r.event.as_str()).collect();
    let notices: Vec<String> = rows.iter().map(|r| r.notice.to_string()).collect();
    let due: Vec<DateTime<Utc>> = rows.iter().map(|r| r.due_at).collect();
    sqlx::query(
        "INSERT INTO notification_held (channel_id, event_id, event, notice, due_at)
         SELECT t.channel_id, t.event_id, t.event, t.notice::jsonb, t.due_at
         FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::text[], $5::timestamptz[])
              AS t(channel_id, event_id, event, notice, due_at)
         ON CONFLICT (channel_id, event_id) DO NOTHING",
    )
    .bind(channels)
    .bind(ids)
    .bind(events)
    .bind(notices)
    .bind(due)
    .execute(conn)
    .await
    .map(|r| r.rows_affected())
}

/// The channel's rules changed: when its waiting messages go is reckoned again.
pub async fn rejudge(conn: &mut PgConnection, channel_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE notification_held SET due_at = NULL WHERE channel_id = $1")
        .bind(channel_id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The channels with messages that are due at `now` or whose time is to be reckoned again, the
/// second as `true`.
pub async fn held_channels(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<(i64, bool)>, sqlx::Error> {
    sqlx::query_as::<_, (i64, bool)>(
        "SELECT channel_id, bool_or(due_at IS NULL) FROM notification_held
         WHERE due_at IS NULL OR due_at <= $1 GROUP BY channel_id ORDER BY channel_id",
    )
    .bind(now)
    .fetch_all(pool)
    .await
}

/// The messages without a time go at `at`.
pub async fn hold_until(
    conn: &mut PgConnection,
    channel_id: i64,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE notification_held SET due_at = $2 WHERE channel_id = $1 AND due_at IS NULL")
        .bind(channel_id)
        .bind(at)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Lock a channel for its waiting messages: a change to it waits, or is seen.
pub async fn channel_for_release(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<ChannelRow>, sqlx::Error> {
    sqlx::query_as::<_, ChannelRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {CHANNEL} FROM notification_channels WHERE id = $1 FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// A message whose wait is over, with what its journal event says (nothing once the journal let
/// it go).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct HeldRow {
    pub event_id: i64,
    pub event: String,
    pub notice: Value,
    pub body: Option<Value>,
}

/// Take a channel's messages that are due at `now`, in the journal's order.
pub async fn take_held(
    conn: &mut PgConnection,
    channel_id: i64,
    now: DateTime<Utc>,
) -> Result<Vec<HeldRow>, sqlx::Error> {
    sqlx::query_as::<_, HeldRow>(
        "WITH taken AS (
             DELETE FROM notification_held WHERE channel_id = $1 AND due_at <= $2
             RETURNING event_id, event, notice
         )
         SELECT t.event_id, t.event, t.notice, e.body
         FROM taken t LEFT JOIN events e ON e.id = t.event_id ORDER BY t.event_id",
    )
    .bind(channel_id)
    .bind(now)
    .fetch_all(conn)
    .await
}

/// How many messages wait for each channel, and until when.
pub async fn held(
    pool: &PgPool,
) -> Result<HashMap<i64, (i64, Option<DateTime<Utc>>)>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (i64, i64, Option<DateTime<Utc>>)>(
        "SELECT channel_id, count(*), min(due_at) FROM notification_held GROUP BY channel_id",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(channel, count, until)| (channel, (count, until)))
    .collect())
}

/// Drop waiting messages when a channel is disabled, held ones too. Keep the history of any
/// completed delivery whose additional attempt is canceled.
pub async fn drop_waiting(conn: &mut PgConnection, channel_id: i64) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM notification_held WHERE channel_id = $1")
        .bind(channel_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE notification_deliveries SET state='failed', finished_at=clock_timestamp(),
            detail='Replay canceled when the channel was disabled'
         WHERE channel_id = $1 AND state = 'replay_pending'",
    )
    .bind(channel_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM notification_deliveries WHERE channel_id = $1 AND state = 'pending'")
        .bind(channel_id)
        .execute(conn)
        .await
        .map(|r| r.rows_affected())
}

/// Deliveries, newest first: of one channel or of all, older than `before`.
pub async fn deliveries(
    pool: &PgPool,
    channel: Option<i64>,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<DeliveryRow>, sqlx::Error> {
    sqlx::query_as::<_, DeliveryRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {DELIVERY} FROM notification_deliveries
         WHERE ($1::bigint IS NULL OR channel_id = $1) AND ($2::bigint IS NULL OR id < $2)
         ORDER BY id DESC LIMIT $3"
    )))
    .bind(channel)
    .bind(before)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Each channel's newest delivery that ended (sent or failed).
pub async fn last_ended(pool: &PgPool) -> Result<Vec<DeliveryRow>, sqlx::Error> {
    sqlx::query_as::<_, DeliveryRow>(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT ON (channel_id) {DELIVERY} FROM notification_deliveries
         WHERE state IN ('sent', 'failed')
         ORDER BY channel_id, id DESC"
    )))
    .fetch_all(pool)
    .await
}
