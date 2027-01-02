//! SQL over `engine_state` (what each engine's passes found: its version, latency and counts),
//! `integration_health` (how each pass of each integration went), `integration_access` (what
//! the owner saved that Singularr may do with each action of each integration) and
//! `integration_actions` (the actions each type declared at the last start). The app's
//! `engines::store` is this module.
//!
//! An integration is up while every pass of it is. Its state (`ok`, `last_error`, `failures`)
//! is its worst pass: a failing one first, the one with the most failures in a row of those.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EngineStateRow {
    pub engine: String,
    pub kind: String,
    pub library_id: Option<String>,
    pub ok: bool,
    pub version: Option<String>,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub latency_ms: Option<i32>,
    pub latency_history: Vec<i32>,
    pub counts: serde_json::Value,
    pub failures: i32,
}

/// Every engine with what its passes found, its state taken from its worst pass. Its last
/// success is the worst pass's while one fails, and the newest of its passes' while none does.
/// An engine whose passes are not recorded yet keeps what its last call left in `engine_state`.
pub async fn list(pool: &PgPool) -> Result<Vec<EngineStateRow>, sqlx::Error> {
    sqlx::query_as::<_, EngineStateRow>(
        "SELECT s.engine, s.kind, s.library_id, COALESCE(w.ok, s.ok) AS ok, s.version,
                s.last_sync_at,
                CASE WHEN w.ok IS NULL THEN s.last_ok_at
                     WHEN w.ok THEN w.newest_ok ELSE w.last_ok_at END AS last_ok_at,
                CASE WHEN w.ok IS NULL THEN s.last_error ELSE w.last_error END AS last_error,
                s.latency_ms, s.latency_history, s.counts,
                COALESCE(w.failures, s.failures) AS failures
         FROM engine_state s
         LEFT JOIN LATERAL (
             SELECT h.ok, h.last_error, h.failures, h.last_ok_at,
                    max(h.last_ok_at) OVER () AS newest_ok
             FROM integration_health h
             WHERE h.integration = s.engine
             ORDER BY h.ok, h.failures DESC, h.last_run_at DESC
             LIMIT 1
         ) w ON true
         ORDER BY s.engine",
    )
    .fetch_all(pool)
    .await
}

/// Keep the pass rows of these passes alone: the passes this process runs. A row of a pass no
/// loop runs any longer would keep its integration down.
pub async fn keep_passes(
    conn: &mut PgConnection,
    passes: &[(String, &str)],
) -> Result<u64, sqlx::Error> {
    let integrations: Vec<&str> = passes.iter().map(|(i, _)| i.as_str()).collect();
    let names: Vec<&str> = passes.iter().map(|(_, p)| *p).collect();
    sqlx::query(
        "DELETE FROM integration_health h
         WHERE NOT EXISTS (
             SELECT 1 FROM unnest($1::text[], $2::text[]) AS k(integration, pass)
             WHERE k.integration = h.integration AND k.pass = h.pass)",
    )
    .bind(&integrations)
    .bind(&names)
    .execute(conn)
    .await
    .map(|r| r.rows_affected())
}

/// Whether the engine is up: every pass of it succeeded at its last run. An engine whose
/// passes are not recorded yet is what its last call left in `engine_state`. `None`: it was
/// never recorded.
pub async fn was_ok(conn: &mut PgConnection, engine: &str) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<bool>>(
        "SELECT COALESCE(
             (SELECT bool_and(ok) FROM integration_health WHERE integration = $1),
             (SELECT ok FROM engine_state WHERE engine = $1))",
    )
    .bind(engine)
    .fetch_one(conn)
    .await
}

/// Record a pass of an integration that succeeded, with its round trip.
pub async fn record_pass_ok(
    conn: &mut PgConnection,
    integration: &str,
    pass: &str,
    latency_ms: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO integration_health (integration, pass, ok, last_run_at, last_ok_at,
                                         last_error, failures, latency_ms)
         VALUES ($1, $2, true, now(), now(), NULL, 0, $3)
         ON CONFLICT (integration, pass) DO UPDATE SET
             ok = true, last_run_at = now(), last_ok_at = now(), last_error = NULL,
             failures = 0, latency_ms = EXCLUDED.latency_ms",
    )
    .bind(integration)
    .bind(pass)
    .bind(latency_ms)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Record a pass of an integration that failed.
