//! A disposable mirrored site and an isolated viewer role. A transfer never
//! writes to the old site or turns a historical request into a new job.
use super::super::{Area, Grant, face_data, granted};
use super::*;
const ROOT: &str = "/api/v1/requests/migrations/seerr";
fn export() -> Value {
    json!({"export":{"version":1,"defaultPermissions":288,
        "defaultQuotas":{"movie":{"quotaLimit":0,"quotaDays":7},"tv":{"quotaLimit":4,"quotaDays":7}},
        "bridge":{"seasonsPerShow":2,"approvePending":true,"exemptUsers":[1]},
        "users":[{"id":1,"plexId":1000001,"permissions":2},
                 {"id":7,"plexId":1000007,"permissions":1048864},
                 {"id":9,"plexId":1000009,"permissions":288}]},
        "enable":true,
        "samples":[{"plexAccountId":"1000007","media":"movie","quality":"hd","admission":"individual","at":"2026-01-05T00:00:00Z"},
                   {"plexAccountId":"1000007","media":"seasons","quality":"hd","admission":"individual","seasons":[1,2,3],"at":"2026-01-05T00:00:00Z"}]})
}

async fn post(app: &axum::Router, route: &str, body: &Value, expected: StatusCode) -> Value {
    let (status, _, answer) = call(
        app,
        "POST",
        &format!("{ROOT}/{route}"),
        &OWNER,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, expected, "{route} {answer}");
    answer
}

async fn prepared(app: &axum::Router) -> Value {
    let input = export();
    let plan = post(app, "preview", &input, StatusCode::OK).await;
    assert_eq!(plan["plan"]["blockers"], json!([]), "{plan}");
    assert_eq!(plan["history"], 3);
    assert_eq!(plan["inFlight"], 3);
    assert_eq!(plan["samples"][0]["proposed"]["verdict"], "automatic");
    assert_eq!(plan["samples"][1]["proposed"]["verdict"], "automatic");
    assert_eq!(plan["samples"][1]["seerr"]["verdict"], "review");
    assert_eq!(plan["samples"][1]["proposed"]["keptSeasons"], json!([1, 2]));
    assert!(!plan.to_string().contains("Bright Friend"));
    json!({"input":input,"revision":plan["revision"],"previewHash":plan["previewHash"],
        "acknowledge":plan["plan"]["warnings"],"confirm":true})
}

async fn no_effects(pool: &PgPool) {
    for table in [
        "native_requests",
        "request_intents",
        "request_updates",
        "request_recipients",
        "request_viewer_grants",
        "acts",
    ] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(count, 0, "{table}");
    }
}

