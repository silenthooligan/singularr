//! The way back from 0073 (native monitoring): the down script drops what 0073 made and its row,
//! and the upgrade then applies again; it refuses, and changes nothing, without 73 and once a
//! migration was applied after 73, by version or by the time it was installed.

use super::{TestDb, db};
use serde_json::Value;
use sqlx::PgPool;

/// The down script of 0073, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0073_native_monitoring.sql"
);

/// A Native movie library and one choice in it.
const CHOICE: &str = r#"
    INSERT INTO defined_libraries (id, creation_key, definition) VALUES ('films', 'films',
        '{"kind": "movie", "choices": {"displayName": "Films", "mode": "native", "manager": null,
          "profile": "movies-hd", "visible": true}, "destinations": []}');
    INSERT INTO native_monitoring (library_id, kind, tmdb_id, monitored, set_by)
        VALUES ('films', 'movie', 603, true, 'user:owner@example.com');
"#;

/// Run the down script as one string on one connection. A refusal leaves the script's own
/// transaction aborted: it is rolled back before the connection goes back to the pool.
async fn roll_back(pool: &PgPool) -> Result<(), sqlx::Error> {
    let script = std::fs::read_to_string(DOWN).expect("server/rollback/0073_native_monitoring.sql");
    let mut conn = pool.acquire().await?;
    let done = sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *conn)
        .await
        .map(|_| ());
    if done.is_err() {
        sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await?;
    }
    done
}

/// The schema of `public` (columns, constraints, indexes, views, triggers and functions) and the
/// migrations applied, as values that compare exactly.
pub(super) async fn schema(pool: &PgPool) -> Vec<(&'static str, Value)> {
    let parts = [
        (
            "columns",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(table_name, column_name, ordinal_position,
                    data_type, is_nullable, column_default) ORDER BY table_name, ordinal_position), '[]')
             FROM information_schema.columns WHERE table_schema = 'public'",
        ),
        (
            "constraints",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(conrelid::regclass::text, conname,
                    pg_get_constraintdef(oid)) ORDER BY conrelid::regclass::text, conname), '[]')
             FROM pg_constraint WHERE connamespace = 'public'::regnamespace",
        ),
        (
            "indexes",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(tablename, indexname, indexdef)
                    ORDER BY tablename, indexname), '[]')
             FROM pg_indexes WHERE schemaname = 'public'",
        ),
        (
            "views",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(viewname, definition) ORDER BY viewname), '[]')
             FROM pg_views WHERE schemaname = 'public'",
        ),
        (
            "triggers",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(event_object_table, trigger_name,
                    event_manipulation, action_statement)
                    ORDER BY event_object_table, trigger_name, event_manipulation), '[]')
             FROM information_schema.triggers WHERE trigger_schema = 'public'",
        ),
        (
            "functions",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(proname,
                    pg_get_function_identity_arguments(oid), prosecdef, proconfig)
                    ORDER BY proname, pg_get_function_identity_arguments(oid)), '[]')
             FROM pg_proc WHERE pronamespace = 'public'::regnamespace",
        ),
        (
            "migrations",
            "SELECT jsonb_agg(jsonb_build_array(version, description, success, encode(checksum, 'hex'))
                    ORDER BY version)
             FROM _sqlx_migrations",
        ),
    ];
    let mut out = Vec::new();
    for (name, sql) in parts {
        let value: Value = sqlx::query_scalar(sql)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        out.push((name, value));
    }
    out
}

pub(super) async fn applied(pool: &PgPool, version: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM _sqlx_migrations WHERE version = $1)")
        .bind(version)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn choices(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM native_monitoring")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// S1. After 0073 and a choice, the down script gives back the schema the migrations before it
/// left: the table, its two functions and the two triggers on the libraries gone, row 73 deleted,
/// the library kept. The upgrade then applies again.
#[tokio::test]
async fn the_down_script_of_0073_gives_back_the_schema_before_it_and_the_upgrade_applies_again() {
    let Some(t) = TestDb::bare("monitoring_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(72, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR
        .run_to(73, p)
        .await
        .expect("the upgrade applies");
    sqlx::raw_sql(CHOICE).execute(p).await.unwrap();

    roll_back(p).await.expect("the down script applies");
    let after = schema(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    let left: (bool, i64, i64) = sqlx::query_as(
        "SELECT to_regclass('public.native_monitoring') IS NULL,
                (SELECT count(*) FROM pg_proc
                 WHERE proname IN ('native_monitoring_kind', 'native_monitoring_library_changed')),
                (SELECT count(*) FROM pg_trigger
                 WHERE tgrelid = 'defined_libraries'::regclass AND tgname LIKE 'native_monitoring%')",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(left, (true, 0, 0));
    assert!(!applied(p, 73).await);
    let library: i64 = sqlx::query_scalar("SELECT count(*) FROM defined_libraries")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(library, 1);

    db::migrate(p).await.expect("the upgrade applies again");
    assert!(applied(p, 73).await);
    assert_eq!(choices(p).await, 0);
    t.drop_db().await;
}

/// S1. The down script refuses, and changes nothing, once a migration was applied after 73: one
/// of a later version, one of an earlier version installed after it (another branch's, out of
/// order), and one of a later version installed before it (a later pull request shipped first).
/// Without 73 it refuses too.
#[tokio::test]
async fn the_down_script_of_0073_refuses_after_a_later_migration_and_without_73() {
    let Some(t) = TestDb::bare("monitoring_down_refused").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(73, p).await.unwrap();
    sqlx::raw_sql(CHOICE).execute(p).await.unwrap();
    let before = schema(p).await;
    let later: i64 = sqlx::query_scalar("SELECT max(version) + 1 FROM _sqlx_migrations")
        .fetch_one(p)
        .await
        .unwrap();
    let earlier: Option<i64> = sqlx::query_scalar(
        "SELECT min(v) FROM generate_series(1::bigint, 72) v
         WHERE v NOT IN (SELECT version FROM _sqlx_migrations)",
    )
    .fetch_one(p)
    .await
    .unwrap();
    // Seconds after 73's: a later number applied after it, an earlier number applied after it
    // (out of order), and a later number applied before it (a later pull request shipped first,
    // T3 of the re-review).
    for (version, after) in [
        (later, 1.0_f64),
        (
            earlier.expect("a version below 73 that is not applied"),
            1.0,
        ),
        (later, -1.0),
    ] {
        sqlx::query(
            "INSERT INTO _sqlx_migrations
                 (version, description, success, checksum, execution_time, installed_on)
             SELECT $1, 'another branch', true, '\\x00'::bytea, 0,
                    installed_on + $2::float8 * interval '1 second'
             FROM _sqlx_migrations WHERE version = 73",
        )
        .bind(version)
        .bind(after)
        .execute(p)
        .await
        .unwrap();
        let refused = roll_back(p).await.expect_err("the down script refuses");
        assert!(
            refused
                .to_string()
                .contains("the down script of 0073 refuses: a migration was applied after 73"),
            "{version}: {refused}"
        );
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
            .bind(version)
            .execute(p)
            .await
            .unwrap();
        assert_eq!(schema(p).await, before, "{version}");
        assert_eq!(choices(p).await, 1);
    }
    // Without its row, 73 is not applied as far as the script can tell.
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 73")
        .execute(p)
        .await
        .unwrap();
    let refused = roll_back(p).await.expect_err("the down script refuses");
    assert!(
        refused.to_string().contains(
            "the down script of 0073 refuses: migration 73 (native monitoring) is not applied"
        ),
        "{refused}"
    );
    assert_eq!(choices(p).await, 1);
    t.drop_db().await;
}