pub async fn record_pass_error(
    conn: &mut PgConnection,
    integration: &str,
    pass: &str,
    error: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO integration_health (integration, pass, ok, last_run_at, last_error, failures)
         VALUES ($1, $2, false, now(), $3, 1)
         ON CONFLICT (integration, pass) DO UPDATE SET
             ok = false, last_run_at = now(), last_error = EXCLUDED.last_error,
             failures = integration_health.failures + 1",
    )
    .bind(integration)
    .bind(pass)
    .bind(error)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Record a call that succeeded. `counts` is merged into what earlier passes counted.
pub async fn record_ok(
    conn: &mut PgConnection,
    engine: &str,
    kind: &str,
    library: Option<&str>,
    version: Option<&str>,
    latency_ms: i32,
    counts: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO engine_state (engine, kind, library_id, ok, version, last_sync_at, last_ok_at,
                                   last_error, latency_ms, latency_history, counts, failures,
                                   updated_at)
         VALUES ($1, $2, $3, true, $4, now(), now(), NULL, $5, ARRAY[$5]::integer[], $6, 0, now())
         ON CONFLICT (engine) DO UPDATE SET
             kind = EXCLUDED.kind, library_id = EXCLUDED.library_id, ok = true,
             version = COALESCE(EXCLUDED.version, engine_state.version),
             last_sync_at = now(), last_ok_at = now(), last_error = NULL,
             latency_ms = EXCLUDED.latency_ms,
             latency_history = (engine_state.latency_history || EXCLUDED.latency_ms)[
                 GREATEST(1, cardinality(engine_state.latency_history) - 18):],
             counts = engine_state.counts || EXCLUDED.counts, failures = 0, updated_at = now()",
    )
    .bind(engine)
    .bind(kind)
    .bind(library)
    .bind(version)
    .bind(latency_ms)
    .bind(counts)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Record a call that failed.
pub async fn record_error(
    conn: &mut PgConnection,
    engine: &str,
    kind: &str,
    library: Option<&str>,
    error: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO engine_state (engine, kind, library_id, ok, last_sync_at, last_error, failures,
                                   updated_at)
         VALUES ($1, $2, $3, false, now(), $4, 1, now())
         ON CONFLICT (engine) DO UPDATE SET
             kind = EXCLUDED.kind, library_id = EXCLUDED.library_id, ok = false,
             last_sync_at = now(), last_error = EXCLUDED.last_error,
             failures = engine_state.failures + 1, updated_at = now()",
    )
    .bind(engine)
    .bind(kind)
    .bind(library)
    .bind(error)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Remove what is recorded of one integration: its state and its passes.
pub async fn forget_server(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM integration_health WHERE integration = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM engine_state WHERE engine = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// An integration that answered the owner's test and was never read: up until its first pass says
/// more. What is recorded already stays.
pub async fn answered(conn: &mut PgConnection, id: &str, kind: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO engine_state (engine, kind, ok) VALUES ($1, $2, true)
         ON CONFLICT (engine) DO NOTHING",
    )
    .bind(id)
    .bind(kind)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Remove the state of engines outside `keep`, their passes with it. The count is the engines'.
pub async fn prune(conn: &mut PgConnection, keep: &[String]) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM integration_health WHERE NOT (integration = ANY($1))")
        .bind(keep)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM engine_state WHERE NOT (engine = ANY($1))")
        .bind(keep)
        .execute(conn)
        .await
        .map(|r| r.rows_affected())
}

/// What the owner saved that Singularr may do with each integration, action by action: its id,
/// the action (`*` for a row saved before actions had rows of their own), and `read` or `act`.
pub async fn saved_access(pool: &PgPool) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as::<_, (String, String, String)>(
        "SELECT integration, action, access FROM integration_access ORDER BY integration, action",
    )
    .fetch_all(pool)
    .await
}

