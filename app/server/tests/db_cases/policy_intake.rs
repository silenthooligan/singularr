//! Approval settings through the real owner and viewer boundaries, with recorded engines.
use super::*;

// Build the evidence the actual owner and worker require. Keep the fixture roots
// alive until the approval and its concurrent permission checks have finished.
async fn ready(name: &str) -> Option<(monitoring::Fx, super::super::Folder)> {
    let dir = super::super::Folder::new(name);
    let movies = dir.0.join("movies");
    let shows = dir.0.join("shows");
    let done = dir.0.join("done");
    for path in [&movies, &shows, &done] {
        std::fs::create_dir_all(path).unwrap();
    }
    let key = "42".repeat(32);
    let fx = monitoring::setup_with(
        name,
        &[
            ("QBIT_URL", super::super::QBIT),
            ("QBIT_PASS", "fixture"),
            ("SINGULARR_CONNECTION_KEY", &key),
            ("SINGULARR_NATIVE_MOVIE_ROOT", movies.to_str().unwrap()),
            ("SINGULARR_NATIVE_SHOW_ROOT", shows.to_str().unwrap()),
            ("SINGULARR_NATIVE_DOWNLOAD_ROOT", done.to_str().unwrap()),
            ("SINGULARR_PLACEMENT_SOCKET", "/run/fixture/worker.sock"),
            ("SINGULARR_SYNC_ENABLED", "true"),
        ],
    )
    .await?;
    fx.recorded.answer_with(
        Method::Post,
        "/api/v2/auth/login",
        200,
        "Ok.",
        &[("set-cookie", "SID=fixture; path=/")],
    );
    fx.recorded.answer(
        Method::Get,
        "/api/v2/app/defaultSavePath",
        200,
        done.to_str().unwrap(),
    );
    fx.recorded.answer(
        Method::Get,
        "/api/v2/sync/maindata",
        200,
        r#"{"server_state":{"free_space_on_disk":40000000000}}"#,
    );
    let pool = &fx.t.pool;
    fx.st
        .engines
        .access
        .set(
            pool,
            &fx.st.journal,
            "user:owner@example.com",
            "qbittorrent",
            singularr::core::outbound::Access::Act,
        )
        .await
        .unwrap();
    let (status, _, body) = call(
        &fx.app,
        "PATCH",
        "/api/v1/integrations/placement",
        &OWNER,
        Some(r#"{"actions":{"place":"act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::raw_sql("INSERT INTO engine_state(engine,kind,last_sync_at,last_ok_at,ok)
        VALUES ('qbittorrent','qbittorrent',now(),now(),true) ON CONFLICT(engine) DO UPDATE SET ok=true,last_sync_at=now(),last_ok_at=now();
        INSERT INTO native_indexers(name,protocol,endpoint) VALUES ('Fixture','torznab','https://fictional.example/api');")
        .execute(pool).await.unwrap();
    for (library, root) in [("films", movies), ("series", shows)] {
        sqlx::query(
            "UPDATE defined_libraries SET revision=2, definition=definition || $2 WHERE id=$1",
        )
        .bind(library)
        .bind(
            json!({"destinations":[{"root":root,"relative":"Library"}],"downloadCategory":library}),
        )
        .execute(pool)
        .await
        .unwrap();
    }
    // The list measures the folders and the download client itself. Nobody opened the storage check.
    let list = get_ok(&fx.app, "/api/v1/requests/targets").await;
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .all(|t| t["ready"] == true && t["automatic"] == (t["quality"] == "hd")),
        "{list}"
    );
    Some((fx, dir))
}

const POLICIES: &str = "/api/v1/requests/policies";
const DOWN: &str = include_str!("../../rollback/0120_request_approvals.sql");

fn change(revision: i64) -> Value {
    json!({"revision":revision,"enabled":true,"confirm":true,
        "policy":{"defaults":{"movies":"automatic","seasons":"review","episodes":"review",
            "seasonsPerShow":2,"movieQuota":{"limit":1,"days":7},"seasonQuota":{"limit":3,"days":7}},
            "groups":[{"id":"trusted","name":"Friends","rules":{"seasons":"automatic"}}],
            "viewers":[{"plexAccountId":"5001","groupId":"trusted","rules":{"episodes":"automatic"}},
                       {"plexAccountId":"5002","rules":{"movies":"deny","seasonsPerShow":0}}]}})
}

async fn save(app: &axum::Router, body: &Value, expected: StatusCode) -> Value {
    let (status, _, row) = call(app, "PUT", POLICIES, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, expected, "{row}");
    row
}
async fn decision(app: &axum::Router, id: i64) -> Value {
    get_ok(app, &format!("{POLICIES}/decisions/{id}")).await
}

#[tokio::test]
async fn policies_are_owner_only_versioned_and_independent_of_admission() {
    let Some(fx) = monitoring::setup("request_policies_owner").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let app = &fx.app;
    let initial = get_ok(app, POLICIES).await;
    assert_eq!(initial["revision"], 1);
    assert_eq!(initial["enabled"], false);
    let (key, _) = super::super::granted(
        &fx.st,
        "Key",
        vec![
            super::super::Grant::whole(super::super::Area::Acquire),
            super::super::Grant::whole(super::super::Area::Library),
        ],
    )
    .await;
    let key = [("authorization", key.as_str())];
    let body = change(1);
    for (verb, path) in [
        ("GET", POLICIES),
        ("PUT", POLICIES),
        ("GET", "/api/v1/requests/policies/decisions/9"),
    ] {
        let payload = body.to_string();
        let (status, _, problem) = call(
            app,
            verb,
            path,
            &key,
            (verb == "PUT").then_some(payload.as_str()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    }
    for table in [
        "request_approval_versions",
        "request_approval_current",
        "request_automatic_intents",
    ] {
        let read = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT * FROM {table}")))
            .fetch_all(&portal.face)
            .await;
        assert!(read.is_err());
    }
    let mut invalid = body.clone();
    invalid["policy"]["viewers"][0]["groupId"] = json!("missing");
    save(app, &invalid, StatusCode::BAD_REQUEST).await;
    invalid = body.clone();
    invalid["confirm"] = json!(false);
    save(app, &invalid, StatusCode::CONFLICT).await;
    let encoded = body.to_string();
    let (left, right) = tokio::join!(
        call(app, "PUT", POLICIES, &OWNER, Some(&encoded)),
        call(app, "PUT", POLICIES, &OWNER, Some(&encoded))
    );
    assert!(
        matches!(
            (left.0, right.0),
            (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
        ),
        "{left:?} {right:?}"
    );
    assert_eq!(get_ok(app, POLICIES).await["revision"], 2);
    assert!(rs::portal_viewers(pool).await.unwrap().is_empty());
    let events = bodies(pool, "request_policy_saved").await;
    assert_eq!(
        events.as_slice(),
        [json!({"revision":2,"enabled":true,"groups":1,"assignments":2})]
    );
    let token = portal.viewer(pool, 5001, "One", false).await;
    let trimmed = portal
        .ask(&fx.st, &token, "show", 1396, &[1, 2, 3], None)
        .await;
    let rolling = portal
        .ask(&fx.st, &token, "show", 2000, &[1, 2], None)
        .await;
    let (status, _, page) = call(app, "GET", "/api/v1/requests/intents", &key, None).await;
    assert_eq!(status, StatusCode::OK);
    for id in [trimmed, rolling] {
        let item = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap();
        assert!(
            item["outcome"].is_null() && item["nativeReason"].is_null(),
            "{item}"
        );
    }
    // Downgrading with active policy cannot silently turn legacy automatic approvals back on.
    sqlx::raw_sql(crate::rollbacks::back_to(120))
        .execute(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let error = sqlx::raw_sql(DOWN).execute(&mut *conn).await.unwrap_err();
    assert!(
        error.to_string().contains("Disable approval rules"),
        "{error}"
    );
    sqlx::query("ROLLBACK").execute(&mut *conn).await.unwrap();
    let mut off = change(2);
    off["enabled"] = json!(false);
    save(app, &off, StatusCode::OK).await;
    sqlx::raw_sql(DOWN).execute(&mut *conn).await.unwrap();
    let old: Value = sqlx::query_scalar("SELECT outcome FROM request_intents WHERE id=$1")
        .bind(trimmed)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(old["gate"]["approved"], json!([1, 2]));
    assert_eq!(old["gate"]["declined"], json!([3]));
    for private in ["policy", "policy_revision", "auto_approve"] {
        assert!(old.get(private).is_none(), "{old}");
    }
    for private in ["held", "limit", "reason"] {
        assert!(old["gate"].get(private).is_none(), "{old}");
    }
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('request_approval_versions') IS NOT NULL"
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap()
    );
    drop(conn);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_updates_explain_the_actual_decision_after_a_trim_or_policy_change() {
    let Some((fx, _dir)) = ready("request_decision_mail").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(&fx.t.pool, 5001, "Viewer", false).await;
    save(&fx.app, &change(1), StatusCode::OK).await;
    let id = portal
        .ask(&fx.st, &token, "show", 1396, &[1, 2, 3], None)
        .await;
    let (status, body) = act(
        &fx.app,
        id,
        "decline",
        Some(json!({"reason":"Check with the owner."})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let timeline = rs::updates::inbox(&portal.face, &token, None)
        .await
        .unwrap()
        .0;
    assert_eq!(timeline[1].stage, "scopeChanged");
    assert!(
        timeline[1].summary().contains("limit"),
        "{}",
        timeline[1].summary()
    );
    assert_eq!(timeline[0].stage, "declined");
    assert!(!timeline[0].summary().contains("limit"));
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let mut revised = change(2);
    revised["policy"]["defaults"]["movies"] = json!("review");
    save(&fx.app, &revised, StatusCode::OK).await;
    approve(&fx.app, id).await;
    let timeline = rs::updates::inbox(&portal.face, &token, None)
        .await
        .unwrap()
        .0;
    assert_eq!(timeline[0].stage, "approved");
    assert!(!timeline[0].summary().contains("automatically"));
    portal.close(fx.t).await;
}

#[tokio::test]
async fn rules_cover_automatic_approval_scope_quota_and_privacy() {
    let Some((fx, _dir)) = ready("request_policies_approval").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let app = &fx.app;
    let a = portal.viewer(pool, 5001, "One", false).await;
    let b = portal.viewer(pool, 5002, "Two", true).await;
    let saved = save(app, &change(1), StatusCode::OK).await;
    assert_eq!(saved["revision"], 2);
    let id = portal.ask(&fx.st, &a, "show", 1396, &[1, 2, 3], None).await;
    let receipt = decision(app, id).await;
    assert_eq!(receipt["revision"], 2);
    assert_eq!(receipt["automaticPending"], true, "{receipt}");
    let d = &receipt["decision"];
    assert_eq!(d["keptSeasons"], json!([1, 2]));
    assert_eq!(d["declinedSeasons"], json!([3]));
    assert_eq!(d["actionSource"], "group");
    assert_eq!(d["remainingAfter"], 1);
    let viewer = portal.mine(&a, id).await;
    let reason = viewer.gate_reason.unwrap();
    assert!(
        reason.contains("Kept S01, S02.") && !reason.contains("trusted"),
        "{reason}"
    );
    let asked_at = native::intent(pool, id).await.unwrap().unwrap().asked_at;
    let simulation = json!({"policy":saved["policy"],"scenario":{"media":"seasons","quality":"hd","admission":"individual","plexAccountId":"5001","seasons":[1,2,3],"at":asked_at}});
    let (status, _, preview) = call(
        app,
        "POST",
        &format!("{POLICIES}/simulate"),
        &OWNER,
        Some(&simulation.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview, *d);
    assert!(
        native::intent(pool, id)
            .await
            .unwrap()
            .unwrap()
            .outcome
            .unwrap()
            .get("policy")
            .is_none()
    );
    assert!(
        rs::face_my_requests(&portal.face, &b)
            .await
            .unwrap()
            .is_empty()
    );
    let (first, second) = tokio::join!(
        native_requests::approve_automatic(&fx.st),
        native_requests::approve_automatic(&fx.st)
    );
    assert_eq!(first.unwrap() + second.unwrap(), 1);
    assert_eq!(portal.both(app, &a, id).await, "approved");
    assert_eq!(decision(app, id).await["automaticPending"], false);
    assert_eq!(
        monitoring::rows(pool, 1396).await,
        vec![(Some(1), None, true), (Some(2), None, true)]
    );
    let episode = portal.ask(&fx.st, &a, "show", 1396, &[2], Some(1)).await;
    let d = decision(app, episode).await;
    assert_eq!(d["decision"]["charge"], 0, "{d}");
    assert_eq!(d["decision"]["actionSource"], "viewer");
    let blocked = portal.ask(&fx.st, &a, "show", 1396, &[4], None).await;
    assert_eq!(portal.both(app, &a, blocked).await, "declined");
    let other = portal.ask(&fx.st, &a, "show", 2000, &[1, 2], None).await;
    let other = decision(app, other).await;
    assert_eq!(other["decision"]["keptSeasons"], json!([1]));
    assert_eq!(other["decision"]["reasons"][0], "rollingLimit");
    let exception = portal.ask(&fx.st, &b, "show", 1396, &[1, 2, 3], None).await;
    let other = decision(app, exception).await;
    assert_eq!(other["decision"]["verdict"], "review");
    assert_eq!(other["decision"]["keptSeasons"], json!([1, 2, 3]));
    let denied = portal.ask(&fx.st, &b, "movie", 603, &[], None).await;
    assert_eq!(portal.both(app, &b, denied).await, "declined");
    assert!(!native::auto_due(pool, 20).await.unwrap().contains(&denied));
    portal.close(fx.t).await;
}

#[tokio::test]
async fn competing_movies_take_one_slot_and_stale_approvals_do_not_commit() {
    let Some(fx) = monitoring::setup("request_policies_races").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let app = &fx.app;
    let token = portal.viewer(pool, 5001, "One", false).await;
    save(app, &change(1), StatusCode::OK).await;
    let a = asked("movie", 603, &[], None);
    let b = asked("movie", 604, &[], None);
    let (one, two) = tokio::join!(
        rs::insert_intent(&portal.face, &token, &a),
        rs::insert_intent(&portal.face, &token, &b)
    );
    one.unwrap();
    two.unwrap();
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM request_intents ORDER BY created_at,id")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(ids.len(), 2);
    let earlier = native::intent(pool, ids[0]).await.unwrap().unwrap();
    let later = native::intent(pool, ids[1]).await.unwrap().unwrap();
    let rules = request_rules();
    let second_worker = super::super::Journal::new();
    let (late, early) = tokio::join!(
        intents::process_one(pool, &fx.st.journal, &rules, &later),
        intents::process_one(pool, &second_worker, &rules, &earlier)
    );
    assert_eq!(late.unwrap() + early.unwrap(), 2);
    assert_eq!(native::auto_due(pool, 10).await.unwrap(), vec![earlier.id]);
    let d = decision(app, later.id).await;
    assert_eq!(d["decision"]["reasons"], json!(["rollingLimit"]));
    assert_eq!(d["decision"]["remainingBefore"], 0);
    // A revision committed during the metadata read must stop even a worker already holding the ID.
    let mut edit = change(2);
    edit["policy"]["defaults"]["movies"] = json!("review");
    save(app, &edit, StatusCode::OK).await;
    let record = native::Record {
        title: "Fixture".into(),
        ..Default::default()
    };
    let mut tx = fx.st.journal.begin(pool).await.unwrap();
    assert!(matches!(
        native::approve_in(&mut tx, earlier.id, native::AUTO, &record)
            .await
            .unwrap(),
        native::Decision::Refused(native::Refusal::NotChecked)
    ));
    tx.commit().await.unwrap();
    assert_eq!(portal.both(app, &token, earlier.id).await, "requested");
    assert!(native::auto_due(pool, 10).await.unwrap().is_empty());
    assert_eq!(
        act(
            app,
            earlier.id,
            "decline",
            Some(json!({"reason":"Choose another movie."}))
        )
        .await
        .0,
        StatusCode::OK
    );
    save(app, &change(3), StatusCode::OK).await;
    let next = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    assert_eq!(native::auto_due(pool, 10).await.unwrap(), vec![next]);
    rs::set_portal_viewer(pool, 5001, "One", false)
        .await
        .unwrap();
    rs::set_portal_viewer(pool, 5001, "One", true)
        .await
        .unwrap();
    assert!(native::auto_due(pool, 10).await.unwrap().is_empty());
    let mut tx = fx.st.journal.begin(pool).await.unwrap();
    assert!(matches!(
        native::approve_in(&mut tx, next, native::AUTO, &record)
            .await
            .unwrap(),
        native::Decision::Refused(native::Refusal::NotChecked)
    ));
    tx.commit().await.unwrap();
    assert_eq!(owner_reads(app, next).await.0.as_deref(), Some("requested"));
    portal.close(fx.t).await;
}

#[tokio::test]
async fn disabling_rules_does_not_reorder_or_promote_earlier_requests() {
    let Some(fx) = monitoring::setup("request_policies_mixed").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "One", true).await;
    rs::insert_intent(&portal.face, &token, &asked("movie", 603, &[], None))
        .await
        .unwrap();
    let mut rules = change(1);
    rules["policy"]["defaults"]["seasonQuota"]["limit"] = json!(1);
    save(&fx.app, &rules, StatusCode::OK).await;
    for title in [2000, 1396] {
        rs::insert_intent(&portal.face, &token, &asked("show", title, &[1], None))
            .await
            .unwrap();
    }
    let mut off = change(2);
    off["enabled"] = json!(false);
    save(&fx.app, &off, StatusCode::OK).await;
    rs::insert_intent(&portal.face, &token, &asked("show", 1396, &[2], None))
        .await
        .unwrap();
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM request_intents ORDER BY created_at,id")
        .fetch_all(pool)
        .await
        .unwrap();
    let last = native::intent(pool, ids[3]).await.unwrap().unwrap();
    assert_eq!(
        intents::process_one(pool, &fx.st.journal, &request_rules(), &last)
            .await
            .unwrap(),
        3
    );
    assert_eq!(decision(&fx.app, ids[1]).await["decision"]["charge"], 1);
    assert_eq!(
        decision(&fx.app, ids[2]).await["decision"]["verdict"],
        "decline"
    );
    sqlx::raw_sql(crate::rollbacks::back_to(120))
        .execute(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let error = sqlx::raw_sql(DOWN).execute(&mut *conn).await.unwrap_err();
    assert!(
        error.to_string().contains("Disable approval rules"),
        "{error}"
    );
    sqlx::query("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    super::super::db::MIGRATOR.run(pool).await.unwrap();
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    assert_eq!(native::auto_due(pool, 10).await.unwrap(), vec![ids[3]]);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn retryable_failure_keeps_the_same_reservation_until_work_is_retired() {
    let Some((fx, _dir)) = ready("request_policies_retry").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "One", false).await;
    let mut rules = change(1);
    rules["policy"]["defaults"]["seasonsPerShow"] = json!(1);
    rules["policy"]["defaults"]["seasonQuota"]["limit"] = json!(1);
    save(&fx.app, &rules, StatusCode::OK).await;
    let a = portal.ask(&fx.st, &token, "show", 1396, &[1], None).await;
    approve(&fx.app, a).await;
    sqlx::query(
        "UPDATE native_requests SET state='failed',search_asked_at=NULL WHERE intent_id=$1",
    )
    .bind(a)
    .execute(pool)
    .await
    .unwrap();
    let b = portal.ask(&fx.st, &token, "show", 1396, &[2], None).await;
    let d = decision(&fx.app, b).await;
    assert_eq!(
        d["decision"]["reasons"],
        json!(["seasonLimit", "rollingLimit"])
    );
    assert_eq!(act(&fx.app, a, "search", None).await.0, StatusCode::OK);
    assert_eq!(portal.both(&fx.app, &token, a).await, "approved");
    assert_eq!(portal.both(&fx.app, &token, b).await, "declined");
    portal.close(fx.t).await;
}

#[tokio::test]
async fn shared_session_expiring_while_inventory_is_locked_rolls_back_the_approval() {
    let Some((fx, _dir)) = ready("request_policies_expiry").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let policy = rs::portal_policy(pool, Some("plex-a")).await.unwrap();
    assert!(
        rs::change_portal_policy(
            pool,
            Some("plex-a"),
            &rs::PolicyChange {
                revision: policy.revision,
                singularr_only: true,
                auto_enroll: true,
                machine: Some("m1".into()),
                connection_revision: policy.connection_revision
            }
        )
        .await
        .unwrap()
    );
    let token = new_token();
    rs::start_shared_session(
        &portal.face,
        &token_sha256(&token),
        5003,
        Utc::now() + chrono::Duration::minutes(10),
        &token_sha256(&new_token()),
        &rs::VerifiedShares {
            revision: policy.revision + 1,
            name: Some("Shared".into()),
            servers: vec!["m1".into()],
        },
    )
    .await
    .unwrap();
    save(&fx.app, &change(1), StatusCode::OK).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    assert_eq!(native::auto_due(pool, 10).await.unwrap(), vec![id]);
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('singularr.catalog.inventory', 0))")
        .execute(&mut *lock)
        .await
        .unwrap();
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *lock)
        .await
        .unwrap();
    let (approved, ()) = tokio::join!(native_requests::approve_automatic(&fx.st), async {
        wait_for_retry(pool, blocker).await;
        sqlx::query(
            "UPDATE request_sessions SET expires_at=clock_timestamp() WHERE plex_account_id=5003",
        )
        .execute(pool)
        .await
        .unwrap();
        lock.commit().await.unwrap();
    });
    assert_eq!(approved.unwrap(), 0);
    assert!(
        native::row(&mut pool.acquire().await.unwrap(), id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(bodies(pool, "monitoring_changed").await.is_empty());
    assert!(native::auto_due(pool, 10).await.unwrap().is_empty());
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_targets_separate_quality_permissions_receipts_and_delivery() {
    let Some(fx) = monitoring::setup("request_target_quality").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let other = portal.viewer(pool, 5002, "Second", false).await;
    let mut config = change(1);
    config["policy"]["defaults"]["movieQuota"]["limit"] = json!(0);
    config["policy"]["groups"][0]["rules"]["movies4k"] = json!("automatic");
    config["policy"]["viewers"][0]["rules"]["episodes4k"] = json!("review");
    save(&fx.app, &config, StatusCode::OK).await;
    let movie = asked("movie", 603, &[], None);
    assert!(
        rs::submit_for_quality(&portal.face, &token, &movie, 30, Some(1))
            .await
            .is_err()
    );
    // Deliberately simulate a formerly ready library whose policy has since changed.
    sqlx::query("UPDATE request_targets SET library_id=CASE WHEN kind='movie' THEN 'films' ELSE 'series' END,
        library_revision=1,revision=2,profile_hash='previous' WHERE is_4k").execute(pool).await.unwrap();
    for table in ["request_targets", "request_plex_parts"] {
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(format!("SELECT * FROM {table}")))
                .fetch_all(&portal.face)
                .await
                .is_err()
        );
    }
    let details = rs::targets::viewer(&portal.face, &token, "movie", 603, true)
        .await
        .unwrap();
    assert_eq!(details.options.four_k, Some(2));
    assert!(details.options.whole);
    let denied = rs::targets::viewer(&portal.face, &other, "movie", 603, true)
        .await
        .unwrap();
    assert_eq!(denied.options.four_k, None);
    assert!(
        rs::submit_for_quality(&portal.face, &other, &movie, 30, Some(2))
            .await
            .is_err()
    );
    assert!(
        rs::submit_for_quality(&portal.face, &token, &movie, 30, Some(1))
            .await
            .is_err()
    );
    assert_eq!(
        rs::submit_for_quality(&portal.face, &token, &movie, 30, Some(2))
            .await
            .unwrap(),
        rs::Submitted::Recorded
    );
    assert_eq!(
        rs::submit_for_quality(&portal.face, &token, &movie, 30, Some(2))
            .await
            .unwrap(),
        rs::Submitted::Unchanged
    );
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let receipt = rs::face_my_requests(&portal.face, &token)
        .await
        .unwrap()
        .remove(0);
    assert!(receipt.is_4k);
    assert_eq!(
        decision(&fx.app, receipt.id).await["decision"]["verdict"],
        "automatic"
    );
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 0);
    assert_eq!(
        act(&fx.app, receipt.id, "approve", None).await.0,
        StatusCode::CONFLICT
    );
    assert!(monitoring::rows(pool, 603).await.is_empty());
    let hd = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    assert!(!portal.mine(&token, hd).await.is_4k);
    assert_eq!(portal.both(&fx.app, &token, receipt.id).await, "requested");
    let show = rs::targets::viewer(&portal.face, &token, "show", 1396, true)
        .await
        .unwrap();
    assert!(show.options.episode && !show.options.whole);
    assert!(
        rs::submit_for_quality(
            &portal.face,
            &token,
            &asked("show", 1396, &[1], None),
            30,
            Some(2)
        )
        .await
        .is_err()
    );
    let episode = asked("show", 1396, &[1], Some(1));
    for quality in [None, Some(2)] {
        assert_eq!(
            rs::submit_for_quality(&portal.face, &token, &episode, 30, quality)
                .await
                .unwrap(),
            rs::Submitted::Recorded
        );
    }
    let path = "/api/v1/requests/targets/bindings";
    // Once that exact episode has reached the old library it must not
    // suppress a new receipt in a different, explicitly rebound destination.
    let previous = rs::face_my_requests(&portal.face, &token)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.episode_number == Some(1) && r.is_4k)
        .unwrap()
        .id;
    sqlx::query(
        "INSERT INTO native_requests(intent_id,library_id,seasons,episode,state,decided_by)
        VALUES ($1,'series',ARRAY[1],1,'available','owner')",
    )
    .bind(previous)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE request_targets SET revision=3 WHERE kind='show' AND is_4k")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        rs::submit_for_quality(&portal.face, &token, &episode, 30, Some(3))
            .await
            .unwrap(),
        rs::Submitted::Recorded
    );
    let clear =
        json!({"kind":"movie","revision":2,"quality":"4k","clear":true,"confirm":true}).to_string();
    for expected in [StatusCode::OK, StatusCode::CONFLICT] {
        let (status, _, body) = call(&fx.app, "PUT", path, &OWNER, Some(&clear)).await;
        assert_eq!(status, expected, "{body}");
    }
    assert_eq!(bodies(pool, "request_target_saved").await.len(), 1);
    assert_eq!(
        decision(&fx.app, receipt.id).await["automaticPending"],
        false
    );
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql(crate::rollbacks::back_to(121))
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        sqlx::raw_sql(include_str!("../../rollback/0121_request_targets.sql"))
            .execute(&mut *conn)
            .await
            .is_err()
    );
    sqlx::query("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    portal.close(fx.t).await;
}

async fn check_preference_downgrade(pool: &sqlx::PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    // Everything after 0124 in one open transaction.
    for script in crate::rollbacks::scripts_after(124) {
        let open = script.trim_end().trim_end_matches("COMMIT;").to_string();
        sqlx::raw_sql(sqlx::AssertSqlSafe(open))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    let err = sqlx::raw_sql(include_str!("../../rollback/0124_viewer_withdrawals.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    assert!(
        err.to_string().contains("before edition preferences"),
        "{err}"
    );
}

#[tokio::test]
async fn request_targets_render_and_check_the_form_again_before_recording() {
    use axum::{body::Body, http::Request};
    use singularr::core::outbound::{Allowlist, Outbound};
    use std::collections::BTreeMap;
    use tower::ServiceExt;
    let Some(fx) = monitoring::setup("request_target_form").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let second = portal.viewer(pool, 5002, "Second", false).await;
    let cookie = format!("{}={first}", singularr::face::session::SESSION_COOKIE);
    let other = format!("{}={second}", singularr::face::session::SESSION_COOKIE);
    let mut config = change(1);
    config["policy"]["viewers"][0]["rules"]["movies4k"] = json!("review");
    config["policy"]["groups"][0]["rules"]["episodes4k"] = json!("automatic");
    save(&fx.app, &config, StatusCode::OK).await;
    sqlx::query("UPDATE request_targets SET library_id=CASE WHEN kind='movie' THEN 'films' ELSE 'series' END,
        library_revision=1,revision=3,profile_hash='fixture' WHERE is_4k").execute(pool).await.unwrap();
    fx.recorded.answer(
        Method::Get,
        "/movie/603",
        200,
        &fixture("tmdb_movie_603.json"),
    );
    fx.recorded
        .answer(Method::Get, "/tv/1396", 200, &fixture("tmdb_tv_1396.json"));
    let config = singularr::core::config::RequestsFaceConfig::from(&BTreeMap::from([
        (
            "SINGULARR_REQUESTS_DATABASE_URL",
            "postgres://x@127.0.0.1:1/x",
        ),
        (
            "SINGULARR_REQUESTS_SESSION_SECRET",
            "0123456789abcdef0123456789abcdef-test",
        ),
        ("SINGULARR_TMDB_TOKEN", "tmdb-test-token"),
        (
            "SINGULARR_REQUESTS_PUBLIC_URL",
            "https://requests.example.org",
        ),
    ]))
    .unwrap();
    let out = Outbound::with_transport(Allowlist::for_requests_face(), fx.recorded.clone());
    let app = singularr::face::routes::router(singularr::face::routes::FaceState::new(
        config,
        portal.face.clone(),
        out,
    ));
    let send = |method: &str, path: &str, cookie: Option<&str>, body: Option<&str>| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("origin", "https://requests.example.org")
            .header("sec-fetch-site", "same-origin");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        if body.is_some() {
            req = req.header("content-type", "application/x-www-form-urlencoded");
        }
        let req = req
            .body(Body::from(body.unwrap_or("").to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let headers = res.headers().clone();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                headers,
                String::from_utf8_lossy(&bytes).into_owned(),
            )
        }
    };

    let (status, _, page) = send("GET", "/movie/603", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Switch to 4K"));
    let (status, _, page) = send("GET", "/movie/603?format=4k", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("Request this movie in 4K") && page.contains(r#"name="request4k" value="3""#)
    );
    let (status, _, page) = send("GET", "/movie/603", Some(&other), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!page.contains("Switch to 4K"));
    assert_eq!(
        send("GET", "/movie/603?format=4k", Some(&other), None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    for (actor, body) in [
        (&other, "request4k=3"),
        (&cookie, "request4k=03"),
        (&cookie, "request4k=3&request4k=3"),
        (&cookie, "request4k=2"),
    ] {
        assert_eq!(
            send("POST", "/movie/603/request", Some(actor), Some(body))
                .await
                .0,
            StatusCode::CONFLICT
        );
    }
    assert!(
        rs::face_my_requests(&portal.face, &first)
            .await
            .unwrap()
            .is_empty()
    );
    let (status, _, page) = send(
        "POST",
        "/movie/603/request",
        Some(&cookie),
        Some("request4k=3"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{page}");
    let receipt = rs::face_my_requests(&portal.face, &first)
        .await
        .unwrap()
        .remove(0);
    assert!(receipt.is_4k);
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let (status, _, page) = send("GET", "/requests/updates", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("Request received") && page.contains("/movie/603?format=4k"),
        "{page}"
    );
    let (_, _, page) = send("GET", "/requests/updates", Some(&other), None).await;
    assert!(!page.contains("Request received") && !page.contains("/movie/603?format=4k"));
    let (status, _, page) = send("GET", "/movie/603?format=4k", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!page.contains("Request this movie in 4K"));
    let (status, _, page) = send("GET", "/show/1396?format=4k", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("Choose a single episode for 4K") && page.contains("/season/1?format=4k"),
        "{page}"
    );
    let (status, _, page) = send("GET", "/show/1396/season/1?format=4k", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Episode identity unavailable") && !page.contains("name=\"request4k\""));
    let (status, _, page) = send("GET", "/show/1396/season/2?format=4k", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("Request episode in 4K") && page.contains("request4k"),
        "{page}"
    );
    sqlx::query("UPDATE request_targets SET revision=4 WHERE is_4k")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        send(
            "POST",
            "/movie/603/request",
            Some(&cookie),
            Some("request4k=3")
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        rs::face_my_requests(&portal.face, &first)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        rs::face_my_requests(&portal.face, &second)
            .await
            .unwrap()
            .is_empty()
    );
    for bad in [
        "preference=Unknown",
        "preference=Extended&preference=Unrated",
    ] {
        assert_eq!(
            send("POST", "/movie/603/request", Some(&cookie), Some(bad))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    let path = "/requests/withdraw";
    let body = format!("request={}&confirm=yes", receipt.id);
    let (status, _, page) = send("GET", "/requests", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("Withdraw request")
            && page.contains("Your rules required owner review.")
            && page.contains("At submission"),
        "{page}"
    );
    let (_, _, other_page) = send("GET", "/requests", Some(&other), None).await;
    assert!(!other_page.contains("Withdraw request"));
    let (status, headers, _) = send("POST", path, None, Some(&body)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/signin");
    assert_eq!(
        send("POST", path, Some(&other), Some(&body)).await.0,
        StatusCode::CONFLICT
    );
    for invalid in ["request=1", "confirm=yes&request=1&request=2"] {
        assert_eq!(
            send("POST", path, Some(&cookie), Some(invalid)).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let (status, headers, _) = send("POST", path, Some(&cookie), Some(&body)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/requests?withdrawn");
    assert_eq!(decision(&fx.app, receipt.id).await["withdrawn"], true);
    assert!(
        native::intent(pool, receipt.id)
            .await
            .unwrap()
            .unwrap()
            .withdrawn
    );
    assert_eq!(
        send("POST", path, Some(&cookie), Some(&body)).await.0,
        StatusCode::CONFLICT
    );
    let (_, _, page) = send("GET", "/requests", Some(&cookie), None).await;
    assert!(
        page.contains("Withdrawn") && !page.contains("Withdraw request"),
        "{page}"
    );
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let (_, _, page) = send("GET", "/requests/updates", Some(&cookie), None).await;
    assert!(page.contains("Withdrawn"), "{page}");
    let (_, _, other_page) = send("GET", "/requests/updates", Some(&other), None).await;
    assert!(!other_page.contains("Withdrawn"));
    // An edition preference pauses normal automatic approval. It does not
    // authorize an edition or spend the earlier, returned allowance twice.
    let (status, _, page) = send(
        "POST",
        "/movie/603/request",
        Some(&cookie),
        Some("preference=Extended"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{page}");
    check_preference_downgrade(pool).await;
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let next = rs::face_my_requests(&portal.face, &first)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.id != receipt.id)
        .unwrap();
    let d = decision(&fx.app, next.id).await;
    assert_eq!(d["decision"]["verdict"], "review", "{d}");
    assert_eq!(d["decision"]["reasons"][0], "editionReview");
    check_preference_downgrade(pool).await;
    assert_eq!(d["automaticPending"], false);
    assert!(native::auto_due(pool, 10).await.unwrap().is_empty());
    let recorded = native::intent(pool, next.id).await.unwrap().unwrap();
    assert_eq!(recorded.preferred_edition.as_deref(), Some("Extended"));
    let page = get_ok(
        &fx.app,
        "/api/v1/requests?view=window&native=true&status=waiting&movie_size=10",
    )
    .await;
    assert_eq!(page["window"]["native"][0]["preferredEdition"], "Extended");
    let (key, _) = super::super::granted(
        &fx.st,
        "Key",
        vec![
            super::super::Grant::whole(super::super::Area::Acquire),
            super::super::Grant::whole(super::super::Area::Library),
        ],
    )
    .await;
    let key = [("authorization", key.as_str())];
    for (id, field, expected) in [
        (receipt.id, "withdrawn", json!(true)),
        (next.id, "preferredEdition", json!("Extended")),
    ] {
        let path = format!("/api/v1/requests/intents?id={id}");
        let owner = get_ok(&fx.app, &path).await;
        assert_eq!(owner["items"][0][field], expected, "{owner}");
        let (status, _, reader) = call(&fx.app, "GET", &path, &key, None).await;
        assert_eq!(status, StatusCode::OK, "{reader}");
        let row = &reader["items"][0];
        assert_eq!(row["id"], id);
        assert!(
            row.get("withdrawn").is_none() && row.get("preferredEdition").is_none(),
            "{row}"
        );
    }
    assert!(recorded.native_edition.is_none());
    let (_, _, page) = send("GET", "/requests", Some(&cookie), None).await;
    assert!(
        page.contains("Your preference · Extended")
            && page.contains("Your edition preference required owner review."),
        "{page}"
    );
    let (_, _, page) = send("GET", "/requests", Some(&other), None).await;
    assert!(!page.contains("Extended"));
    // A failed intake has no owner decision. Only an actual approval can
    // report an edition, including the absence of a cut restriction.
    sqlx::query("UPDATE request_intents SET state='failed' WHERE id=$1")
        .bind(next.id)
        .execute(pool)
        .await
        .unwrap();
    let (_, _, page) = send("GET", "/requests", Some(&cookie), None).await;
    assert!(
        page.contains("Your preference · Extended") && !page.contains("Owner approved"),
        "{page}"
    );
    sqlx::query("UPDATE request_intents SET state='shadow' WHERE id=$1")
        .bind(next.id)
        .execute(pool)
        .await
        .unwrap();
    // Simulate both possible owner decisions without performing a search.
    sqlx::query("INSERT INTO native_requests(intent_id,library_id,state,decided_by) VALUES ($1,'films','approved','fixture')")
        .bind(next.id).execute(pool).await.unwrap();
    let (_, _, page) = send("GET", "/requests", Some(&cookie), None).await;
    assert!(
        page.contains("Owner approved · Any edition")
            && page.contains("Your preference · Extended"),
        "{page}"
    );
    sqlx::query("UPDATE native_requests SET approved_edition='Theatrical' WHERE intent_id=$1")
        .bind(next.id)
        .execute(pool)
        .await
        .unwrap();
    let (_, _, page) = send("GET", "/requests", Some(&cookie), None).await;
    assert!(
        page.contains("Owner approved · Theatrical") && page.contains("Your preference · Extended"),
        "{page}"
    );
    drop(app);
    portal.close(fx.t).await;
}

/// The movie library with this quality profile and these folders, each kept for a profile or for
/// any title, ready to search, download and place; and two viewers whose 4K requests are approved
/// at once.
async fn household(
    name: &str,
    profile: &str,
    folders: &[(&str, Option<&str>)],
) -> Option<(super::super::Folder, auto::Fx, Portal, [String; 2])> {
    use super::super::Folder;
    let dir = Folder::new("target_mounts");
    let movie_dir = dir.0.join("movies");
    let downloads = dir.0.join("downloads");
    for folder in folders {
        std::fs::create_dir_all(movie_dir.join(folder.0)).unwrap();
    }
    std::fs::create_dir_all(&downloads).unwrap();
    let fx = auto::setup_with(
        name,
        &[
            ("SINGULARR_NATIVE_MOVIE_ROOT", movie_dir.to_str().unwrap()),
            (
                "SINGULARR_NATIVE_DOWNLOAD_ROOT",
                downloads.to_str().unwrap(),
            ),
            ("SINGULARR_PLACEMENT_SOCKET", "/run/fixture/worker.sock"),
            ("SINGULARR_SYNC_ENABLED", "true"),
        ],
    )
    .await?;
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let second = portal.viewer(pool, 5002, "Second", false).await;
    let mut config = change(1);
    config["policy"]["defaults"]["movies4k"] = json!("automatic");
    save(&fx.app, &config, StatusCode::OK).await;
    movie_record(&fx.recorded, 603, "Fixture Film");
    fx.recorded.answer(
        Method::Get,
        "/api/v2/app/defaultSavePath",
        200,
        downloads.to_str().unwrap(),
    );
    fx.recorded.answer(
        Method::Get,
        "/api/v2/sync/maindata",
        200,
        r#"{"server_state":{"free_space_on_disk":40000000000}}"#,
    );
    let (status, _, body) = call(
        &fx.app,
        "PATCH",
        "/api/v1/integrations/placement",
        &OWNER,
        Some(r#"{"actions":{"place":"act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::raw_sql("INSERT INTO engine_state(engine,kind,last_sync_at,last_ok_at,ok) VALUES ('plex-a','plex',now(),now(),true),('qbittorrent','qbittorrent',now(),now(),true)
        ON CONFLICT(engine) DO UPDATE SET ok=true,last_sync_at=now(),last_ok_at=now();
        INSERT INTO libraries(id,name,kind,integration,section_key,machine_id) VALUES ('s1','Cinema','movie','plex-a','1','m1');")
        .execute(pool).await.unwrap();
    let mut library = auto::native("movie", "Films", profile, "movies");
    library["plexSource"] = json!({"source":"plex-a","machine":"m1","section":"1","kind":"movie"});
    library["destinations"] = folders
        .iter()
        .map(|(folder, kept)| match kept {
            Some(profile) => json!({"root":movie_dir,"relative":folder,"profile":profile}),
            None => json!({"root":movie_dir,"relative":folder}),
        })
        .collect();
    sqlx::query("UPDATE defined_libraries SET definition=$1,revision=2 WHERE id='films'")
        .bind(library)
        .execute(pool)
        .await
        .unwrap();
    Some((dir, fx, portal, [first, second]))
}

#[tokio::test]
async fn request_targets_real_4k_route_searches_once_and_waits_for_a_matching_plex_part() {
    let Some((_dir, fx, portal, [first, second])) =
        household("target_fulfillment", "movies-uhd", &[("Films", None)]).await
    else {
        return;
    };
    let pool = &fx.t.pool;
    let hd = auto::offer("rel-2", WEB_DL, Some(603), None);
    let uhd = auto::offer(
        "rel-1",
        "Fixture.Film.1999.2160p.WEB-DL.x265-GRP",
        Some(603),
        None,
    );
    auto::found(&fx, vec![hd, uhd]).await;
    let _ = get_ok(&fx.app, "/api/v1/storage/preflight").await;
    let list = get_ok(&fx.app, "/api/v1/requests/targets").await;
    let movie = list
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["library"] == "films")
        .unwrap();
    assert_eq!(movie["quality"], "4k", "{movie}");
    assert_eq!(movie["ready"], true, "{movie}");
    let path = "/api/v1/requests/targets/bindings";
    let mut select = json!({"kind":"movie","quality":"hd","confirm":true,"revision":1,
        "selection":{"library":"films","revision":2,"profileHash":movie["profileHash"]}});
    for (quality, expected) in [
        ("hd", StatusCode::CONFLICT),
        ("4k", StatusCode::OK),
        ("4k", StatusCode::CONFLICT),
    ] {
        select["quality"] = json!(quality);
        let (status, _, body) = call(&fx.app, "PUT", path, &OWNER, Some(&select.to_string())).await;
        assert_eq!(status, expected, "{body}");
    }
    let write = asked("movie", 603, &[], None);
    for person in [&first, &second] {
        assert_eq!(
            rs::submit_for_quality(&portal.face, person, &write, 30, Some(2))
                .await
                .unwrap(),
            rs::Submitted::Recorded
        );
    }
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let id = rs::face_my_requests(&portal.face, &first).await.unwrap()[0].id;
    let other = rs::face_my_requests(&portal.face, &second).await.unwrap()[0].id;
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 2);
    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    super::super::acts_rest(pool).await;
    running.stop().await;
    let grabbed: Vec<(i64, String)> =
        sqlx::query_as("SELECT g.act_id,g.library_id FROM native_grabs g WHERE tmdb_id=603")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        grabbed.len(),
        1,
        "{:?}",
        bodies(pool, "search_decided").await
    );
    assert_eq!(grabbed[0].1, "films");
    auto::confirm(&fx, grabbed[0].0, HASH_1).await;
    file(
        pool,
        603,
        "s1",
        9603,
        None,
        "Fixture.Film.1999.2160p.WEB-DL.x265-GRP",
    )
    .await;
    readable(pool, 603, &[9603]).await;
    for (size, ok) in [
        ("1920x1080", false),
        ("unknown", false),
        ("3840x1600", true),
    ] {
        sqlx::query("UPDATE copies SET media_info=jsonb_build_object('resolution',$1::text) WHERE engine_file_id=9603")
            .bind(size).execute(pool).await.unwrap();
        pass(&fx.st).await;
        for (viewer, receipt) in [(&first, id), (&second, other)] {
            assert_eq!(
                portal.both(&fx.app, viewer, receipt).await == "available",
                ok,
                "{size}"
            );
        }
    }
    let hd = rs::targets::viewer(&portal.face, &first, "movie", 603, false)
        .await
        .unwrap();
    assert!(hd.scoped && hd.movie().is_none());
    let uhd = rs::targets::viewer(&portal.face, &first, "movie", 603, true)
        .await
        .unwrap();
    assert_eq!(uhd.movie(), Some("available"));
    portal.close(fx.t).await;
}

/// One library, HD by its own profile, with a folder kept for the 4K one, takes requests for both.
/// A movie it holds in HD takes the 4K profile with the approval: its folder is to move, and the
/// search takes the 4K release. A viewer who asks for HD then has it.
#[tokio::test]
async fn request_targets_one_library_takes_hd_and_4k_by_the_folder_kept_for_the_profile() {
    let Some((dir, fx, portal, [first, second])) = household(
        "target_one_library",
        "movies-hd",
        &[("Films", None), ("Films 4K", Some("movies-uhd"))],
    )
    .await
    else {
        return;
    };
    let pool = &fx.t.pool;
    let uhd_name = "Fixture.Film.1999.2160p.WEB-DL.x265-GRP";
    let hd = auto::offer("rel-2", WEB_DL, Some(603), None);
    let uhd = auto::offer("rel-1", uhd_name, Some(603), None);
    auto::found(&fx, vec![hd, uhd]).await;
    let _ = get_ok(&fx.app, "/api/v1/storage/preflight").await;
    let list = get_ok(&fx.app, "/api/v1/requests/targets").await;
    let offered: Vec<(&str, &str, bool)> = list
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["library"] == "films")
        .map(|r| {
            (
                r["quality"].as_str().unwrap(),
                r["profile"].as_str().unwrap(),
                r["ready"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        offered,
        [("hd", "movies-hd", true), ("4k", "movies-uhd", true)],
        "{list}"
    );
    let hash = &list[0]["profileHash"];
    for quality in ["hd", "4k"] {
        let select = json!({"kind":"movie","quality":quality,"confirm":true,"revision":1,
            "selection":{"library":"films","revision":2,"profileHash":hash}});
        let (status, _, body) = call(
            &fx.app,
            "PUT",
            "/api/v1/requests/targets/bindings",
            &OWNER,
            Some(&select.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    // Held in HD, in the folder for any title.
    let wanted = json!({"library": "films", "changes": [{"monitored": true}]});
    let (status, answer) = monitoring::put_as(&fx.app, &OWNER, "movie-603", &wanted).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    file(pool, 603, "s1", 9603, None, WEB_DL).await;
    readable(pool, 603, &[9603]).await;
    sqlx::query("UPDATE copies SET media_info='{\"resolution\":\"1920x1080\"}'")
        .execute(pool)
        .await
        .unwrap();
    let held = dir.0.join("movies/Films/Fixture Film (1999)");
    sqlx::query(
        "WITH l AS (INSERT INTO library_folders(library_id,folder,tmdb_id,named_by)
                    VALUES('films',$1,603,'id'))
         INSERT INTO library_files(library_id,path,folder,size_bytes,modified_at)
         VALUES('films',$1||'/film.mkv',$1,1,now())",
    )
    .bind(held.display().to_string())
    .execute(pool)
    .await
    .unwrap();

    let movie = asked("movie", 603, &[], None);
    let sent = rs::submit_for_quality(&portal.face, &first, &movie, 30, Some(2))
        .await
        .unwrap();
    assert_eq!(sent, rs::Submitted::Recorded);
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 1);
    let profile: Option<String> = sqlx::query_scalar(
        "SELECT profile FROM native_title_profiles WHERE library_id='films' AND tmdb_id=603",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(profile.as_deref(), Some("movies-uhd"));
    let told = bodies(pool, "title_profile_changed").await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["reason"], "Requested in this quality");
    let moving: Vec<String> = sqlx::query_scalar(
        "SELECT change::text FROM native_file_changes WHERE action='move' AND tmdb_id=603",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert!(
        moving.len() == 1 && moving[0].contains("Films 4K"),
        "{moving:?}"
    );

    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    super::super::acts_rest(pool).await;
    running.stop().await;
    let taken: Vec<String> =
        sqlx::query_scalar("SELECT release FROM native_grabs WHERE tmdb_id=603")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        taken,
        [uhd_name],
        "{:?}",
        bodies(pool, "search_decided").await
    );

    // The 4K file is there: both viewers have the movie, and nothing is left to ask.
    let id = rs::face_my_requests(&portal.face, &first).await.unwrap()[0].id;
    assert_ne!(portal.both(&fx.app, &first, id).await, "available");
    sqlx::query("UPDATE copies SET media_info='{\"resolution\":\"3840x2160\"}'")
        .execute(pool)
        .await
        .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, id).await, "available");
    for four_k in [false, true] {
        let seen = rs::targets::viewer(&portal.face, &second, "movie", 603, four_k)
            .await
            .unwrap();
        assert_eq!(seen.movie(), Some("available"), "4K: {four_k}");
    }
    drop(dir);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_targets_manual_hd_choice_is_bound_and_cannot_reopen_after_library_change() {
    let Some((fx, _dir)) = ready("request_checked_hd").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "Viewer", false).await;
    sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition)
        SELECT 'alternate','alternate',(definition-'plexSource') || '{\"destinations\":[]}'::jsonb FROM defined_libraries WHERE id='films'")
        .execute(pool).await.unwrap();
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let path = format!("/api/v1/requests/intents?scope=native&id={id}");
    assert_eq!(
        get_ok(&fx.app, &path).await["items"][0]["chooseLibrary"],
        true
    );
    let (status, body) = act(&fx.app, id, "approve?library=films&revision=2", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        get_ok(&fx.app, &path).await["items"][0]["destination"],
        "Films"
    );
    file(
        pool,
        603,
        "s1",
        9603,
        None,
        "Fixture.Film.1999.2160p.WEB-DL.x265-GRP",
    )
    .await;
    readable(pool, 603, &[9603]).await;
    sqlx::query("UPDATE copies SET media_info='{\"resolution\":\"3840x2160\"}'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        native::part(pool, "films", "movie", 603, None, None, id)
            .await
            .unwrap(),
        native::Part::Listed,
        "the library keeps one file of a title: its 4K file meets a request for HD"
    );
    sqlx::query("DELETE FROM copies")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        native::part(pool, "films", "movie", 603, None, None, id)
            .await
            .unwrap(),
        native::Part::Waiting
    );
    let act_id = grabbed_and_imported(pool, 603, id, "found").await;
    sqlx::query("UPDATE native_imports SET state='failed',library_revision=2,closed_at=now(),closed_why='Fixture failure' WHERE grab_act_id=$1")
        .bind(act_id).execute(pool).await.unwrap();
    sqlx::query(
        "UPDATE native_requests SET state='failed',search_asked_at=NULL WHERE intent_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    // The same revision with a different active policy must block both retry URLs.
    let import: i64 = sqlx::query_scalar("SELECT id FROM native_imports WHERE grab_act_id=$1")
        .bind(act_id)
        .fetch_one(pool)
        .await
        .unwrap();
    let history = format!("/api/v1/imports/{import}");
    use super::super::{ActivePolicy, BUILTIN, PolicySource};
    let previous = fx.st.policy.current();
    fx.st
        .policy
        .replace(ActivePolicy::from_text(BUILTIN, PolicySource::Builtin).unwrap());
    assert_ne!(previous.hash, fx.st.policy.current().hash);
    sqlx::query(
        "UPDATE native_requests SET searched_at=now()-interval '1 hour' WHERE intent_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    let (status, _, body) = call(&fx.app, "POST", &format!("{history}/retry"), &OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        act(&fx.app, id, "retry", None).await.0,
        StatusCode::CONFLICT
    );
    fx.st.policy.replace((*previous).clone());
    sqlx::query("UPDATE native_requests SET searched_at=NULL WHERE intent_id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE defined_libraries SET revision=3,definition=jsonb_set(definition,'{choices,profile}','\"movies-uhd\"') WHERE id='films'").execute(pool).await.unwrap();
    let (status, body) = act(&fx.app, id, "retry", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        act(&fx.app, id, "search", None).await.0,
        StatusCode::CONFLICT
    );
    sqlx::query(
        "UPDATE native_requests SET searched_at=now()-interval '1 hour' WHERE intent_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    let (status, body) = act(&fx.app, id, "retry", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM native_imports WHERE grab_act_id=$1")
            .bind(act_id)
            .fetch_one(pool)
            .await
            .unwrap(),
        "failed"
    );
    sqlx::query(
        "UPDATE native_imports SET state='found',closed_at=NULL,closed_why=NULL WHERE id=$1",
    )
    .bind(import)
    .execute(pool)
    .await
    .unwrap();
    let (status, _, body) = call(
        &fx.app,
        "POST",
        &format!("{history}/use-current"),
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT library_revision FROM native_imports WHERE id=$1")
            .bind(import)
            .fetch_one(pool)
            .await
            .unwrap(),
        2
    );
    portal.close(fx.t).await;
}

/// A movie held in one edition is asked for in 4K in another. That edition alone takes the 4K
/// profile: the one the library has stays in its quality and in its folder.
#[tokio::test]
async fn request_targets_an_edition_asked_in_4k_leaves_the_others_in_their_quality() {
    let Some((dir, fx, portal, [first, _])) = household(
        "target_one_edition",
        "movies-hd",
        &[("Films", None), ("Films 4K", Some("movies-uhd"))],
    )
    .await
    else {
        return;
    };
    let pool = &fx.t.pool;
    let _ = get_ok(&fx.app, "/api/v1/storage/preflight").await;
    let list = get_ok(&fx.app, "/api/v1/requests/targets").await;
    let select = json!({"kind":"movie","quality":"4k","confirm":true,"revision":1,
        "selection":{"library":"films","revision":2,"profileHash":list[0]["profileHash"]}});
    let path = "/api/v1/requests/targets/bindings";
    let (status, _, body) = call(&fx.app, "PUT", path, &OWNER, Some(&select.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let wanted = json!({"library": "films", "changes": [{"monitored": true}]});
    let (status, answer) = monitoring::put_as(&fx.app, &OWNER, "movie-603", &wanted).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    file(pool, 603, "s1", 9603, None, WEB_DL).await;
    readable(pool, 603, &[9603]).await;

    let movie = asked("movie", 603, &[], None);
    let sent = rs::submit_for_quality(&portal.face, &first, &movie, 30, Some(2))
        .await
        .unwrap();
    assert_eq!(sent, rs::Submitted::Recorded);
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let id = rs::face_my_requests(&portal.face, &first).await.unwrap()[0].id;
    let approve = "approve?edition=extended&editionLabel=Extended";
    let (status, answer) = act(&fx.app, id, approve, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let editions: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT key, profile FROM native_title_editions
         WHERE library_id='films' AND tmdb_id=603 ORDER BY key",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        editions,
        [
            ("extended".to_owned(), Some("movies-uhd".to_owned())),
            ("theatrical".to_owned(), None)
        ]
    );
    for (what, count) in [
        (
            "the movie's profile",
            "SELECT count(*) FROM native_title_profiles WHERE tmdb_id=603",
        ),
        (
            "a move",
            "SELECT count(*) FROM native_file_changes WHERE tmdb_id=603",
        ),
    ] {
        let n: i64 = sqlx::query_scalar(count).fetch_one(pool).await.unwrap();
        assert_eq!(n, 0, "{what}");
    }
    drop(dir);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_targets_a_historical_hd_request_cannot_follow_a_changed_4k_profile() {
    let Some((fx, _dir)) = ready("request_legacy_hd").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    sqlx::query("UPDATE request_intents SET target_revision=NULL,target_library=NULL,target_library_revision=NULL,target_profile_hash=NULL WHERE id=$1")
        .bind(id).execute(pool).await.unwrap();
    sqlx::query("UPDATE defined_libraries SET revision=3,definition=jsonb_set(definition,'{choices,profile}','\"movies-uhd\"') WHERE id='films'").execute(pool).await.unwrap();
    assert_eq!(
        act(&fx.app, id, "search", None).await.0,
        StatusCode::CONFLICT
    );
    pass(&fx.st).await;
    let (state, reason) = owner_reads(&fx.app, id).await;
    assert_eq!(state.as_deref(), Some("failed"), "{reason:?}");
    assert!(
        reason.as_deref().is_some_and(|r| r.contains("destination")),
        "{reason:?}"
    );
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_targets_automatic_work_rotates_past_a_page_waiting_for_a_library() {
    let Some(fx) = monitoring::setup("request_target_rotation").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition)
        SELECT 'alternate','alternate',definition-'plexSource' FROM defined_libraries WHERE id='films'")
        .execute(pool).await.unwrap();
    for viewer in [5001, 5002] {
        let token = portal.viewer(pool, viewer, "Waiting", true).await;
        for _ in 0..25 {
            rs::insert_intent(&portal.face, &token, &asked("movie", 603, &[], None))
                .await
                .unwrap();
        }
    }
    let token = portal.viewer(pool, 5003, "Ready", true).await;
    let id = portal.ask(&fx.st, &token, "show", 1396, &[1], None).await;
    while intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap()
        > 0
    {}
    assert_eq!(native::auto_due(pool, 60).await.unwrap().len(), 51);
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 0);
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 1);
    assert_eq!(portal.both(&fx.app, &token, id).await, "approved");
    portal.close(fx.t).await;
}

#[tokio::test]
async fn watchlist_subscriptions_require_permission_and_consent_and_deduplicate_before_intake() {
    use rs::watchlists::{preference, submit};
    let Some(fx) = monitoring::setup("watchlists").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let other = portal.viewer(pool, 5002, "Other", false).await;
    save(&fx.app, &change(1), StatusCode::OK).await;
    sqlx::query("UPDATE request_targets SET library_id='films',library_revision=1,revision=3,profile_hash='fixture' WHERE kind='movie' AND NOT is_4k")
        .execute(pool).await.unwrap();
    let path = "/api/v1/requests/watchlists/5001";
    let access = json!({"revision":0,"movies":true,"shows":false,"confirm":true}).to_string();
    let (key, _) = super::super::granted(
        &fx.st,
        "Key",
        vec![super::super::Grant::whole(super::super::Area::All)],
    )
    .await;
    let key = [("authorization", key.as_str())];
    assert_eq!(
        call(&fx.app, "PUT", path, &key, Some(&access)).await.0,
        StatusCode::FORBIDDEN
    );
    assert!(preference(&portal.face, &first).await.unwrap().is_none());
    assert_eq!(
        call(&fx.app, "PUT", path, &OWNER, Some(&access)).await.0,
        StatusCode::OK
    );
    assert!(preference(&portal.face, &other).await.unwrap().is_none());
    let p = preference(&portal.face, &first).await.unwrap().unwrap();
    assert!(!p.follow_movies && !p.follow_shows);
    for (kind, ok) in [("show", false), ("movie", true)] {
        let answer = submit(
            &portal.face,
            &first,
            p.revision,
            "choose",
            &[kind.into()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(answer == rs::Submitted::Recorded, ok);
    }
    let p = preference(&portal.face, &first).await.unwrap().unwrap();
    let revision = p.revision;
    assert!(p.follow_movies && !p.baseline);
    let old = vec!["movie:old".to_owned()];
    let new = vec!["movie:new".to_owned()];
    let w = asked("movie", 603, &[], None);
    let claim = |items| {
        submit(
            &portal.face,
            &first,
            revision,
            "claim",
            items,
            Some((&w, &[])),
        )
    };
    assert_eq!(claim(&old).await.unwrap(), rs::Submitted::Unchanged);
    assert_eq!(
        submit(&portal.face, &first, revision, "baseline", &old, None)
            .await
            .unwrap(),
        rs::Submitted::Recorded
    );
    assert_eq!(claim(&old).await.unwrap(), rs::Submitted::Unchanged);
    assert_eq!(claim(&new).await.unwrap(), rs::Submitted::Unchanged);
    sqlx::query("INSERT INTO request_inventory_checks VALUES('plex-a','films',1,now())")
        .execute(pool)
        .await
        .unwrap();
    for route in ["/api/v1/events", "/api/v1/journal"] {
        assert!(
            get_ok(&fx.app, route)
                .await
                .to_string()
                .contains("request_watchlist_permission")
        );
        let (status, _, restricted) = call(&fx.app, "GET", route, &key, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            !restricted
                .to_string()
                .contains("request_watchlist_permission")
        );
    }
    // A completed provider lookup can become stale before the claim.
    // A newly stocked destination consumes the Watchlist key without a charge.
    title(pool, "movie", 603, None, "Fixture Film").await;
    file(pool, 603, "s1", 9603, None, "Fixture.Film.1999.1080p").await;
    readable(pool, 603, &[9603]).await;
    sqlx::query(
        r#"UPDATE copies SET media_info='{"resolution":"1920x1080"}' WHERE engine_file_id=9603"#,
    )
    .execute(pool)
    .await
    .unwrap();
    let stocked = vec!["movie:stocked".to_owned()];
    assert_eq!(claim(&stocked).await.unwrap(), rs::Submitted::Recorded);
    assert!(
        rs::face_my_requests(&portal.face, &first)
            .await
            .unwrap()
            .is_empty()
    );
    readable(pool, 603, &[]).await;
    let (a, b) = tokio::join!(claim(&new), claim(&new));
    assert_ne!(a.unwrap(), b.unwrap());
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let mine = rs::face_my_requests(&portal.face, &first).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(
        decision(&fx.app, mine[0].id).await["decision"]["verdict"],
        "automatic"
    );
    let public = get_ok(&fx.app, "/api/v1/requests/watchlists").await;
    assert_eq!(public[0]["revision"], revision);
    assert!(!public.to_string().contains("movie:new"));
    assert_eq!(
        call(&fx.app, "PUT", path, &OWNER, Some(&access)).await.0,
        StatusCode::CONFLICT
    );
    let revoke =
        json!({"revision":revision,"movies":false,"shows":false,"confirm":true}).to_string();
    assert_eq!(
        call(&fx.app, "PUT", path, &OWNER, Some(&revoke)).await.0,
        StatusCode::OK
    );
    assert!(preference(&portal.face, &first).await.unwrap().is_none());
    assert_eq!(
        claim(&["movie:later".into()]).await.unwrap(),
        rs::Submitted::Unchanged
    );
    portal.close(fx.t).await;
}

#[tokio::test]
async fn watchlist_signin_confirms_the_account_and_submits_only_a_new_exact_match() {
    use super::super::portal_sign_in::{browser, cookie_set};
    use singularr::core::outbound::{Allowlist, Outbound};
    use std::collections::BTreeMap;
    use tower::ServiceExt;
    let Some(fx) = monitoring::setup("signin_watchlist").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    save(&fx.app, &change(1), StatusCode::OK).await;
    sqlx::query("UPDATE request_targets SET library_id='films',library_revision=1,revision=3,profile_hash='fixture' WHERE kind='movie' AND NOT is_4k")
        .execute(pool).await.unwrap();
    let path = "/api/v1/requests/watchlists/5001";
    let access = json!({"revision":0,"movies":true,"shows":false,"confirm":true}).to_string();
    assert_eq!(
        call(&fx.app, "PUT", path, &OWNER, Some(&access)).await.0,
        StatusCode::OK
    );
    sqlx::query("INSERT INTO request_inventory_checks VALUES('plex-a','films',1,now())")
        .execute(pool)
        .await
        .unwrap();
    let config = singularr::core::config::RequestsFaceConfig::from(&BTreeMap::from([
        (
            "SINGULARR_REQUESTS_DATABASE_URL",
            "postgres://x@127.0.0.1:1/x",
        ),
        (
            "SINGULARR_REQUESTS_SESSION_SECRET",
            "0123456789abcdef0123456789abcdef-test",
        ),
        ("SINGULARR_TMDB_TOKEN", "tmdb-test-token"),
        (
            "SINGULARR_REQUESTS_PUBLIC_URL",
            "https://requests.example.org",
        ),
    ]))
    .unwrap();
    let rec = &fx.recorded;
    rec.answer(
        Method::Post,
        "https://plex.tv/api/v2/pins",
        201,
        r#"{"id":8181,"code":"qrst7890"}"#,
    );
    rec.answer(
        Method::Get,
        "https://plex.tv/api/v2/pins/8181",
        200,
        r#"{"id":8181,"code":"qrst7890","authToken":"one-signin"}"#,
    );
    rec.answer(
        Method::Get,
        "https://plex.tv/api/v2/user",
        200,
        r#"{"id":5001,"username":"first"}"#,
    );
    rec.answer(
        Method::Delete,
        "https://plex.tv/api/v2/users/signout",
        200,
        "",
    );
    rec.answer(Method::Get,"https://discover.provider.plex.tv/library/sections/watchlist/all",200,
        r#"{"MediaContainer":{"totalSize":3,"Metadata":[{"ratingKey":"previous","type":"movie"},{"ratingKey":"new","type":"movie"},{"ratingKey":"never","type":"show"}]}}"#);
    rec.answer(Method::Get,"https://discover.provider.plex.tv/library/metadata/new",200,
        r#"{"MediaContainer":{"Metadata":[{"ratingKey":"new","type":"movie","Guid":[{"id":"tmdb://603"}]}]}}"#);
    rec.answer(
        Method::Get,
        "/movie/603",
        200,
        &fixture("tmdb_movie_603.json"),
    );
    let out = Outbound::with_transport(Allowlist::for_requests_face(), rec.clone());
    let app = singularr::face::routes::router(singularr::face::routes::FaceState::new(
        config,
        portal.face.clone(),
        out,
    ));
    let cookie = format!("{}={first}", singularr::face::session::SESSION_COOKIE);
    let mut choice = browser("POST", "/requests/watchlist", Some(&cookie));
    *choice.body_mut() = axum::body::Body::from("revision=1&follow=movie");
    assert_eq!(
        app.clone().oneshot(choice).await.unwrap().status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        rs::watchlists::submit(
            &portal.face,
            &first,
            2,
            "baseline",
            &["movie:previous".into()],
            None
        )
        .await
        .unwrap(),
        rs::Submitted::Recorded
    );
    let start = app
        .clone()
        .oneshot(browser("POST", "/signin", None))
        .await
        .unwrap();
    let pin = cookie_set(&start, "__Host-mq_pin").unwrap();
    let back = app
        .oneshot(browser("GET", "/signin/plex", Some(&pin)))
        .await
        .unwrap();
    assert!(cookie_set(&back, "__Host-mq_session").is_some());
    let calls = rec.calls_sent();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.url.contains("discover.provider.plex.tv"))
            .count(),
        2
    );
    assert!(calls.iter().any(|c| c.url.ends_with("/users/signout")));
    for _ in 0..100 {
        if !rs::face_my_requests(&portal.face, &first)
            .await
            .unwrap()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mine = rs::face_my_requests(&portal.face, &first).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].tmdb_id, Some(603));
    assert!(!mine[0].is_4k);
    portal.close(fx.t).await;
}
