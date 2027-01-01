//! A disposable mirrored site and an isolated viewer role. A transfer never
//! writes to the old site or turns a historical request into a new job.
use super::super::{Area, Grant, Journal, SEERR, face_data, granted, routes, state_on};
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
        "1/open",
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
    // The receipt names the title and the person, as far as they are known here.
    sqlx::query("INSERT INTO request_media(kind,tmdb_id,title,year) SELECT kind,tmdb_id,'Asked Title',2020 FROM seerr_transfer_history WHERE request_id=502 ON CONFLICT (kind,tmdb_id) DO UPDATE SET title=excluded.title,year=excluded.year")
        .execute(pool)
        .await
        .unwrap();
    let named = get_ok(app, &format!("{ROOT}/{id}/history?after=501")).await;
    assert_eq!(named[0]["title"], "Asked Title (2020)", "{named}");
    let person: String = sqlx::query_scalar(
        "SELECT display_name FROM seerr_users WHERE site='plex' AND seerr_user_id=$1",
    )
    .bind(named[0]["seerrUserId"].as_i64().unwrap())
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(named[0]["person"], person);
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
    sqlx::raw_sql(crate::rollbacks::back_to(123))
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

/// A connected Seerr as the guide reads it: two pages of accounts and the settings that say what
/// a new account may do. The settings answer also holds its key and an address, as the real one.
fn connected(recorded: &Recorded, accounts: &[Value], total: usize) {
    recorded.answer(
        Method::Get,
        &format!("{SEERR}/api/v1/settings/main"),
        200,
        r#"{"apiKey":"the-seerr-key","applicationUrl":"https://requests.example.org",
            "defaultPermissions":288,"defaultQuotas":{"movie":{},"tv":{"quotaLimit":4,"quotaDays":7}}}"#,
    );
    for skip in [0, 2] {
        recorded.answer(
            Method::Get,
            &format!("{SEERR}/api/v1/user?take=100&skip={skip}&sort=created"),
            200,
            &json!({"pageInfo":{"pages":1,"results":total},
                "results":accounts.iter().skip(skip).take(2).collect::<Vec<_>>()})
            .to_string(),
        );
    }
}

fn accounts() -> Vec<Value> {
    vec![
        json!({"id":1,"plexId":1000001,"permissions":2,"email":"owner@example.org","movieQuotaLimit":null}),
        json!({"id":7,"plexId":"1000007","permissions":1048864,"email":"friend@example.org",
            "movieQuotaLimit":3,"movieQuotaDays":30,
            "settings":{"notificationTypes":{"email":0,"webpush":4},"watchlistSyncMovies":true}}),
        json!({"id":9,"permissions":288,"email":"local@example.org","settings":null}),
    ]
}

