//! Approval settings through the real owner and viewer boundaries, with recorded engines.
use super::*;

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
        vec![super::super::Grant::whole(super::super::Area::All)],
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
async fn rules_cover_automatic_approval_scope_quota_and_privacy() {
    let Some(fx) = monitoring::setup("request_policies_approval").await else {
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
    let mut conn = pool.acquire().await.unwrap();
    let error = sqlx::raw_sql(DOWN).execute(&mut *conn).await.unwrap_err();
    assert!(
        error.to_string().contains("Disable approval rules"),
        "{error}"
    );
    sqlx::query("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    assert_eq!(native::auto_due(pool, 10).await.unwrap(), vec![ids[3]]);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn retryable_failure_keeps_the_same_reservation_until_work_is_retired() {
    let Some(fx) = monitoring::setup("request_policies_retry").await else {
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
    let Some(fx) = monitoring::setup("request_policies_expiry").await else {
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
