//! The way back from 0085 (processing triggers): the down script drops the protections and the
//! marker of the tags read, turns a rule's queued entry into a sent one, switches off the rules on
//! Singularr's flows, gives back the outcomes and the claim index 0028 made, and deletes its row;
//! the upgrade then applies again, and the tag read protects the tagged titles again. It refuses,
//! and changes nothing, without 85 and once a migration was applied after 85.

use super::native_monitoring_down::schema;
use super::{TestDb, db};
use singularr::processing::protections;
use sqlx::PgPool;

/// The down script of 0085, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0085_processing_triggers.sql"
);

/// A rule on one of Singularr's flows and one on a service's, each with an entry that holds the
/// file's claim, and a protection.
const RULES: &str = r#"
    INSERT INTO processing_rules (id, name, enabled, run_on, service, flow, created_by, updated_by)
        VALUES (1, 'Convert H.264', true, 'import', 'singularr', 'convert-hevc', 'user:o', 'user:o'),
               (2, 'Atmos', true, 'import', 'bridge', 'audio', 'user:o', 'user:o');
    INSERT INTO processing_rule_log (rule_id, rule_version, path, service, flow, outcome, run_id)
        VALUES (1, 1, '/media/movies/A (2001)/A.mkv', 'singularr', 'convert-hevc', 'queued', '7'),
               (2, 1, '/media/movies/B (2002)/B.mkv', 'bridge', 'audio', 'sent', 'job-1');
    INSERT INTO processing_protections (kind, tmdb_id, reason, set_by)
        VALUES ('movie', 603, 'Kept as released', 'user:o');
"#;

/// A title a manager tag keeps from processing, as the catalog read it.
const TAGGED: &str = r#"
    INSERT INTO libraries (id, name) VALUES ('radarr', 'Movies') ON CONFLICT DO NOTHING;
    INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
        VALUES ('movie:604', 'movie', 604, 'Film', 'film', 2001);
    INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, path, tags)
        SELECT 'radarr', 124, id, 'radarr', '/media/movies/Film (2001)', '{keep}'
        FROM titles WHERE tmdb_id = 604;
"#;

/// The reader of the tags asks a function of a later migration (0148). On the schema of 0085 it
/// answers what it would have then: the tags the managers name.
const TAGS_OF: &str = "CREATE FUNCTION title_tags_of(bigint) RETURNS text[] LANGUAGE sql STABLE AS
    'SELECT ARRAY(SELECT DISTINCT unnest(tags) FROM title_engines WHERE title_id = $1)'";

/// The catalog's id of the tagged title.
async fn tagged(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT id FROM titles WHERE tmdb_id = 604")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Whether the marker of the tags read is there.
async fn tags_marked(pool: &PgPool) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM markers WHERE scope = 'processing' AND name = $1)",
    )
    .bind(protections::TAGS_READ)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Run the down script as one string on one connection. A refusal leaves the script's own
