//! The database: the platform's pool and migration runner, with the migrations in
//! `server/migrations`.

use super::config::Config;
use singularr_platform::db as platform;
use singularr_platform::http::ReadyCheck;
use sqlx::PgPool;

/// A pool over another login: Singularr Requests' role (`deploy/requests-role.sql`).
pub use singularr_platform::db::connect as connect_url;
pub use singularr_platform::db::{connect_lazy, connect_lazy_as};

/// The migrations in `server/migrations`, embedded at build time.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub async fn connect(config: &Config) -> Result<PgPool, sqlx::Error> {
    platform::connect(
        &config.bootstrap.database_url,
        config.bootstrap.db_max_connections,
    )
    .await
}

pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    let refused = |words| sqlx::migrate::MigrateError::Execute(sqlx::Error::InvalidArgument(words));
    owner_may_lock(pool).await.map_err(refused)?;
    restore_finished(pool).await.map_err(refused)?;
    platform::migrate(pool, &MIGRATOR).await?;
    // Again after the migrations: a restore that took the lock before this start did and
    // stopped while this start waited for it.
    restore_finished(pool).await.map_err(refused)?;
    // The hold a restore asked for, written before anything runs (singularr_platform::hold).
    singularr_platform::hold::take_up(pool)
        .await
        .map_err(sqlx::migrate::MigrateError::Execute)?;
    Ok(())
}

/// The table a restore (`singularrd restore`, `restore-check`; singularr::backup) commits before
/// it loads a backup and drops in its last transaction, once the backup's privileges, its acts
/// made unknown and its journal are written. While it exists, the restore did not finish.
pub const RESTORE_OPEN: &str = "singularr_restore_open";

/// What a start says of a database a restore did not finish.
pub const RESTORE_UNFINISHED: &str = "a restore into this database did not finish: drop the database, make it again and restore the backup again. A start would send the acts that were open at the backup.";

/// A database a restore did not finish is refused before the migrations, and so before
/// anything is sent: its acts open at the backup were not made unknown.
pub async fn restore_finished(pool: &PgPool) -> Result<(), String> {
    let open: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(format!("public.{RESTORE_OPEN}"))
        .fetch_one(pool)
        .await
        .map_err(|e| format!("whether a restore into this database finished was not read: {e}"))?;
    if open {
        return Err(format!("This database: {RESTORE_UNFINISHED}"));
    }
    Ok(())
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

/// The migration that makes the owner's sign-in tables (`0077_owner_sign_in.sql`).
pub const OWNER_SIGN_IN: i64 = 77;

/// Whether the database has applied migration `version`. A database without the migrations'
/// table has applied none. Reads only: nothing is migrated.
pub async fn applied(pool: &PgPool, version: i64) -> Result<bool, sqlx::Error> {
    match singularr_platform::store::applied_migrations(pool).await {
        Ok(applied) => Ok(applied.contains(&version)),
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42P01") => Ok(false),
        Err(e) => Err(e),
    }
}

/// Descriptions of the embedded migrations the database has not applied.
pub async fn pending_migrations(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    platform::pending_migrations(pool, &MIGRATOR).await
}

/// Ready means the database answers and every embedded migration is applied.
pub fn ready_check(pool: PgPool) -> ReadyCheck {
    platform::ready_check(pool, &MIGRATOR)
}