#[tokio::test]
async fn seerr_migration_never_resubmits_and_can_release_then_rollback_once() {
    let Some(fx) = monitoring::setup("seerr_migration_safe").await else {
        return;
    };
    let pool = &fx.t.pool;
    face_data(pool).await;
    let app = &fx.app;
    let apply = prepared(app).await;
    no_effects(pool).await;
    let (key, _) = granted(&fx.st, "All", vec![Grant::whole(Area::All)]).await;
    for path in [
        "preview",
        "apply",
        "1/rollback",
        "1/retire",
        "1/history/501/release",
    ] {
        assert_eq!(
            call(
                app,
                "POST",
                &format!("{ROOT}/{path}"),
                &[("authorization", &key)],
                Some("{}")
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
    }
    let mut partial = apply.clone();
    partial["acknowledge"] = json!([]);
    post(app, "apply", &partial, StatusCode::CONFLICT).await;
    let (first, retry) = tokio::join!(
        post(app, "apply", &apply, StatusCode::OK),
        post(app, "apply", &apply, StatusCode::OK)
    );
    assert_eq!(first, retry);
    assert_eq!(first["appliedRevision"], 2);
    let id = first["id"].as_i64().unwrap();
    assert_eq!(get_ok(app, &format!("{ROOT}/{id}")).await, first);
    let items = get_ok(app, &format!("{ROOT}/{id}/history?after=501")).await;
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert_eq!(items[0]["seasons"], json!([1, 2]));
    no_effects(pool).await;
    let portal = Portal::open(&fx.t).await;
    // A separate, explicit cutover is required. Simulate it only inside this fixture.
    sqlx::query("UPDATE request_portal_policy SET singularr_only=true,revision=revision+1")
        .execute(pool)
        .await
        .unwrap();
    let token = portal.viewer(pool, 1000007, "First", false).await;
    let other = portal.viewer(pool, 1000009, "Second", false).await;
    let held = portal.ask(&fx.st, &token, "show", 1396, &[3], None).await;
    assert_eq!(
        portal.mine(&token, held).await.gate.as_deref(),
        Some("decline")
    );
    let movie = portal.ask(&fx.st, &other, "movie", 999001, &[], None).await;
    assert_eq!(
        portal.mine(&other, movie).await.gate.as_deref(),
        Some("decline")
    );
    let repeat = portal.ask(&fx.st, &token, "movie", 999001, &[], None).await;
    assert_eq!(
        portal.mine(&token, repeat).await.gate.as_deref(),
        Some("decline")
    );
    let overlap = portal.ask(&fx.st, &other, "show", 1396, &[2], None).await;
    assert_eq!(
        portal.mine(&other, overlap).await.gate.as_deref(),
        Some("decline")
    );
    let guard = json!({"revision":2,"confirm":true});
    let release = format!("{id}/history/502/release");
    let released = post(app, &release, &guard, StatusCode::OK).await;
    assert_eq!(released["lastRevision"], 3);
    post(app, &release, &guard, StatusCode::CONFLICT).await;
    let next = portal.ask(&fx.st, &token, "show", 1396, &[3], None).await;
    assert_eq!(
        portal.mine(&token, next).await.gate.as_deref(),
        Some("approve")
    );
    let rollback = format!("{id}/rollback");
    post(app, &rollback, &guard, StatusCode::CONFLICT).await;
    let restored = post(
        app,
        &rollback,
        &json!({"revision":3,"confirm":true}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(restored["revertedRevision"], 4);
    assert_eq!(
        get_ok(app, "/api/v1/requests/policies").await["enabled"],
        false
    );
    assert_eq!(
        portal.mine(&token, held).await.gate.as_deref(),
        Some("decline")
    );
    assert!(
        rs::face_session(&portal.face, &token)
            .await
            .unwrap()
            .is_some()
    );
    post(app, "apply", &apply, StatusCode::CONFLICT).await;
    // The older worker cannot decode a reservation decision, even after rollback.
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0130_library_file_changes.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0129_library_replacements.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0128_scheduled_search.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0127_request_watchlists.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0126_request_issues.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0125_request_availability.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0124_viewer_withdrawals.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    let err = sqlx::raw_sql(include_str!("../../rollback/0123_seerr_migration.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    assert!(err.to_string().contains("Restore the backup"), "{err}");
    drop(conn);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn seerr_migration_rechecks_the_snapshot_and_preserves_later_edits() {
    let Some(fx) = monitoring::setup("seerr_migration_guard").await else {
        return;
    };
    let pool = &fx.t.pool;
    face_data(pool).await;
    let app = &fx.app;
    let apply = prepared(app).await;
    sqlx::query("UPDATE requests SET status='available' WHERE seerr_id=501")
        .execute(pool)
        .await
        .unwrap();
    post(app, "apply", &apply, StatusCode::CONFLICT).await;
    no_effects(pool).await;
    sqlx::query("UPDATE requests SET status='pending' WHERE seerr_id=501")
        .execute(pool)
        .await
        .unwrap();
    let apply = prepared(app).await;
    sqlx::query(
        "ALTER TABLE seerr_transfer_history ADD CONSTRAINT fixture_stop CHECK(request_id<>502)",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, _, _) = call(
        app,
        "POST",
        &format!("{ROOT}/apply"),
        &OWNER,
        Some(&apply.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        get_ok(app, "/api/v1/requests/policies").await["revision"],
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM seerr_transfers")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    sqlx::query("ALTER TABLE seerr_transfer_history DROP CONSTRAINT fixture_stop")
        .execute(pool)
        .await
        .unwrap();
    let mut staged = export();
    staged["enable"] = json!(false);
    let view = post(app, "preview", &staged, StatusCode::OK).await;
    let request = json!({"input":staged,"revision":view["revision"],"confirm":true,
        "acknowledge":view["plan"]["warnings"],"previewHash":view["previewHash"]});
    let receipt = post(app, "apply", &request, StatusCode::OK).await;
    let id = receipt["id"].as_i64().unwrap();
    let current = get_ok(app, "/api/v1/requests/policies").await;
    assert_eq!(current["enabled"], false);
    let mut next = json!({"revision":2,"enabled":true,"confirm":true,"policy":current["policy"]});
    next["policy"]["defaults"]["movies"] = json!("deny");
    assert_eq!(
        call(
            app,
            "PUT",
            "/api/v1/requests/policies",
            &OWNER,
            Some(&next.to_string())
        )
        .await
        .0,
        StatusCode::OK
    );
    post(
        app,
        &format!("{id}/rollback"),
        &json!({"confirm":true,"revision":3}),
        StatusCode::CONFLICT,
    )
    .await;
    post(
        app,
        &format!("{id}/history/501/release"),
        &json!({"confirm":true,"revision":3}),
        StatusCode::OK,
    )
    .await;
    post(
        app,
        &format!("{id}/rollback"),
        &json!({"confirm":true,"revision":4}),
        StatusCode::CONFLICT,
    )
    .await;
    let latest = get_ok(app, "/api/v1/requests/policies").await;
    assert_eq!(latest["revision"], 4);
    assert_eq!(latest["policy"]["defaults"]["movies"], "deny");
    let retire = format!("{id}/retire");
    post(
        app,
        &retire,
        &json!({"revision":3,"confirm":true}),
        StatusCode::CONFLICT,
    )
    .await;
    let closed = post(
        app,
        &retire,
        &json!({"revision":4,"confirm":true}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(closed["keptPolicy"], true);
    let after = get_ok(app, "/api/v1/requests/policies").await;
    assert_eq!(after["revision"], 5);
    assert_eq!(after["policy"], latest["policy"]);
    let mut fresh = export();
    fresh["export"]["replace"] = json!([1000001, 1000007, 1000009]);
    let proposal = post(app, "preview", &fresh, StatusCode::OK).await;
    assert_eq!(proposal["plan"]["blockers"], json!([]));
    no_effects(pool).await;
}

#[tokio::test]
async fn seerr_migration_binds_unmatched_work_and_requires_resolution() {
    let Some(fx) = monitoring::setup("seerr_migration_unmatched").await else {
        return;
    };
    let pool = &fx.t.pool;
    face_data(pool).await;
    sqlx::query("UPDATE requests SET requested_by_id=NULL,status='declined' WHERE seerr_id=501")
        .execute(pool)
        .await
        .unwrap();
    let input = export();
    let plan = post(&fx.app, "preview", &input, StatusCode::OK).await;
    assert_eq!(plan["unmatchedHistory"], 1);
    assert_eq!(plan["plan"]["blockers"], json!([]));
    let confirm = json!({"input":input,"revision":plan["revision"],"previewHash":plan["previewHash"],"confirm":true,"acknowledge":plan["plan"]["warnings"]});
    sqlx::query("UPDATE requests SET status='removed' WHERE seerr_id=501")
        .execute(pool)
        .await
        .unwrap();
    post(&fx.app, "apply", &confirm, StatusCode::CONFLICT).await;
    sqlx::query("UPDATE requests SET status='pending' WHERE seerr_id=501")
        .execute(pool)
        .await
        .unwrap();
    let fresh = post(&fx.app, "preview", &input, StatusCode::OK).await;
    assert_eq!(fresh["unmatchedInFlight"], json!([501]));
    assert_eq!(
        fresh["plan"]["blockers"],
        json!(["finishUnmatchedRequests"])
    );
    no_effects(pool).await;
}
