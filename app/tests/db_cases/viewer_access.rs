use super::*;
use singularr::face::session::{new_token, token_sha256};
use singularr::requests::store as rs;

async fn sign_viewer(face: &PgPool, id: i64) -> Result<String, sqlx::Error> {
    let token = new_token();
    rs::insert_session(
        face,
        &token_sha256(&token),
        id,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await?;
    Ok(token)
}

#[tokio::test]
async fn native_viewers_keep_separate_receipts_and_revoked_sessions_stay_ended() {
    let Some(t) = TestDb::new("nativeviewers").await else {
        return;
    };
    let (role, face) = face_role(&t).await;
    let id = 1_000_007;
    assert!(rs::portal_viewers(&t.pool).await.unwrap().is_empty());
    let private_functions: bool = sqlx::query_scalar(
        "SELECT NOT (has_function_privilege('request_sessions_from_account()', 'execute')
           OR has_function_privilege('request_intents_from_session()', 'execute'))",
    )
    .fetch_one(&face)
    .await
    .unwrap();
    assert!(private_functions);
    assert!(sign_viewer(&face, id).await.is_err());
    let first = rs::set_portal_viewer(&t.pool, id, "Same name", true)
        .await
        .unwrap();
    assert!(first.allowed);
    assert_eq!(first.source, "native");
    rs::set_portal_viewer(&t.pool, id + 1, "Same name", true)
        .await
        .unwrap();
    let a = sign_viewer(&face, id).await.unwrap();
    let b = sign_viewer(&face, id + 1).await.unwrap();
    let account = rs::face_account(&face, id).await.unwrap().unwrap();
    assert!(!account.is_owner);
    assert_eq!(account.seerr_user_id, None);
    let w = rs::IntentWrite {
        kind: "show",
        tmdb_id: 5032,
        seasons: &[0],
        episode_number: Some(2),
        episode_tmdb_id: Some(7032),
        episode_tvdb_id: None,
        title: Some("A series"),
        year: None,
    };
    rs::insert_intent(&face, &a, &w).await.unwrap();
    let mine = rs::face_my_requests(&face, &a).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].episode_number, Some(2));
    assert!(rs::face_my_requests(&face, &b).await.unwrap().is_empty());
    let worker = singularr::requests::rules::Rules {
        owners: vec![id],
        max_seasons: 2,
        season_gate: true,
    };
    singularr::requests::intents::process_new(&t.pool, &Journal::new(), &worker)
        .await
        .unwrap();
    let outcome: serde_json::Value =
        sqlx::query_scalar("SELECT outcome FROM request_intents WHERE id = $1")
            .bind(mine[0].id)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(outcome["owner"], false);
    assert!(outcome["would_send"].is_null());

    let forbidden = rs::set_portal_viewer(&face, id + 2, "Visitor", true)
        .await
        .unwrap_err();
    assert!(denied(&forbidden), "{forbidden}");
    let blocked = rs::set_portal_viewer(&t.pool, id, "Viewer", false)
        .await
        .unwrap();
    assert_eq!(blocked.display_name, "Same name");
    assert!(!blocked.allowed);
    assert!(rs::face_account(&face, id).await.unwrap().is_none());
    assert!(sign_viewer(&face, id).await.is_err());
    assert!(rs::face_session(&face, &a).await.unwrap().is_none());
    assert!(rs::insert_intent(&face, &a, &w).await.is_err());
    rs::set_portal_viewer(&t.pool, id, "Renamed", true)
        .await
        .unwrap();
    assert!(rs::face_session(&face, &a).await.unwrap().is_none());
    assert!(rs::face_my_requests(&face, &a).await.unwrap().is_empty());
    let again = sign_viewer(&face, id).await.unwrap();
    assert_eq!(
        rs::face_my_requests(&face, &again).await.unwrap()[0].id,
        mine[0].id
    );
    assert!(rs::face_session(&face, &b).await.unwrap().is_some());
    let expired = new_token();
    rs::insert_session(
        &face,
        &token_sha256(&expired),
        id,
        chrono::Utc::now() - chrono::Duration::seconds(10),
    )
    .await
    .unwrap();
    assert!(rs::face_session(&face, &expired).await.unwrap().is_none());
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn synced_viewers_survive_upgrade_and_owner_blocks_take_precedence_over_sync() {
    let Some(t) = TestDb::bare("syncedviewers").await else {
        return;
    };
    db::MIGRATOR.run_to(43, &t.pool).await.unwrap();
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let id = 1_000_007;
    let before = sign_viewer(&face, id).await.unwrap();
    let missing = sign_viewer(&face, 1_000_001).await.unwrap();
    sqlx::query("DELETE FROM seerr_users WHERE is_owner")
        .execute(&t.pool)
        .await
        .unwrap();
    db::migrate(&t.pool).await.unwrap();
    assert_eq!(
        rs::face_session(&face, &before)
            .await
            .unwrap()
            .unwrap()
            .seerr_user_id,
        Some(7)
    );
    assert!(rs::face_session(&face, &missing).await.unwrap().is_none());
    let inherited = rs::portal_viewers(&t.pool).await.unwrap();
    assert!(
        inherited
            .iter()
            .all(|row| row.allowed && row.source == "seerr")
    );
    rs::set_portal_viewer(&t.pool, 1_000_001, "Viewer", true)
        .await
        .unwrap();
    assert!(rs::face_session(&face, &missing).await.unwrap().is_none());
    rs::set_portal_viewer(&t.pool, id, "Viewer", false)
        .await
        .unwrap();
    assert!(rs::face_session(&face, &before).await.unwrap().is_none());
    assert!(rs::face_account(&face, id).await.unwrap().is_none());
    rs::set_portal_viewer(&t.pool, id, "Viewer", true)
        .await
        .unwrap();
    assert!(rs::face_session(&face, &before).await.unwrap().is_none());
    let native = sign_viewer(&face, id).await.unwrap();
    let other = sign_viewer(&face, 1_000_009).await.unwrap();
    sqlx::query("DELETE FROM seerr_users WHERE NOT is_owner")
        .execute(&t.pool)
        .await
        .unwrap();
    let still_native = rs::face_session(&face, &native).await.unwrap().unwrap();
    assert_eq!(still_native.seerr_user_id, None);
    assert!(!still_native.is_owner);
    assert!(rs::face_session(&face, &other).await.unwrap().is_none());
    rs::set_portal_viewer(&t.pool, 1_000_009, "Other", true)
        .await
        .unwrap();
    assert!(rs::face_session(&face, &other).await.unwrap().is_none());
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_sign_in_and_a_request_wait_for_an_in_flight_revocation() {
    let Some(t) = TestDb::new("viewerrevoke").await else {
        return;
    };
    let (role, face) = face_role(&t).await;
    let id = 12345;
    rs::set_portal_viewer(&t.pool, id, "Viewer", true)
        .await
        .unwrap();
    let cookie = sign_viewer(&face, id).await.unwrap();
    let mut revoke = t.pool.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM lock_request_viewer($1)")
        .bind(id)
        .fetch_one(&mut *revoke)
        .await
        .unwrap();
    sqlx::query("UPDATE request_viewer_grants SET allowed = false, generation = generation + 1 WHERE plex_account_id = $1")
        .bind(id).execute(&mut *revoke).await.unwrap();
    let request = rs::IntentWrite {
        kind: "movie",
        tmdb_id: 42,
        seasons: &[],
        episode_number: None,
        episode_tmdb_id: None,
        episode_tvdb_id: None,
        title: None,
        year: None,
    };
    let commit = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity
                    WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))",
                )
                .bind(blocker)
                .fetch_one(&t.pool)
                .await
                .unwrap();
                if waiting >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("sign-in and intake both wait for the owner decision");
        revoke.commit().await.unwrap();
    };
    let (signin, intake, ()) = tokio::join!(
        sign_viewer(&face, id),
        rs::insert_intent(&face, &cookie, &request),
        commit
    );
    assert!(signin.is_err());
    assert!(intake.is_err());
    assert!(rs::new_intents(&t.pool, 1).await.unwrap().is_empty());
    drop_role(t, &role, face).await;
}
