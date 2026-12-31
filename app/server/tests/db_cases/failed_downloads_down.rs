//! The way back from 0093 (failed downloads): the down script gives back the schema the
//! migrations before it left, from a database holding a grab first read Failed and a failure
//! recorded and allowed again; the grabs stay. The upgrade then applies again. It refuses, and
//! changes nothing, once a migration was applied after 93.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

/// The down script of 0093, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0093_failed_downloads.sql"
);

/// Two grabs: one whose download a read listed as Failed, one whose failure is recorded and
/// allowed again.
const FAILED: &str = r#"
    BEGIN;
    SET LOCAL session_replication_role = replica;
    INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind, tmdb_id,
                              title, profile, source, indexer_id, indexer, release_key, release,
                              protocol, info_hash, client, mark, download_id, searched_at,
                              verdict, failed_seen_at)
        VALUES (1, 'films', 1, 'Films', 'movie', 4242, 'Fixture Film', 'movies-hd', 'znab', 7,
                'Indexer', 'guid-1', 'Fixture.Film.WEB-DL', 'torrent', repeat('A', 40),
                'qbittorrent', 'mark-1', repeat('A', 40), now(), 'accepted', now()),
               (2, 'films', 1, 'Films', 'movie', 4343, 'Other Film', 'movies-hd', 'znab', 7,
                'Indexer', 'guid-2', 'Other.Film.WEB-DL', 'usenet', NULL,
                'sabnzbd', 'mark-2', 'SABNZBD_NZO_1', now(), 'accepted', NULL);
    INSERT INTO failed_releases (act_id, open_key, library_id, kind, tmdb_id, title, source,
                                 indexer_id, indexer, release_key, download_id, release,
                                 protocol, client, client_name, message, search, search_reason,
                                 allowed_at, allowed_by)
        VALUES (2, 'grab:films:movie-4343:any', 'films', 'movie', 4343, 'Other Film', 'znab', 7,
                'Indexer', 'guid-2', 'SABNZBD_NZO_1', 'Other.Film.WEB-DL', 'usenet', 'sabnzbd',
                'SABnzbd', 'Failed', 'skipped', 'In the library', now(), 'user:o');
    COMMIT;
"#;

#[tokio::test]
async fn the_down_script_of_0093_gives_back_the_schema_before_it_and_refuses_after_a_later_one() {
    let Some(t) = TestDb::bare("failed_downloads_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(92, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR
        .run_to(93, p)
        .await
        .expect("the upgrade applies");
    sqlx::raw_sql(FAILED).execute(p).await.unwrap();

    let script = std::fs::read_to_string(DOWN).expect("server/rollback/0093_failed_downloads.sql");
    sqlx::raw_sql(sqlx::AssertSqlSafe(script.clone()))
        .execute(p)
        .await
        .expect("the down script applies");
    let after = schema(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    assert!(!applied(p, 93).await);
    // The grabs stay as they were.
    let kept: Vec<(i64, String, Option<String>)> =
        sqlx::query_as("SELECT act_id, client, download_id FROM native_grabs ORDER BY act_id")
            .fetch_all(p)
            .await
            .unwrap();
    assert_eq!(
        kept,
        [
            (1, "qbittorrent".to_string(), Some("A".repeat(40))),
            (2, "sabnzbd".to_string(), Some("SABNZBD_NZO_1".to_string())),
        ]
    );

    db::migrate(p).await.expect("the upgrade applies again");
    assert!(applied(p, 93).await);
    // A migration applied after 93: the script refuses and changes nothing.
    sqlx::query(
        "INSERT INTO _sqlx_migrations
             (version, description, success, checksum, execution_time, installed_on)
         SELECT (SELECT max(version) + 1 FROM _sqlx_migrations), 'another branch', true,
                '\\x00'::bytea, 0, installed_on + interval '1 second'
         FROM _sqlx_migrations WHERE version = 93",
    )
    .execute(p)
    .await
    .unwrap();
    let mut conn = p.acquire().await.unwrap();
    let refused = sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *conn)
        .await
        .expect_err("the down script refuses after a later migration");
    assert!(
        refused
            .to_string()
            .contains("the down script of 0093 refuses: a migration was applied after 93"),
        "{refused}"
    );
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(applied(p, 93).await);
    let table: bool =
        sqlx::query_scalar("SELECT to_regclass('public.failed_releases') IS NOT NULL")
            .fetch_one(p)
            .await
            .unwrap();
    assert!(table, "the refusal changed nothing");
    t.drop_db().await;
}