/// Serialize changes to an integration's grants with dispatches that rely on its saved access.
/// Lock the integration even if an action row does not exist yet, including legacy wildcard grants.
pub async fn lock_access(
    conn: &mut PgConnection,
    integration: &str,
    writing: bool,
) -> Result<(), sqlx::Error> {
    let sql = if writing {
        "SELECT pg_advisory_xact_lock(hashtextextended('singularr:access:' || $1::text,0))"
    } else {
        "SELECT pg_advisory_xact_lock_shared(hashtextextended('singularr:access:' || $1::text,0))"
    };
    sqlx::query(sql).bind(integration).execute(conn).await?;
    Ok(())
}

/// The lock of a change to an integration's grants, taken when no dispatch holds the access
/// now. `false`: one does, and nothing is taken.
pub async fn try_lock_access(
    conn: &mut PgConnection,
    integration: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('singularr:access:' || $1::text,0))",
    )
    .bind(integration)
    .fetch_one(conn)
    .await
}

/// Wait, in a transaction of its own, until no dispatch holds the integration's access: the
/// dispatches on their way get their answers first.
pub async fn wait_for_access(pool: &PgPool, integration: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    lock_access(&mut tx, integration, true).await?;
    tx.rollback().await
}

pub async fn integration_access(
    conn: &mut PgConnection,
    id: &str,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT action,access FROM integration_access WHERE integration=$1 ORDER BY action",
    )
    .bind(id)
    .fetch_all(conn)
    .await
}

/// Save what Singularr may do with one action of an integration, replacing what was saved
/// before.
pub async fn save_access(
    conn: &mut PgConnection,
    integration: &str,
    action: &str,
    access: &str,
    by: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO integration_access (integration, action, access, saved_by, saved_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (integration, action) DO UPDATE SET
             access = EXCLUDED.access, saved_by = EXCLUDED.saved_by, saved_at = now()",
    )
    .bind(integration)
    .bind(action)
    .bind(access)
    .bind(by)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A row saved for every action (`*`) becomes one row per action of `actions`, in one
/// statement. Each keeps the value, author and time of the row. Always
/// consume the wildcard, even when no action qualifies for a blanket grant.
pub async fn expand_saved(
    conn: &mut PgConnection,
    integration: &str,
    actions: &[&str],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH star AS (
             DELETE FROM integration_access WHERE integration = $1 AND action = '*'
             RETURNING integration, access, saved_by, saved_at
         )
         INSERT INTO integration_access (integration, action, access, saved_by, saved_at)
         SELECT star.integration, x.action, star.access, star.saved_by, star.saved_at
         FROM star, unnest($2::text[]) AS x(action)
         ON CONFLICT (integration, action) DO NOTHING",
    )
    .bind(integration)
    .bind(actions)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The actions each integration's type declared at the last start, as (integration, action).
pub async fn declared_actions(pool: &PgPool) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT integration, action FROM integration_actions ORDER BY integration, action",
    )
    .fetch_all(pool)
    .await
}

/// Keep `actions` as the actions of `integration`'s type at this start. A row of another action
/// of it goes.
pub async fn save_declared(
    conn: &mut PgConnection,
    integration: &str,
    actions: &[&str],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH gone AS (
             DELETE FROM integration_actions
             WHERE integration = $1 AND NOT (action = ANY($2::text[]))
         )
         INSERT INTO integration_actions (integration, action)
         SELECT $1, x.action FROM unnest($2::text[]) AS x(action)
         ON CONFLICT (integration, action) DO NOTHING",
    )
    .bind(integration)
    .bind(actions)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Remove the declared actions of the integrations outside `keep`.
pub async fn prune_declared(conn: &mut PgConnection, keep: &[String]) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM integration_actions WHERE NOT (integration = ANY($1))")
        .bind(keep)
        .execute(conn)
        .await
        .map(|r| r.rows_affected())
}

/// Remove the saved access of integrations outside `keep`: a permission does not outlive the
/// listing it was given to.
pub async fn prune_access(conn: &mut PgConnection, keep: &[String]) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM integration_access WHERE NOT (integration = ANY($1))")
        .bind(keep)
        .execute(conn)
        .await
        .map(|r| r.rows_affected())
}