/// transaction aborted: it is rolled back before the connection goes back to the pool.
async fn roll_back(pool: &PgPool) -> Result<(), sqlx::Error> {
    let script =
        std::fs::read_to_string(DOWN).expect("server/rollback/0085_processing_triggers.sql");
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

async fn applied(pool: &PgPool, version: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM _sqlx_migrations WHERE version = $1)")
        .bind(version)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The rules' switches and their entries' outcomes, by id.
async fn rules_and_log(pool: &PgPool) -> (Vec<(i64, bool)>, Vec<(i64, String, Option<String>)>) {
    let rules = sqlx::query_as("SELECT id, enabled FROM processing_rules ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap();
    let log =
        sqlx::query_as("SELECT rule_id, outcome, run_id FROM processing_rule_log ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap();
    (rules, log)
}

/// After 0085, rules on both kinds of target, a protection and a tag read, the down script gives
/// back the schema the migrations before it left: the protections and the marker of the tags read
/// gone, the queued entry sent with its run kept, the rule on Singularr's flow off and the
/// service's rule as it was, row 85 deleted. The upgrade then applies again, and the next read of
/// the tag protects the tagged title again.
#[tokio::test]
async fn the_down_script_of_0085_gives_back_the_schema_before_it_and_the_upgrade_applies_again() {
    let Some(t) = TestDb::bare("triggers_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(84, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR
        .run_to(85, p)
        .await
        .expect("the upgrade applies");
    sqlx::raw_sql(RULES).execute(p).await.unwrap();
    sqlx::raw_sql(TAGGED).execute(p).await.unwrap();
    let tags = vec!["keep".to_string()];
    sqlx::raw_sql(TAGS_OF).execute(p).await.unwrap();
    assert_eq!(protections::read_tags(p, &tags).await.unwrap(), 1);
    assert!(tags_marked(p).await);
    let title = tagged(p).await;
    assert!(protections::protected(p, title, &[]).await.unwrap());
    sqlx::raw_sql("DROP FUNCTION title_tags_of(bigint)")
        .execute(p)
        .await
        .unwrap();

    roll_back(p).await.expect("the down script applies");
    let after = schema(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    let gone: bool =
        sqlx::query_scalar("SELECT to_regclass('public.processing_protections') IS NULL")
            .fetch_one(p)
            .await
            .unwrap();
    assert!(gone);
    assert!(!applied(p, 85).await);
    assert_eq!(
        rules_and_log(p).await,
        (
            vec![(1, false), (2, true)],
            vec![
                (1, "sent".to_string(), Some("7".to_string())),
                (2, "sent".to_string(), Some("job-1".to_string())),
            ]
        )
    );
    // The claim index of 0028 holds again: a second sent entry for the same file is refused.
    let twice = sqlx::query(
        "INSERT INTO processing_rule_log (rule_id, rule_version, path, service, flow, outcome)
         VALUES (2, 1, '/media/movies/A (2001)/A.mkv', 'bridge', 'audio', 'sent')",
    )
    .execute(p)
    .await;
    assert!(
        twice.is_err(),
        "the file's claim holds after the down script"
    );

    db::migrate(p).await.expect("the upgrade applies again");
    assert!(applied(p, 85).await);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_protections")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    // The rules pass reads the tag again: the tagged title is protected again.
    assert_eq!(protections::read_tags(p, &tags).await.unwrap(), 1);
    assert!(protections::protected(p, title, &[]).await.unwrap());
    t.drop_db().await;
}

/// The down script refuses, and changes nothing, once a migration was applied after 85: one of a
/// later version, one of an earlier version installed after it, and one of a later version
/// installed before it. Without 85 it refuses too.
#[tokio::test]
async fn the_down_script_of_0085_refuses_after_a_later_migration_and_without_85() {
    let Some(t) = TestDb::bare("triggers_down_refused").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(85, p).await.unwrap();
    sqlx::raw_sql(RULES).execute(p).await.unwrap();
    let before = schema(p).await;
    let held = rules_and_log(p).await;
    let later: i64 = sqlx::query_scalar("SELECT max(version) + 1 FROM _sqlx_migrations")
        .fetch_one(p)
        .await
        .unwrap();
    let earlier: Option<i64> = sqlx::query_scalar(
        "SELECT min(v) FROM generate_series(1::bigint, 84) v
         WHERE v NOT IN (SELECT version FROM _sqlx_migrations)",
    )
    .fetch_one(p)
    .await
    .unwrap();
    for (version, after) in [
        (later, 1.0_f64),
        (
            earlier.expect("a version below 85 that is not applied"),
            1.0,
        ),
        (later, -1.0),
    ] {
        sqlx::query(
            "INSERT INTO _sqlx_migrations
                 (version, description, success, checksum, execution_time, installed_on)
             SELECT $1, 'another branch', true, '\\x00'::bytea, 0,
                    installed_on + $2::float8 * interval '1 second'
             FROM _sqlx_migrations WHERE version = 85",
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
                .contains("the down script of 0085 refuses: a migration was applied after 85"),
            "{version}: {refused}"
        );
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
            .bind(version)
            .execute(p)
            .await
            .unwrap();
        assert_eq!(schema(p).await, before, "{version}");
        assert_eq!(rules_and_log(p).await, held, "{version}");
    }
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 85")
        .execute(p)
        .await
        .unwrap();
    let refused = roll_back(p).await.expect_err("the down script refuses");
    assert!(
        refused.to_string().contains(
            "the down script of 0085 refuses: migration 85 (processing triggers) is not applied"
        ),
        "{refused}"
    );
    assert_eq!(rules_and_log(p).await, held);
    t.drop_db().await;
}
