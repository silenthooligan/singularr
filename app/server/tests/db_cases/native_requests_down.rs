//! The way back from 0079 (requests fulfilled by Singularr): the down script gives back the
//! schema the migrations before it left, My requests as 0042 made it included, with a decided
//! request in place; the upgrade then applies again.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

/// The down script of 0079, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0079_native_requests.sql"
);

/// A viewer set to automatic approval, a request of theirs decided as Native, an episode
/// request of theirs the owner declined, and the same episode asked again after the decline
/// (review 2, finding 1: the two receipts stood side by side under 0037's index).
const DECIDED: &str = r#"
    BEGIN;
    SET LOCAL session_replication_role = replica;
    INSERT INTO request_viewer_grants (plex_account_id, display_name, allowed, generation, auto_approve)
        VALUES (5001, 'First Viewer', true, 0, true);
    INSERT INTO request_intents (id, plex_account_id, display_name, kind, tmdb_id, seasons, state)
        VALUES (1, 5001, 'First Viewer', 'movie', 603, '{}', 'shadow');
    INSERT INTO native_requests (intent_id, library_id, state, decided_by)
        VALUES (1, 'films', 'approved', 'requests:auto');
    INSERT INTO request_intents (id, plex_account_id, display_name, kind, tmdb_id, seasons,
                                 episode_number, state, owner_declined)
        VALUES (2, 5001, 'First Viewer', 'show', 1396, '{1}', 2, 'shadow', true);
    INSERT INTO native_requests (intent_id, library_id, seasons, episode, state, reason, decided_by)
        VALUES (2, NULL, '{1}', 2, 'declined', 'Not this one', 'user:owner@example.com');
    INSERT INTO request_intents (id, plex_account_id, display_name, kind, tmdb_id, seasons,
                                 episode_number, state)
        VALUES (3, 5001, 'First Viewer', 'show', 1396, '{1}', 2, 'shadow');
    COMMIT;
"#;

/// The text of 0043's trigger function, which 0079 replaces and its down script gives back.
const RECONFIRM_BODY: &str = "SELECT md5(prosrc) FROM pg_proc
     WHERE proname = 'reconfirm_requested_episode' AND pronamespace = 'public'::regnamespace";

#[tokio::test]
async fn the_down_script_of_0079_gives_back_the_schema_before_it_and_the_upgrade_applies_again() {
    let Some(t) = TestDb::bare("native_requests_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(78, p).await.unwrap();
    let before = schema(p).await;
    // `schema` compares a function's signature, not its text: 0043's trigger function, which 0079
    // replaces, is compared by its body (review 2, note 2).
    let body_before: String = sqlx::query_scalar(RECONFIRM_BODY)
        .fetch_one(p)
        .await
        .unwrap();
    db::MIGRATOR
        .run_to(79, p)
        .await
        .expect("the upgrade applies");
    sqlx::raw_sql(DECIDED).execute(p).await.unwrap();

    let script = std::fs::read_to_string(DOWN).expect("server/rollback/0079_native_requests.sql");
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(p)
        .await
        .expect("the down script applies");
    let after = schema(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    assert!(!applied(p, 79).await);
    let body_after: String = sqlx::query_scalar(RECONFIRM_BODY)
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(
        body_after, body_before,
        "reconfirm_requested_episode() is 0043's again"
    );
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM request_intents")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(kept, 3);
    // The owner's decline is kept as the gate's result, which 0037's index reads.
    let declined: Option<String> = sqlx::query_scalar(
        "SELECT outcome -> 'gate' ->> 'result' FROM request_intents WHERE id = 2",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(declined.as_deref(), Some("decline"));

    db::migrate(p).await.expect("the upgrade applies again");
    assert!(applied(p, 79).await);
    t.drop_db().await;
}

/// Note 13 of review 1: the fulfillment's wake-up function is closed to PUBLIC, as every
/// function of the migrations is (rule R20).
#[tokio::test]
async fn the_wake_up_function_of_0079_is_closed_to_public() {
    let Some(t) = TestDb::new("native_requests_closed").await else {
        return;
    };
    let open: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_proc p,
                               aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                        WHERE p.proname = 'native_requests_notify' AND a.grantee = 0)",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert!(!open, "native_requests_notify() is open to PUBLIC");
    t.drop_db().await;
}
