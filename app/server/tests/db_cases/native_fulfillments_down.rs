//! The way back from 0089 (Native fulfillments): the down script gives back the schema the
//! migrations before it left, from a database holding rows past `placed` (an import closed
//! `imported` with its fulfillment, an open import beside a file in Plex); the upgrade then
//! applies again.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

/// The down script of 0089, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0089_native_fulfillments.sql"
);

/// An import closed `imported` with its file in Plex and its request fulfilled, and an import
/// still `placed` with one file in Plex beside one placed.
const PAST_PLACED: &str = r#"
    BEGIN;
    SET LOCAL session_replication_role = replica;
    INSERT INTO native_imports (id, client, download_id, library_id, library_revision, kind,
                                tmdb_id, title, profile, release, protocol, state, intent_id,
                                closed_at)
        VALUES (1, 'qbittorrent', 'AAAA1', 'films', 1, 'movie', 4242, 'Fixture Film',
                'movies-hd', 'Fixture.Film', 'torrent', 'imported', 7, now()),
               (2, 'qbittorrent', 'AAAA2', 'series', 1, 'show', 4343, 'Fixture Show',
                'shows-hd', 'Fixture.Show', 'torrent', 'placed', NULL, NULL);
    INSERT INTO native_import_files (import_id, ordinal, relative, source, kind, state,
                                     plex_item, plex_part, plex_edition, in_server_at)
        VALUES (1, 0, 'a.mkv', '/d/a.mkv', 'video', 'in_server', '501', '601', 'Director''s Cut', now()),
               (2, 0, 'e1.mkv', '/d/e1.mkv', 'video', 'in_server', '701', '801', NULL, now()),
               (2, 1, 'e2.mkv', '/d/e2.mkv', 'video', 'placed', NULL, NULL, NULL, NULL);
    INSERT INTO native_fulfillments (reference, scope, import_id, ordinal)
        VALUES ('intent:7', 'movie', 1, 0);
    COMMIT;
"#;

#[tokio::test]
async fn the_down_script_of_0089_gives_back_the_schema_before_it_from_rows_past_placed() {
    let Some(t) = TestDb::bare("native_fulfillments_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(88, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR
        .run_to(89, p)
        .await
        .expect("the upgrade applies");
    sqlx::raw_sql(PAST_PLACED).execute(p).await.unwrap();

    let script =
        std::fs::read_to_string(DOWN).expect("server/rollback/0089_native_fulfillments.sql");
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(p)
        .await
        .expect("the down script applies");
    let after = schema(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    assert!(!applied(p, 89).await);
    // The rows past placed stay as they were, under 0063's checks.
    let kept: Vec<(i64, i32, String, Option<String>)> = sqlx::query_as(
        "SELECT import_id, ordinal, state, plex_item FROM native_import_files
          ORDER BY import_id, ordinal",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(
        kept,
        [
            (1, 0, "in_server".to_string(), Some("501".to_string())),
            (2, 0, "in_server".to_string(), Some("701".to_string())),
            (2, 1, "placed".to_string(), None),
        ]
    );
    let states: Vec<String> = sqlx::query_scalar("SELECT state FROM native_imports ORDER BY id")
        .fetch_all(p)
        .await
        .unwrap();
    assert_eq!(states, ["imported", "placed"]);

    db::migrate(p).await.expect("the upgrade applies again");
    assert!(applied(p, 89).await);
    t.drop_db().await;
}
