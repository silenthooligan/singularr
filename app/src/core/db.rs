//! The database: the platform's pool and migration runner, with the migrations in
//! `app/migrations`.

use super::config::Config;
use singularr_platform::db as platform;
use singularr_platform::http::ReadyCheck;
use sqlx::PgPool;

/// A pool over another login: Singularr Requests' role (`deploy/requests-role.sql`).
pub use singularr_platform::db::connect as connect_url;

/// The migrations in `app/migrations`, embedded at build time.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub async fn connect(config: &Config) -> Result<PgPool, sqlx::Error> {
    platform::connect(
        &config.bootstrap.database_url,
        config.bootstrap.db_max_connections,
    )
    .await
}

pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    if let Err(words) = owner_may_lock(pool).await {
        return Err(sqlx::migrate::MigrateError::Execute(
            sqlx::Error::InvalidArgument(words),
        ));
    }
    platform::migrate(pool, &MIGRATOR).await
}

/// Whether this login may take the advisory locks the owner takes (the migrations', the
/// journal's, the jobs'). Where `deploy/requests-role.sql` ran as postgres, they are the
/// owner's alone: a login that is not the owner of Singularr's tables is told so, with the
/// script that gives them, before anything waits on a lock it may not take.
pub async fn owner_may_lock(pool: &PgPool) -> Result<(), String> {
    let (login, may, owner): (String, bool, Option<String>) = sqlx::query_as(
        "SELECT current_user::text,
                coalesce(bool_and(has_function_privilege(p.oid, 'EXECUTE')), true),
                (SELECT pg_get_userbyid(c.relowner)::text FROM pg_class c
                 WHERE c.oid = to_regclass('public._sqlx_migrations'))
         FROM pg_proc p
         WHERE p.pronamespace = 'pg_catalog'::regnamespace
           AND p.proname ~ '^pg_(try_)?advisory_'",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| format!("what this login may do in the database was not read: {e}"))?;
    if may {
        return Ok(());
    }
    Err(match owner {
        Some(owner) => format!(
            "This login ({login}) may not take the advisory locks Singularr's migrations and journal take: in this database deploy/requests-role.sql gave them to the owner of Singularr's tables ({owner}) alone. Connect as {owner} (or a login that is a member of it, or a superuser), or make {login} the owner of the tables and run deploy/requests-role.sql as postgres again."
        ),
        None => format!(
            "This login ({login}) may not take the advisory locks Singularr's migrations take in this database. Give it EXECUTE on the pg_advisory functions, or run Singularr as a login that has it and then deploy/requests-role.sql as postgres."
        ),
    })
}

/// Whether the database refused a row for what it holds (its data, a check, a trigger's
/// exception: SQLSTATE classes 22, 23 and P0), not for the connection or the transaction. A pass
/// skips and counts such a row, and commits the rest.
pub fn refused(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|code| {
            ["22", "23", "P0"]
                .iter()
                .any(|class| code.starts_with(class))
        })
}

/// Descriptions of the embedded migrations the database has not applied.
pub async fn pending_migrations(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    platform::pending_migrations(pool, &MIGRATOR).await
}

/// Ready means the database answers and every embedded migration is applied.
pub fn ready_check(pool: PgPool) -> ReadyCheck {
    platform::ready_check(pool, &MIGRATOR)
}
