use super::*;
use singularr::face::session::{new_token, token_sha256};
use singularr::requests::store as rs;

pub(super) async fn sign_viewer(face: &PgPool, id: i64) -> Result<String, sqlx::Error> {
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

pub(super) async fn ask_show(
    face: &PgPool,
    cookie: &str,
    seasons: &[i32],
    episode: Option<i32>,
) -> i64 {
    rs::insert_intent(
        face,
        cookie,
        &rs::IntentWrite {
            kind: "show",
            tmdb_id: 1402,
            seasons,
            episode_number: episode,
            episode_tmdb_id: episode.map(|n| i64::from(seasons[0] * 1000 + n)),
            episode_tvdb_id: None,
            title: Some("Example series"),
            year: None,
        },
    )
    .await
    .unwrap();
    rs::face_my_requests(face, cookie).await.unwrap()[0].id
}

#[tokio::test]
async fn connected_preview_requires_the_same_allowed_requester_at_intake() {
    let Some(t) = TestDb::new("connected_preview").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let changed = sign_viewer(&face, 1_000_007).await.unwrap();
    let removed = sign_viewer(&face, 1_000_009).await.unwrap();
    let blocked = sign_viewer(&face, 1_000_001).await.unwrap();
    rs::insert_intent(
        &face,
        &changed,
        &rs::IntentWrite {
            kind: "movie",
            tmdb_id: 603,
            seasons: &[],
            episode_number: None,
            episode_tmdb_id: None,
            episode_tvdb_id: None,
            title: Some("Example movie"),
            year: None,
        },
    )
    .await
    .unwrap();
    let show = ask_show(&face, &removed, &[2], None).await;
    let owner = ask_show(&face, &blocked, &[3], None).await;
    sqlx::raw_sql(
        "UPDATE seerr_users SET seerr_user_id=70 WHERE seerr_user_id=7;
         DELETE FROM seerr_users WHERE seerr_user_id=9;",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    rs::set_portal_viewer(&t.pool, 1_000_001, "Owner", false)
        .await
        .unwrap();
    let current = sign_viewer(&face, 1_000_007).await.unwrap();
    let good = ask_show(&face, &current, &[4], None).await;

    let journal = Journal::new();
    for expected in [4, 0] {
        assert_eq!(
            singularr::requests::intents::process_new(&t.pool, &journal, &request_rules())
                .await
                .unwrap(),
            expected
        );
    }
    let page = singularr::requests::intents::list(&t.pool, Some("shadow"), None, None)
        .await
        .unwrap();
    assert_eq!(page.total, 4);
    for receipt in page.items {
        let outcome = receipt.outcome.unwrap();
        assert_eq!(outcome["sent"], false);
        let events: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT body FROM events WHERE kind='request_intent_shadowed' AND subject_id=$1",
        )
        .bind(receipt.id.to_string())
        .fetch_all(&t.pool)
        .await
        .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["would_send"], outcome["would_send"]);
        if receipt.id == good {
            assert_eq!(outcome["would_send"]["body"]["userId"], 70);
            assert_eq!(
                outcome["would_send"]["body"]["seasons"],
                serde_json::json!([4])
            );
            continue;
        }
        let original = if receipt.id == show {
            assert_eq!(receipt.seasons, vec![2]);
            9
        } else if receipt.id == owner {
            assert_eq!(receipt.seasons, vec![3]);
            1
        } else {
            assert_eq!(receipt.tmdb_id, 603);
            7
        };
        assert_eq!(receipt.seerr_user_id, Some(original));
        assert!(
            outcome["would_send"].is_null(),
            "stale requester {original}"
        );
        assert_eq!(outcome["hold"], "requester_changed");
        assert_eq!(events[0]["hold"], outcome["hold"]);
    }
    drop_role(t, &role, face).await;
}

