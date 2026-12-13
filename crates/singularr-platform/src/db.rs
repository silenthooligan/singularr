//! The database pool and the migration runner. The migrations are the app's: it hands its
//! migrator over (`app/src/core/db.rs`).

use super::http::ReadyCheck;
use super::store;
use sqlx::PgPool;
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

/// A pool over a login: the owner's (`DATABASE_URL`), or Singularr Requests' role
/// (`deploy/requests-role.sql`).
pub async fn connect(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .connect(url)
        .await
}

/// How long a start waits for the migration lock another session holds, and each migration's
/// statement for a lock on a table another session holds.
pub const MIGRATION_LOCK_WAIT: Duration = Duration::from_secs(60);

pub async fn migrate(pool: &PgPool, migrator: &Migrator) -> Result<(), MigrateError> {
    migrate_waiting(pool, migrator, MIGRATION_LOCK_WAIT).await
}

/// What a start says when another session holds the migration lock past the wait.
pub const MIGRATION_HELD: &str = "Another database session holds the migration lock: the migrations were not applied. Start again once it is released.";

/// What a start says when another session holds a table a migration changes past the wait.
pub const TABLE_HELD: &str = "Another database session holds a table this upgrade changes: the migration was not applied. Start again once that session ends its transaction.";

/// [`migrate`] with another wait. Tests make it shorter.
///
/// The connection keeps a `lock_timeout` of `wait` for the whole run, so no wait ends never:
/// for the migration lock (sqlx's own, a session advisory lock on a key from the database's
/// name), and for a table a migration changes that another session holds (a transaction left
/// open after a read, a portal's included). The migrations then run on the same connection
/// without their own lock, each in its transaction, and the lock is given back however they
/// end. A wait that runs out is [`MIGRATION_HELD`] or [`TABLE_HELD`]; the migration it stopped
/// is not applied, and the next start applies it.
pub async fn migrate_waiting(
    pool: &PgPool,
    migrator: &Migrator,
    wait: Duration,
) -> Result<(), MigrateError> {
    let mut conn = pool.acquire().await?;
    let millis = wait.as_millis().clamp(1, i32::MAX as u128);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("SET lock_timeout = {millis}")))
        .execute(&mut *conn)
        .await?;
    let ran = run_locked(&mut conn, migrator).await;
    let reset = sqlx::raw_sql("RESET lock_timeout")
        .execute(&mut *conn)
        .await;
    match (ran, reset) {
        (Err(e), _) => Err(e),
        (Ok(()), Err(e)) => Err(MigrateError::Execute(e)),
        (Ok(()), Ok(_)) => Ok(()),
    }
}

/// Take the migration lock, run the migrations, give the lock back: on a connection whose
/// `lock_timeout` bounds every wait ([`migrate_waiting`]).
async fn run_locked(
    conn: &mut sqlx::PgConnection,
    migrator: &Migrator,
) -> Result<(), MigrateError> {
    use sqlx::migrate::Migrate;
    let held = |words: &str| MigrateError::Execute(sqlx::Error::InvalidArgument(words.to_string()));
    match conn.lock().await {
        Ok(()) => {}
        Err(MigrateError::Execute(e)) if store::lock_timed_out(&e) => {
            return Err(held(MIGRATION_HELD));
        }
        Err(e) => return Err(e),
    }
    let mut unlocked = Migrator::with_migrations(migrator.iter().cloned().collect());
    unlocked
        .set_locking(false)
        .set_ignore_missing(migrator.ignore_missing);
    let ran = unlocked.run(&mut *conn).await;
    let released = conn.unlock().await;
    match ran {
        Err(MigrateError::ExecuteMigration(e, _) | MigrateError::Execute(e))
            if store::lock_timed_out(&e) =>
        {
            Err(held(TABLE_HELD))
        }
        ran => ran.and(released),
    }
}

/// Descriptions of the migrations of `migrator` the database has not applied.
pub async fn pending_migrations(
    pool: &PgPool,
    migrator: &Migrator,
) -> Result<Vec<String>, sqlx::Error> {
    let applied = match store::applied_migrations(pool).await {
        Ok(v) => v,
        // No migrations table yet: nothing has been applied.
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42P01") => Vec::new(),
        Err(e) => return Err(e),
    };
    Ok(migrator
        .iter()
        .filter(|m| !applied.contains(&m.version))
        .map(|m| format!("{} {}", m.version, m.description))
        .collect())
}

/// Ready means the database answers and every migration of `migrator` is applied.
pub fn ready_check(pool: PgPool, migrator: &'static Migrator) -> ReadyCheck {
    std::sync::Arc::new(move || {
        let pool = pool.clone();
        Box::pin(async move {
            store::ping(&pool)
                .await
                .map_err(|e| format!("database: {e}"))?;
            let pending = pending_migrations(&pool, migrator)
                .await
                .map_err(|e| format!("database: {e}"))?;
            if pending.is_empty() {
                Ok(())
            } else {
                Err(format!("{} migration(s) not applied", pending.len()))
            }
        })
    })
}
