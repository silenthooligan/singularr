//! The database pool and the migration runner. The migrations are the app's: it hands its
//! migrator over (`server/src/core/db.rs`).

use super::http::ReadyCheck;
use super::store;
use sqlx::PgPool;
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

/// The parameters of a database address's query that the driver reads (sqlx-postgres 0.9), with
/// `options[<name>]`. The driver writes any other one to the log with its value, a passphrase
/// (`sslpassword`) or a misspelt `password` among them.
const PARAMETERS: [&str; 18] = [
    "sslmode",
    "ssl-mode",
    "sslrootcert",
    "ssl-root-cert",
    "ssl-ca",
    "sslcert",
    "ssl-cert",
    "sslkey",
    "ssl-key",
    "statement-cache-capacity",
    "host",
    "hostaddr",
    "port",
    "dbname",
    "user",
    "password",
    "application_name",
    "options",
];

/// The first parameter of the address's query that the driver does not read, by its name.
fn unread_parameter(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    url.query_pairs()
        .map(|(name, _)| name.into_owned())
        .find(|name| !PARAMETERS.contains(&name.as_str()) && !name.starts_with("options["))
}

/// A pool over a login: the owner's (`DATABASE_URL`), or Singularr Requests' role
/// (`deploy/requests-role.sql`). An address whose query holds a parameter the driver does not
/// read is refused by the parameter's name before the driver sees it, and its value is never
/// passed on or printed.
pub async fn connect(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    read_whole(url)?;
    pool_options(max_connections).connect(url).await
}

/// [`connect`] for a login that need not answer yet: the pool connects at its first use, so a
/// process starts while the login is still being made or mended, and uses it once it works.
pub fn connect_lazy(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    read_whole(url)?;
    pool_options(max_connections).connect_lazy(url)
}

/// A pool to the database of `base` as another login of it, connecting at its first use: the
/// request site's role inside the full process, which has the owner's address and the role's
/// name and password.
pub fn connect_lazy_as(base: &PgPool, user: &str, password: &str, max_connections: u32) -> PgPool {
    let options = (*base.connect_options())
        .clone()
        .username(user)
        .password(password);
    pool_options(max_connections).connect_lazy_with(options)
}

fn pool_options(max_connections: u32) -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(10))
}

/// Refuses an address whose query holds a parameter the driver does not read.
fn read_whole(url: &str) -> Result<(), sqlx::Error> {
    match unread_parameter(url) {
        Some(name) => Err(sqlx::Error::Configuration(
            format!(
                "the database address {} holds the parameter {name:?}, which the driver does not read; remove it from the address",
                super::config::redact_url(url)
            )
            .into(),
        )),
        None => Ok(()),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A subscriber that writes down every event of the thread it is the default of: each field
    /// as ` name=value`, one event a line.
    struct Written(Arc<Mutex<String>>);

    impl tracing::Subscriber for Written {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Fields<'a>(&'a mut String);
            impl tracing::field::Visit for Fields<'_> {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    use std::fmt::Write;
                    let _ = write!(self.0, " {}={value:?}", field.name());
                }
            }
            let mut text = self.0.lock().unwrap();
            event.record(&mut Fields(&mut text));
            text.push('\n');
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// A parameter of the database address that the driver does not read is refused by its name
    /// before the driver sees the address: the driver would write it to the log with its value
    /// (sqlx logs `sslpassword=<the passphrase>` at WARN). The refusal prints the address
    /// without its query, and nothing in the log holds the value.
    #[tokio::test]
    async fn a_parameter_the_driver_does_not_read_is_refused_by_its_name() {
        let written = Arc::new(Mutex::new(String::new()));
        let _default = tracing::subscriber::set_default(Written(written.clone()));
        let refused = connect("postgres://127.0.0.1:1/x?sslpassword=key-password", 1)
            .await
            .expect_err("an address with sslpassword is refused")
            .to_string();
        let log = written.lock().unwrap().clone();
        assert!(!log.contains("key-password"), "the log holds it: {log}");
        assert!(!refused.contains("key-password"), "{refused}");
        assert!(
            refused.contains("sslpassword") && refused.contains("postgres://127.0.0.1:1/x"),
            "{refused}"
        );
    }
}