#[tokio::test]
async fn a_connected_seerr_is_read_as_the_preview_takes_it() {
    let Some(t) = TestDb::new("seerr_migration_source").await else {
        return;
    };
    face_data(&t.pool).await;
    let recorded = Recorded::new();
    connected(&recorded, &accounts(), 3);
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[("SEERR_API_KEY", "test-key")],
        recorded.clone(),
    );
    let (part, _) = granted(&st, "settings", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(st);
    let path = format!("{ROOT}/source");
    let (status, _, _) = call(&app, "GET", &path, &[("authorization", &part)], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(recorded.calls_sent().is_empty());

    let (status, _, read) = call(&app, "GET", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(
        read["export"],
        json!({"version":1,"defaultPermissions":288,
            "defaultQuotas":{"movie":{"quotaLimit":0,"quotaDays":0},"tv":{"quotaLimit":4,"quotaDays":7}},
            "users":[
                {"id":1,"plexId":1000001,"permissions":2,"movieQuotaLimit":null,"movieQuotaDays":null,
                 "tvQuotaLimit":null,"tvQuotaDays":null,"blocked":false,"notifications":false,"watchlist":false},
                {"id":7,"plexId":1000007,"permissions":1048864,"movieQuotaLimit":3,"movieQuotaDays":30,
                 "tvQuotaLimit":null,"tvQuotaDays":null,"blocked":false,"notifications":true,"watchlist":true},
                {"id":9,"plexId":null,"permissions":288,"movieQuotaLimit":null,"movieQuotaDays":null,
                 "tvQuotaLimit":null,"tvQuotaDays":null,"blocked":false,"notifications":false,"watchlist":false}],
            "bridge":null,"approveAdmins":false,"useDefaults":false,"replace":[]})
    );
    assert!(
        read["people"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["user"] == 7),
        "{read}"
    );
    assert_eq!(read["requests"]["total"], 3, "{read}");
    assert_eq!(read["requests"]["open"], 3, "{read}");
    for kept_out in ["the-seerr-key", "example.org"] {
        assert!(!read.to_string().contains(kept_out), "{kept_out}");
    }
    assert!(
        recorded
            .calls_sent()
            .iter()
            .all(|r| r.method == Method::Get)
    );

    // The preview takes it as it is.
    let plan = post(
        &app,
        "preview",
        &json!({"export":read["export"],"enable":true}),
        StatusCode::OK,
    )
    .await;
    let friend = &plan["plan"]["members"][1];
    assert_eq!(friend["account"], "1000007", "{plan}");
    assert_eq!(friend["included"], true, "{plan}");
    assert_eq!(
        friend["proposed"]["movieQuota"],
        json!({"limit":3,"days":30})
    );
}

/// An account that cannot be read, or one missing from the list, fails the read: the guide
/// never offers to take over a household with someone left out.
#[tokio::test]
async fn a_seerr_read_in_part_is_not_read_at_all() {
    let Some(t) = TestDb::new("seerr_migration_source_part").await else {
        return;
    };
    let path = format!("{ROOT}/source");
    let mut unreadable = accounts();
    unreadable[2] = json!({"id":9,"permissions":"many"});
    for (rows, total) in [(unreadable, 3), (accounts(), 4)] {
        let recorded = Recorded::new();
        connected(&recorded, &rows, total);
        recorded.answer(
            Method::Get,
            &format!("{SEERR}/api/v1/user?take=100&skip=3&sort=created"),
            200,
            &json!({"pageInfo":{"results":total},"results":[]}).to_string(),
        );
        let st = state_on(
            &t.pool,
            Journal::new(),
            &[("SEERR_API_KEY", "test-key")],
            recorded,
        );
        let (status, _, said) = call(&routes::router(st), "GET", &path, &OWNER, None).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{said}");
    }
    // Without a connected Seerr there is nothing to read.
    let st = state_on(&t.pool, Journal::new(), &[], Recorded::new());
    let (status, _, said) = call(&routes::router(st), "GET", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{said}");
}

/// Singularr's own show library follows the first season of the show someone asked Seerr for.
async fn follow_one_season(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,season,monitored,set_by)
         SELECT id,'show',1396,1,true,'user:owner@example.com' FROM defined_libraries
         WHERE NOT archived AND definition->>'kind'='show' AND definition->'choices'->>'mode'='native'
         ORDER BY id LIMIT 1",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A request Seerr had not filled goes on as Singularr's own where a library follows it: for the
/// same person, dated as it was, with no search, no download and no word to anyone. The others
/// stay history and can be asked again. The way back leaves them with Seerr.
#[tokio::test]
async fn open_requests_go_on_as_singularrs_own() {
    let Some(fx) = monitoring::setup("seerr_migration_open").await else {
        return;
    };
    let pool = &fx.t.pool;
    face_data(pool).await;
    follow_one_season(pool).await;
    let app = &fx.app;
    let plan = post(app, "preview", &export(), StatusCode::OK).await;
    assert_eq!(
        (&plan["inFlight"], &plan["canGoOn"]),
        (&json!(3), &json!(1))
    );
    let receipt = post(app, "apply", &prepared(app).await, StatusCode::OK).await;
    let open = format!("{}/open", receipt["id"]);
    let guard = json!({"revision":2,"confirm":true});
    // Seerr still takes requests: these are its own.
    post(app, &open, &guard, StatusCode::CONFLICT).await;
    no_effects(pool).await;

    let portal = Portal::open(&fx.t).await;
    sqlx::query("UPDATE request_portal_policy SET singularr_only=true,revision=revision+1")
        .execute(pool)
        .await
        .unwrap();
    let friend = portal.viewer(pool, 1000007, "First", false).await;
    let other = portal.viewer(pool, 1000009, "Second", false).await;
    assert_eq!(
        get_ok(app, "/api/v1/requests/cutover").await["impact"]["importedOpen"],
        3
    );
    let moved = post(app, &open, &guard, StatusCode::OK).await;
    assert_eq!((&moved["moved"], &moved["left"]), (&json!(1), &json!(2)));
    assert_eq!(moved["transfer"]["lastRevision"], 3);
    let made: (i64, i64, Vec<i32>, String, bool, bool) = sqlx::query_as(
        "SELECT i.id,i.plex_account_id,n.seasons,n.state,n.search_asked_at IS NULL,
            i.created_at=(SELECT requested_at FROM requests WHERE seerr_id=502)
         FROM request_intents i JOIN native_requests n ON n.intent_id=i.id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        made,
        (made.0, 1000007, vec![1], "approved".into(), true, true)
    );
    assert_eq!(portal.reads(&friend, made.0).await.0, "approved");
    for table in ["request_updates", "acts"] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    // Nothing moves twice, and what stayed behind holds nobody's title.
    let now = json!({"revision":3,"confirm":true});
    post(app, &open, &now, StatusCode::CONFLICT).await;
    assert_eq!(
        get_ok(app, "/api/v1/requests/cutover").await["impact"]["importedOpen"],
        0
    );
    let again = portal.ask(&fx.st, &other, "movie", 999001, &[], None).await;
    assert_eq!(
        portal.mine(&other, again).await.gate.as_deref(),
        Some("approve")
    );

    // The request site cannot use the same door: its role has no right on the transfer.
    let mut tx = portal.face.begin().await.unwrap();
    sqlx::query("SELECT set_config('singularr.seerr_transfer','open',true)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let refused = sqlx::query("INSERT INTO request_intents(kind,tmdb_id) VALUES('movie',603)")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("session"), "{refused}");
    drop(tx);

    // A rule changed since stays when the owner says so; without that word nothing is given back.
    let rules = get_ok(app, "/api/v1/requests/policies").await;
    let mut policy = rules["policy"].clone();
    policy["defaults"]["seasonsPerShow"] = json!(7);
    let change = json!({"revision":3,"enabled":true,"policy":policy,"confirm":true});
    let (status, _, answer) = call(
        app,
        "PUT",
        "/api/v1/requests/policies",
        &OWNER,
        Some(&change.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let back = format!("{}/rollback", receipt["id"]);
    post(
        app,
        &back,
        &json!({"revision":4,"confirm":true}),
        StatusCode::CONFLICT,
    )
    .await;
    let kept = json!({"revision":4,"confirm":true,"keepRules":true});
    assert_eq!(
        post(app, &back, &kept, StatusCode::OK).await["keptPolicy"],
        true
    );
    assert_eq!(
        get_ok(app, "/api/v1/requests/policies").await["policy"]["defaults"]["seasonsPerShow"],
        7
    );
    assert_eq!(portal.reads(&friend, made.0).await.0, "declined");
    let told: i64 =
        sqlx::query_scalar("SELECT count(*) FROM request_updates u WHERE u.intent_id=$1")
            .bind(made.0)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(told, 0);
    portal.close(fx.t).await;
}

/// Where everyone on the Plex server gets in, nobody has access of their own until they sign in.
/// Their open requests wait for them under the access that sign-in gives.
#[tokio::test]
async fn open_requests_wait_for_people_the_plex_server_lets_in() {
    let Some(fx) = monitoring::setup("seerr_migration_open_shared").await else {
        return;
    };
    let pool = &fx.t.pool;
    face_data(pool).await;
    follow_one_season(pool).await;
    let app = &fx.app;
    let receipt = post(app, "apply", &prepared(app).await, StatusCode::OK).await;
    sqlx::query(
        "UPDATE request_portal_policy SET singularr_only=true,plex_server='plex-a',
            plex_machine='one-machine',plex_revision=1,revision=revision+1",
    )
    .execute(pool)
    .await
    .unwrap();
    let moved = post(
        app,
        &format!("{}/open", receipt["id"]),
        &json!({"revision":2,"confirm":true}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(moved["moved"], 1, "{moved}");
    let bound: bool = sqlx::query_scalar(
        "SELECT i.viewer_generation=-p.revision AND i.portal_revision=p.revision
         FROM request_intents i CROSS JOIN request_portal_policy p",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(bound);
}