async fn saved_gate(pool: &PgPool, id: i64) -> serde_json::Value {
    sqlx::query_scalar("SELECT outcome -> 'gate' FROM request_intents WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn native_season_limit_survives_out_of_order_approval_retries_and_display_namesakes() {
    let Some(t) = TestDb::new("native_seasons").await else {
        return;
    };
    let (role, face) = face_role(&t).await;
    for id in [17, 19] {
        rs::set_portal_viewer(&t.pool, id, "Viewer", true)
            .await
            .unwrap();
    }
    let a = sign_viewer(&face, 17).await.unwrap();
    let b = sign_viewer(&face, 19).await.unwrap();
    let namesake = ask_show(&face, &b, &[6], Some(1)).await;
    let failed = ask_show(&face, &a, &[7], Some(1)).await;
    sqlx::query("UPDATE request_intents SET state = 'failed' WHERE id = $1")
        .bind(failed)
        .execute(&t.pool)
        .await
        .unwrap();
    let first = ask_show(&face, &a, &[3, 2, 1], None).await;
    let following_episode = ask_show(&face, &a, &[2], Some(1)).await;
    let above_limit = ask_show(&face, &a, &[3], Some(1)).await;
    let later = ask_show(&face, &a, &[4], Some(1)).await;
    // Older installations can have equal timestamps. The stable ID breaks the tie.
    sqlx::query("UPDATE request_intents SET created_at = now() WHERE id = ANY($1)")
        .bind(vec![first, following_episode, above_limit, later])
        .execute(&t.pool)
        .await
        .unwrap();
    let journal = Journal::new();
    let app = routes::router(state_with(
        &t.pool,
        journal.clone(),
        &[("SINGULARR_REQUEST_MAX_SEASONS", "2")],
    ));
    let headers = [("x-auth-request-email", "owner@example.com")];
    let over = format!("/api/v1/requests/intents/{above_limit}/episode/approve");
    // The owner selects a later episode before the scheduled worker touches anything.
    for _ in 0..2 {
        let (status, _, _) = call(&app, "POST", &over, &headers, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    let first_gate = saved_gate(&t.pool, first).await;
    assert_eq!(first_gate["result"], "trim");
    assert_eq!(first_gate["approved"], serde_json::json!([1, 2]));
    let follow_gate = saved_gate(&t.pool, following_episode).await;
    assert_eq!(follow_gate["result"], "approve");
    assert_eq!(follow_gate["held"], serde_json::json!([1, 2]));
    assert_eq!(saved_gate(&t.pool, above_limit).await["result"], "decline");
    let remaining = rs::new_intents(&t.pool, 20).await.unwrap();
    assert_eq!(
        remaining.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![namesake, later]
    );
    let approved = format!("/api/v1/requests/intents/{following_episode}/episode/approve");
    assert_eq!(
        call(&app, "POST", &approved, &headers, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        singularr::requests::intents::process_new(&t.pool, &journal, &request_rules())
            .await
            .unwrap(),
        2
    );
    let last = saved_gate(&t.pool, later).await;
    assert_eq!(last["result"], "decline");
    assert_eq!(last["held"], serde_json::json!([1, 2]));
    assert_eq!(
        saved_gate(&t.pool, namesake).await["held"],
        serde_json::json!([])
    );
    assert_eq!(
        singularr::requests::intents::process_new(&t.pool, &journal, &request_rules())
            .await
            .unwrap(),
        0
    );
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn native_season_slots_follow_the_plex_identity_across_a_connector_change() {
    let Some(t) = TestDb::new("native_slots").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let id = 1_000_007;
    rs::set_portal_viewer(&t.pool, id, "Viewer", true)
        .await
        .unwrap();
    let cookie = sign_viewer(&face, id).await.unwrap();
    let earlier = ask_show(&face, &cookie, &[1], None).await;
    sqlx::query("DELETE FROM seerr_users WHERE plex_id = $1")
        .bind(id)
        .execute(&t.pool)
        .await
        .unwrap();
    let episode = ask_show(&face, &cookie, &[1], Some(2)).await;
    let seasons = ask_show(&face, &cookie, &[2, 3], None).await;
    singularr::requests::intents::process_new(&t.pool, &Journal::new(), &request_rules())
        .await
        .unwrap();
    assert_eq!(
        saved_gate(&t.pool, earlier).await["approved"],
        serde_json::json!([1])
    );
    assert_eq!(
        saved_gate(&t.pool, episode).await["approved"],
        serde_json::json!([1])
    );
    let gate = saved_gate(&t.pool, seasons).await;
    assert_eq!(gate["held"], serde_json::json!([1]));
    assert_eq!(gate["approved"], serde_json::json!([2]));
    assert_eq!(gate["declined"], serde_json::json!([3]));
    drop_role(t, &role, face).await;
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
    // The role as an installation of the previous release has it.
    let (role, face) = previous_face_role(&t).await;
    let id = 1_000_007;
    let before = sign_viewer(&face, id).await.unwrap();
    let missing = sign_viewer(&face, 1_000_001).await.unwrap();
    sqlx::query("DELETE FROM seerr_users WHERE is_owner")
        .execute(&t.pool)
        .await
        .unwrap();
    db::migrate(&t.pool).await.unwrap();
    // Its grants are behind the schema until the next start keeps the role. The sessions of
    // the earlier version stay through both.
    assert!(matches!(
        rs::face_ready(&face).await,
        Err(rs::FaceNotReady::Role(_))
    ));
    assert_eq!(
        portal_role::keep(&t.pool, &portal_config(&role)).await,
        Kept::Granted {
            role: role.clone(),
            password_set: false
        }
    );
    rs::face_ready(&face)
        .await
        .expect("ready once the role is kept");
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
async fn only_the_owner_can_keep_an_inherited_viewer_without_seerr() {
    let Some(t) = TestDb::new("retain_viewer").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let id = 1_000_007;
    let before = sign_viewer(&face, id).await.unwrap();
    let st = state_with(&t.pool, Journal::new(), &[]);
    let (token, _) = granted(&st, "All permissions", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(st);
    let path = "/api/v1/requests/viewers/1000007";
    let keep = Some(r#"{"allowed":true,"onlyIfSynced":true}"#);
    let key = [("authorization", token.as_str())];
    let owner = [("x-auth-request-email", "owner@example.com")];
    assert_eq!(
        call(&app, "PUT", path, &key, keep).await.0,
        StatusCode::FORBIDDEN
    );
    let invalid = Some(r#"{"allowed":true,"onlyIfSynced":true,"autoApprove":true}"#);
    assert_eq!(
        call(&app, "PUT", path, &owner, invalid).await.0,
        StatusCode::BAD_REQUEST
    );
    let (status, _, body) = call(&app, "PUT", path, &owner, keep).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["source"], "native");
    assert_eq!(body["allowed"], true);
    assert_eq!(body["autoApprove"], false);
    assert_eq!(body["seerrLinked"], true);
    let toggle = Some(r#"{"allowed":true,"onlyApproval":true,"autoApprove":true}"#);
    assert_eq!(
        call(&app, "PUT", path, &owner, toggle).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&app, "PUT", path, &owner, keep).await.0,
        StatusCode::CONFLICT
    );
    // An explicit block or the loss of a synced account wins over a stale confirmation.
    rs::set_portal_viewer(&t.pool, 1_000_009, "Blocked", false)
        .await
        .unwrap();
    for stale in [1_000_009, 1_000_088] {
        let route = format!("/api/v1/requests/viewers/{stale}");
        assert_eq!(
            call(&app, "PUT", &route, &owner, keep).await.0,
            StatusCode::CONFLICT
        );
        assert!(rs::face_account(&face, stale).await.unwrap().is_none());
    }
    sqlx::query("DELETE FROM seerr_users WHERE plex_id = $1")
        .bind(id)
        .execute(&t.pool)
        .await
        .unwrap();
    let (ok, _, response) = call(&app, "PUT", path, &owner, toggle).await;
    assert_eq!(ok, StatusCode::OK);
    assert_eq!(response["autoApprove"], true);
    assert_eq!(response["seerrLinked"], false);
    rs::set_portal_viewer(&t.pool, 123456, "Fixture", true)
        .await
        .unwrap();
    rs::set_portal_viewer(&t.pool, 123456, "Fixture", false)
        .await
        .unwrap();
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/v1/requests/viewers/123456",
            &owner,
            toggle
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert!(rs::face_account(&face, 123456).await.unwrap().is_none());
    for session in [before, sign_viewer(&face, id).await.unwrap()] {
        let who = rs::face_session(&face, &session).await.unwrap().unwrap();
        assert_eq!(who.seerr_user_id, None);
        assert!(!who.is_owner);
    }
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

/// Independent tabs, then a fresh session, sharing only a Plex subject. The
/// role receives no lock privilege and sees no other viewer's history.
#[tokio::test]
async fn household_limit_and_history_survive_parallel_tabs_and_a_new_session() {
    use rs::Submitted::{HourlyLimit, Recorded};
    let Some(t) = TestDb::new("request_limit").await else {
        return;
    };
    let (role, face) = face_role(&t).await;
    for id in [9091, 9092] {
        rs::set_portal_viewer(&t.pool, id, "Same name", true)
            .await
            .unwrap();
    }
    let first = sign_viewer(&face, 9091).await.unwrap();
    let other = sign_viewer(&face, 9092).await.unwrap();
    let limit = singularr::face::routes::REQUESTS_PER_HOUR as i64;
    let movie = |id| rs::IntentWrite {
        kind: "movie",
        tmdb_id: id,
        seasons: &[],
        episode_number: None,
        episode_tmdb_id: None,
        episode_tvdb_id: None,
        title: Some("Film"),
        year: Some(2000),
    };
    for n in 1..limit {
        assert_eq!(
            rs::submit_intent(&face, &first, &movie(n), limit)
                .await
                .unwrap(),
            Recorded
        );
    }
    let a = movie(100);
    let b = movie(101);
    let (left, right) = tokio::join!(
        rs::submit_intent(&face, &first, &a, limit),
        rs::submit_intent(&face, &first, &b, limit)
    );
    assert!(matches!(
        (left.unwrap(), right.unwrap()),
        (Recorded, HourlyLimit) | (HourlyLimit, Recorded)
    ));
    let again = sign_viewer(&face, 9091).await.unwrap();
    assert_eq!(
        rs::submit_intent(&face, &again, &movie(102), limit)
            .await
            .unwrap(),
        HourlyLimit
    );
    assert_eq!(
        rs::submit_intent(&face, &other, &movie(102), limit)
            .await
            .unwrap(),
        Recorded
    );
    assert_eq!(
        rs::face_history(&face, &again, 1).await.unwrap().0.len(),
        limit as usize
    );
    for n in 200..235 {
        sqlx::query("UPDATE request_intents SET created_at=now()-interval '2 hours' WHERE plex_account_id=9091").execute(&t.pool).await.unwrap();
        assert_eq!(
            rs::submit_intent(&face, &again, &movie(n), limit)
                .await
                .unwrap(),
            Recorded
        );
    }
    let (mut newest, more) = rs::face_history(&face, &again, 1).await.unwrap();
    assert!(more);
    let (older, end) = rs::face_history(&face, &again, 2).await.unwrap();
    assert!(!end);
    newest.extend(older);
    let ids: std::collections::BTreeSet<_> = newest.iter().map(|r| r.tmdb_id.unwrap()).collect();
    assert_eq!(ids.len(), limit as usize + 35);
    assert!(!ids.contains(&102));
    let mine = rs::face_history(&face, &other, 1).await.unwrap().0;
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].tmdb_id, Some(102));
    rs::set_portal_viewer(&t.pool, 9091, "Same name", false)
        .await
        .unwrap();
    assert!(
        rs::face_history(&face, &again, 1)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn cutover_is_a_private_read_only_rehearsal_and_recovery_invalidates_old_sessions() {
    let Some(t) = TestDb::new("request_cutover").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let id = 1_000_007;
    let before = sign_viewer(&face, id).await.unwrap();
    rs::set_portal_viewer(&t.pool, 123456, "Fixture blocked", false)
        .await
        .unwrap();
    rs::set_portal_viewer(&t.pool, 123457, "Fixture permitted", true)
        .await
        .unwrap();
    let st = state_with(&t.pool, Journal::new(), &[]);
    let (token, _) = granted(&st, "All permissions", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(st);
    let preview = "/api/v1/requests/cutover";
    let path = "/api/v1/requests/viewers/policy";
    let key = [("authorization", token.as_str())];
    let owner = [("x-auth-request-email", "owner@example.com")];
    assert_eq!(
        call(&app, "GET", preview, &key, None).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, _, first) = call(&app, "GET", preview, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["portal"]["singularrOnly"], false);
    assert!(first["portal"]["inherited"].as_i64().unwrap() > 0);
    assert_eq!(first["forwardingPermitted"], false);
    assert_eq!(first["impact"]["linked"], first["portal"]["inherited"]);
    assert_eq!(first["impact"]["individual"], 1);
    assert_eq!(first["impact"]["blocked"], 1);
    assert_eq!(first["impact"]["sessions"], 1);
    assert!(!first.to_string().contains("Fixture"));
    let routes = first["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 4);
    for r in routes {
        assert_eq!(r["ready"], false);
        assert_eq!(r["offered"], r["quality"] == "hd");
    }
    assert_eq!(first, call(&app, "GET", preview, &owner, None).await.2);
    assert!(rs::face_session(&face, &before).await.unwrap().is_some());
    let change = |p: &serde_json::Value, local: bool| {
        serde_json::json!({
            "revision":p["revision"],"connectionRevision":p["connectionRevision"],
            "singularrOnly":local,"autoEnroll":false,"machine":null
        })
        .to_string()
    };
    let forward = change(&first["portal"], true);
    assert_eq!(
        call(&app, "PUT", path, &owner, Some(&forward)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "PUT", path, &owner, Some(&forward)).await.0,
        StatusCode::CONFLICT
    );
    assert!(rs::face_session(&face, &before).await.unwrap().is_none());
    assert!(rs::face_account(&face, id).await.unwrap().is_none());
    let new_session = sign_viewer(&face, 123457).await.unwrap();
    let second = call(&app, "GET", preview, &owner, None).await.2;
    assert_eq!(second["portal"]["singularrOnly"], true);
    assert_eq!(second["impact"]["blocked"], 1);
    let reverse = change(&second["portal"], false);
    assert_eq!(
        call(&app, "PUT", path, &owner, Some(&reverse)).await.0,
        StatusCode::OK
    );
    assert!(
        rs::face_session(&face, &new_session)
            .await
            .unwrap()
            .is_none()
    );
    assert!(rs::face_session(&face, &before).await.unwrap().is_none());
    assert!(rs::face_account(&face, id).await.unwrap().is_some());
    assert!(rs::face_account(&face, 123456).await.unwrap().is_none());
    let third = call(&app, "GET", preview, &owner, None).await.2;
    assert_eq!(third["portal"]["singularrOnly"], false);
    assert_eq!(third["policyRevision"], first["policyRevision"]);
    assert_eq!(third["impact"]["sessions"], 0);
    drop_role(t, &role, face).await;
}
