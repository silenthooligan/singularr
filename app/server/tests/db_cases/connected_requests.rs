use super::*;
use crate::viewer_access::{ask_show, sign_viewer};
use serde_json::{Value, json};
use singularr::core::outbox::{self, Outbox};
use singularr::requests::{connected::Delivery, intents};

const RECENT: &str = "/request?take=2&skip=0&sort=added&filter=all&requestedBy=7";
const ONE: &str = "/api/v1/request/119";
const POST: &str = "/api/v1/request";

fn page(items: &[Value]) -> String {
    json!({"pageInfo":{"page":1,"pageSize":2,"pages":items.len().div_ceil(2),"results":items.len()},"results":items}).to_string()
}

fn client(t: &TestDb, out: &Arc<Recorded>) -> AppState {
    configured_client(t, out, None)
}

fn configured_client(t: &TestDb, out: &Arc<Recorded>, fixed: Option<&str>) -> AppState {
    out.answer(
        Method::Get,
        "/api/v1/user/7",
        200,
        r#"{"id":7,"plexId":1000007}"#,
    );
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration("seerr", SEERR, singularr::engines::seerr::calls())
        .unwrap();
    let mut config = vec![("SEERR_API_KEY", "test-key")];
    if let Some(mode) = fixed {
        config.push(("SEERR_ACCESS", mode));
    }
    state_over(
        &t.pool,
        Journal::new(),
        &config,
        &Outbound::with_transport(allow, out.clone()),
    )
}

async fn owner_lease(t: &TestDb) -> singularr::lifecycle::plex_runtime::Lease {
    use sqlx::ConnectOptions;
    let url = t.pool.connect_options().to_url_lossy();
    let config = Config::from(&BTreeMap::from([("DATABASE_URL", url.as_str())])).unwrap();
    singularr::lifecycle::plex_runtime::Lease::acquire(&config, 0)
        .await
        .unwrap()
}

async fn begin_run(t: &TestDb, st: &AppState) -> singularr::lifecycle::plex_runtime::Lease {
    let mut lease = owner_lease(t).await;
    lease
        .start_requests(&st.engines, true, &st.config.request_rules)
        .await
        .unwrap();
    lease
}

async fn access(t: &TestDb, st: &AppState) {
    sqlx::query(
        "INSERT INTO integration_access(integration,action,access,saved_by)
                 VALUES ('seerr','request','act','user:owner@example.com')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    st.engines.access.load(&t.pool).await.unwrap();
    drop(begin_run(t, st).await);
    assert!(st.engines.access.allows("seerr", "request"));
}

fn writes(out: &Recorded) -> usize {
    out.calls_sent()
        .iter()
        .filter(|c| c.method != Method::Get)
        .count()
}

fn create(st: &AppState) -> (Delivery, Outbox) {
    let delivery = Delivery::new(&st.pool, &st.engines, true);
    let outbox = singularr::lifecycle::jobs::outbox(&st.pool, &st.journal, &st.engines, true);
    (delivery, outbox)
}

async fn act_for(pool: &PgPool, id: i64) -> i64 {
    sqlx::query_scalar("SELECT id FROM acts WHERE kind='request-site' AND subject_id=$1")
        .bind(id.to_string())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn state_of(pool: &PgPool, id: i64) -> String {
    outbox::act(pool, id).await.unwrap().unwrap().state
}

async fn receipt(pool: &PgPool, id: i64) -> Value {
    let page = intents::list(pool, Some("shadow"), None, None)
        .await
        .unwrap();
    let row = page.items.iter().find(|r| r.id == id).unwrap();
    let value = row.outcome.clone().unwrap();
    assert!(value.get("_delivery").is_none());
    value
}

fn show(number: i64) -> Value {
    json!({"id":number,"createdAt":chrono::Utc::now(),"type":"tv","is4k":false,
        "requestedBy":{"id":7},"media":{"tmdbId":1402,"mediaType":"tv"},"status":2,
        "seasons":[{"seasonNumber":2,"status":3},{"seasonNumber":1,"status":2}]})
}

async fn pending_series(t: &TestDb, face: &PgPool) -> (Arc<Recorded>, Outbox, i64, i64) {
    let cookie = sign_viewer(face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(t, &out);
    access(t, &st).await;
    let (delivery, queue) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let id = ask_show(face, &cookie, &[1, 2], None).await;
    for expected in [1, 0] {
        assert_eq!(
            delivery
                .process(&st.journal, &request_rules())
                .await
                .unwrap()
                .recorded,
            expected
        );
    }
    let act = act_for(&t.pool, id).await;
    let queued = outbox::act(&t.pool, act).await.unwrap().unwrap();
    assert_eq!(queued.request, json!({"intent":id}));
    assert_eq!(queued.state, "pending");
    assert_eq!(receipt(&t.pool, id).await["connected"]["state"], "pending");
    assert_eq!(writes(&out), 0);
    (out, queue, id, act)
}

// A downgrade commits each change. Test its guard on a separate database so
// the running worker always sees the current intent and withdrawal columns.
async fn downgrade_to_grants(conn: &mut sqlx::PgConnection) {
    sqlx::raw_sql(crate::rollbacks::back_to(110))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../rollback/0110_movie_rule_observations.sql"
    ))
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0109_viewer_artwork.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
}

#[tokio::test]
async fn cutover_checks_the_active_worker_and_current_grant_without_contacting_seerr() {
    let Some(t) = TestDb::new("cutover_forwarding").await else {
        return;
    };
    let out = Recorded::new();
    let st = client(&t, &out);
    let app = routes::router(st.clone());
    let path = "/api/v1/requests/cutover";
    assert_eq!(get_ok(&app, path).await["forwardingPermitted"], false);
    access(&t, &st).await;
    assert_eq!(get_ok(&app, path).await["forwardingPermitted"], true);
    sqlx::query("DELETE FROM integration_access WHERE integration='seerr' AND action='request'")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(get_ok(&app, path).await["forwardingPermitted"], false);
    assert!(out.calls_sent().is_empty());
}

#[tokio::test]
async fn outstanding_connected_requests_protect_their_admission_history() {
    let Some(t) = TestDb::new("connected_guard").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let (out, _queue, _, _) = pending_series(&t, &face).await;
    let mut conn = t.pool.acquire().await.unwrap();
    downgrade_to_grants(&mut conn).await;
    let err = sqlx::raw_sql(include_str!("../../rollback/0108_request_grants.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(
        err.to_string()
            .contains("Settle outstanding connected requests")
    );
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_lost_reply_survives_a_restart_with_a_single_post() {
    let Some(t) = TestDb::new("connected_restart").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let (out, queue, id, act) = pending_series(&t, &face).await;
    out.fail_once(Method::Post, POST, "interrupted");
    queue.send(act).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "unknown");
    assert_eq!(writes(&out), 1);
    let restarted = client(&t, &out);
    restarted.engines.access.load(&t.pool).await.unwrap();
    drop(begin_run(&t, &restarted).await);
    let (_, queue) = create(&restarted);
    queue.send(act).await.unwrap();
    queue.confirm(act, 1, 1).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "unknown");
    let row = show(119);
    out.answer(Method::Get, RECENT, 200, &page(&[show(120), row.clone()]));
    queue.confirm(act, 1, 2).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "unknown");
    out.answer(Method::Get, RECENT, 200, &page(std::slice::from_ref(&row)));
    out.answer(Method::Get, ONE, 200, &row.to_string());
    queue.confirm(act, 1, 3).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "confirmed");
    let final_result = receipt(&t.pool, id).await;
    assert_eq!(
        final_result["connected"]["receipt"]["seasons"],
        json!({"1":2,"2":3})
    );
    assert_eq!(final_result["connected"]["receipt"]["number"], 119);
    let mut conn = t.pool.acquire().await.unwrap();
    downgrade_to_grants(&mut conn).await;
    sqlx::raw_sql(include_str!("../../rollback/0108_request_grants.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0107_viewer_receipts.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    let err = sqlx::raw_sql(include_str!("../../rollback/0106_request_admission.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(err.to_string().contains("Cannot discard admission history"));
    assert_eq!(writes(&out), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_known_number_needs_an_exact_receipt_and_never_falls_back_to_another_number() {
    let Some(t) = TestDb::new("connected_number").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, queue) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let id = ask_show(&face, &cookie, &[1, 2], None).await;
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let act = act_for(&t.pool, id).await;
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    queue.send(act).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "sent");
    let mut wrong = show(119);
    wrong["requestedBy"]["id"] = json!(9);
    out.answer(Method::Get, ONE, 200, &wrong.to_string());
    out.answer(Method::Get, RECENT, 200, &page(&[show(120)]));
    queue.confirm(act, 1, 1).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "sent");
    assert_eq!(receipt(&t.pool, id).await["sent"], false);
    out.answer(Method::Get, ONE, 200, &show(119).to_string());
    queue.confirm(act, 1, 2).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "confirmed");
    assert_eq!(receipt(&t.pool, id).await["sent"], true);
    assert_eq!(
        out.calls_sent()
            .iter()
            .filter(|r| r.url.ends_with(RECENT))
            .count(),
        1
    );
    assert_eq!(writes(&out), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn one_episode_trimmed_requests_and_old_shadow_rows_stay_unsent() {
    let Some(t) = TestDb::new("connected_shadow").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    let (delivery, _) = create(&st);
    ask_show(&face, &cookie, &[1], None).await;
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    assert!(out.calls_sent().is_empty());
    access(&t, &st).await;
    ask_show(&face, &cookie, &[2], Some(3)).await;
    let trimmed = ask_show(&face, &cookie, &[1, 2, 3], None).await;
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let mut rules = request_rules();
    rules.season_gate = true;
    rules.max_seasons = 1;
    delivery.process(&st.journal, &rules).await.unwrap();
    assert_eq!(receipt(&t.pool, trimmed).await["gate"]["result"], "trim");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM acts WHERE kind='request-site'")
            .fetch_one(&t.pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn pending_work_loses_access_on_a_revoke_or_mapping_change() {
    for (tag, statement) in [
        (
            "connected_superseded",
            "UPDATE request_worker SET run_id='another-owner-run'",
        ),
        (
            "connected_revoke",
            "UPDATE integration_access SET access='read' WHERE integration='seerr' AND action='request'",
        ),
        (
            "connected_regranted",
            "UPDATE integration_access SET saved_at=clock_timestamp() WHERE integration='seerr' AND action='request'",
        ),
        (
            "connected_restored",
            "INSERT INTO request_viewer_grants(plex_account_id,display_name,allowed,generation)
             VALUES(1000007,'Allowed Again',true,1)",
        ),
        (
            "connected_changed",
            "UPDATE seerr_users SET seerr_user_id=77 WHERE seerr_user_id=7",
        ),
        (
            "connected_ambiguous",
            "INSERT INTO seerr_users(site,seerr_user_id,display_name,plex_id,user_type,is_owner) VALUES ('plex',77,'Other Account',1000007,1,false)",
        ),
        (
            "connected_declined",
            "UPDATE request_intents SET owner_declined=true",
        ),
        (
            "connected_scope",
            "UPDATE request_intents SET seasons=ARRAY[1,2]",
        ),
    ] {
        let Some(t) = TestDb::new(tag).await else {
            return;
        };
        face_data(&t.pool).await;
        let (role, face) = face_role(&t).await;
        let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
        let out = Recorded::new();
        let st = client(&t, &out);
        access(&t, &st).await;
        let (delivery, queue) = create(&st);
        out.answer(Method::Get, RECENT, 200, &page(&[]));
        let id = ask_show(&face, &cookie, &[1], None).await;
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
        let act = act_for(&t.pool, id).await;
        sqlx::query(statement).execute(&t.pool).await.unwrap();
        queue.send(act).await.unwrap();
        assert_eq!(state_of(&t.pool, act).await, "failed");
        assert_eq!(writes(&out), 0);
        drop_role(t, &role, face).await;
    }
}

#[tokio::test]
async fn a_repeated_movie_waits_for_the_first_receipt_even_before_sync() {
    let Some(t) = TestDb::new("connected_repeat").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, queue) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    out.answer(
        Method::Get,
        ONE,
        200,
        &json!({"id":119,"type":"movie","is4k":false,
        "requestedBy":{"id":7},"media":{"tmdbId":603,"mediaType":"movie"},"status":1})
        .to_string(),
    );
    let movie = singularr::requests::store::IntentWrite {
        kind: "movie",
        tmdb_id: 603,
        seasons: &[],
        episode_number: None,
        episode_tmdb_id: None,
        episode_tvdb_id: None,
        title: Some("Example movie"),
        year: None,
    };
    for step in 0..3 {
        singularr::requests::store::insert_intent(&face, &cookie, &movie)
            .await
            .unwrap();
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
        let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM acts WHERE kind='request-site'")
            .fetch_all(&t.pool)
            .await
            .unwrap();
        assert_eq!(ids.len(), 1);
        if step == 1 {
            queue.send(ids[0]).await.unwrap();
            queue.confirm(ids[0], 1, 1).await.unwrap();
            assert_eq!(state_of(&t.pool, ids[0]).await, "confirmed");
        }
    }
    sqlx::query(
        "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
        media_status,status,requested_by,requested_by_id,requested_at,seasons)
        VALUES ('plex',119,'movie',603,false,'completed','deleted','removed',
            'Viewer',7,now(),'{}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    singularr::requests::store::insert_intent(&face, &cookie, &movie)
        .await
        .unwrap();
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind='request-site'")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    assert_eq!(writes(&out), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_fresh_sign_in_never_authorizes_a_request_from_before_readmission() {
    use singularr::requests::store::set_portal_viewer;
    let Some(t) = TestDb::new("connected_readmission").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let old = ask_show(&face, &cookie, &[1], None).await;
    for allowed in [false, true] {
        set_portal_viewer(&t.pool, 1_000_007, "Viewer", allowed)
            .await
            .unwrap();
    }
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, _) = create(&st);
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    assert!(receipt(&t.pool, old).await.get("connected").is_none());
    assert!(out.calls_sent().is_empty());
    let fresh = sign_viewer(&face, 1_000_007).await.unwrap();
    let new = ask_show(&face, &fresh, &[1], None).await;
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    assert_eq!(receipt(&t.pool, new).await["connected"]["state"], "pending");
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_new_season_counts_an_unsynced_confirmation_and_a_late_site_update() {
    let Some(t) = TestDb::new("connected_limit").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, queue) = create(&st);
    let mut rules = request_rules();
    rules.season_gate = true;
    rules.max_seasons = 1;
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let app = routes::router(st.clone());
    let report = "/api/v1/requests/cutover";
    let baseline = get_ok(&app, report).await["impact"]["mirroredOpen"]
        .as_i64()
        .unwrap();
    // Two seasons that are there were asked for. The show has more, and the request is not open.
    sqlx::query(
        "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
                    media_status,status,requested_by,requested_by_id,requested_at,seasons)
                 VALUES ('plex',118,'show',1403,false,'completed','partially_available','available',
                    'Viewer',7,now(),'{1,2}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        get_ok(&app, report).await["impact"]["mirroredOpen"],
        baseline
    );
    let first = ask_show(&face, &cookie, &[1], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    let act = act_for(&t.pool, first).await;
    assert_eq!(get_ok(&app, report).await["impact"]["unconfirmed"], 1);
    let mut row = show(119);
    row["seasons"] = json!([{"seasonNumber":1,"status":2}]);
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    out.answer(Method::Get, ONE, 200, &row.to_string());
    queue.send(act).await.unwrap();
    queue.confirm(act, 1, 1).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "confirmed");

    let summary = get_ok(&app, report).await;
    assert_eq!(summary["impact"]["awaitingSync"], 1);
    assert_eq!(summary["impact"]["unconfirmed"], 0);
    assert_eq!(summary["impact"]["mirroredOpen"], baseline);
    out.answer(Method::Get, RECENT, 200, &page(&[row]));
    let over = ask_show(&face, &cookie, &[2], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    assert!(receipt(&t.pool, over).await.get("connected").is_none());
    sqlx::query(
        "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
                    media_status,status,requested_by,requested_by_id,requested_at,seasons)
                 VALUES ('plex',119,'show',1402,false,'declined','unknown','declined',
                    'Viewer',7,now(),'{1}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let synced = get_ok(&app, report).await;
    assert_eq!(synced["impact"]["awaitingSync"], 0);
    assert_eq!(synced["impact"]["mirroredOpen"], baseline);
    sqlx::query("UPDATE requests SET request_status='approved',seasons='{}' WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    let partial = ask_show(&face, &cookie, &[2], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    assert!(receipt(&t.pool, partial).await.get("connected").is_none());
    sqlx::query("UPDATE requests SET request_status='declined',seasons='{1}' WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    let next = ask_show(&face, &cookie, &[2], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    let second = act_for(&t.pool, next).await;
    sqlx::query("UPDATE requests SET request_status='pending' WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    queue.send(second).await.unwrap();
    assert_eq!(state_of(&t.pool, second).await, "failed");
    sqlx::query(
        "UPDATE requests SET request_status='completed',media_status='deleted',
                     status='removed' WHERE seerr_id=119",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let retry = ask_show(&face, &cookie, &[1], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    let outcome = receipt(&t.pool, retry).await;
    assert_eq!(outcome["gate"]["held"], json!([]));
    assert_eq!(outcome["connected"]["state"], "pending");
    assert_eq!(writes(&out), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_removed_link_and_a_replacement_site_cannot_reuse_an_earlier_request() {
    for (tag, replaced) in [("connected_relinked", false), ("connected_replaced", true)] {
        let Some(t) = TestDb::new(tag).await else {
            return;
        };
        face_data(&t.pool).await;
        let (role, face) = face_role(&t).await;
        let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
        let out = Recorded::new();
        let st = client(&t, &out);
        access(&t, &st).await;
        let (delivery, queue) = create(&st);
        out.answer(Method::Get, RECENT, 200, &page(&[]));
        let id = ask_show(&face, &cookie, &[1], None).await;
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
        let act = act_for(&t.pool, id).await;
        if replaced {
            out.answer(
                Method::Get,
                "/api/v1/user/7",
                200,
                r#"{"id":7,"plexId":"1000009"}"#,
            );
        } else {
            sqlx::raw_sql(
                "DELETE FROM seerr_users WHERE seerr_user_id=7;
                INSERT INTO seerr_users(site,seerr_user_id,display_name,plex_id,user_type,is_owner)
                VALUES ('plex',7,'Viewer',1000007,1,false)",
            )
            .execute(&t.pool)
            .await
            .unwrap();
        }
        queue.send(act).await.unwrap();
        assert_eq!(state_of(&t.pool, act).await, "failed");
        assert_eq!(writes(&out), 0);
        drop_role(t, &role, face).await;
    }
}

#[tokio::test]
async fn a_mixed_receipt_reserves_the_approved_season_only() {
    for (tag, overall, sync) in [
        ("connected_mixed_yes", 2, false),
        ("connected_mixed_no", 3, false),
        ("connected_synced_yes", 2, true),
        ("connected_synced_no", 3, true),
    ] {
        let Some(t) = TestDb::new(tag).await else {
            return;
        };
        face_data(&t.pool).await;
        let (role, face) = face_role(&t).await;
        let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
        let out = Recorded::new();
        let st = client(&t, &out);
        access(&t, &st).await;
        let (delivery, queue) = create(&st);
        let mut rules = request_rules();
        rules.season_gate = true;
        rules.max_seasons = 2;
        out.answer(Method::Get, RECENT, 200, &page(&[]));
        let first = ask_show(&face, &cookie, &[1, 2], None).await;
        delivery.process(&st.journal, &rules).await.unwrap();
        let act = act_for(&t.pool, first).await;
        let mut row = show(119);
        row["status"] = json!(overall);
        out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
        out.answer(Method::Get, ONE, 200, &row.to_string());
        queue.send(act).await.unwrap();
        queue.confirm(act, 1, 1).await.unwrap();
        assert_eq!(state_of(&t.pool, act).await, "confirmed");
        out.answer(Method::Get, RECENT, 200, &page(&[row]));
        if sync {
            sqlx::query(
                "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
                 media_status,status,requested_by,requested_by_id,requested_at,seasons)
                 VALUES ('plex',119,'show',1402,false,$1,'processing',$1,
                    'Viewer',7,now()-interval '1 minute','{1,2}')",
            )
            .bind(if overall == 2 { "approved" } else { "declined" })
            .execute(&t.pool)
            .await
            .unwrap();
        }
        for (scope, allowed) in [(&[1][..], false), (&[2, 3][..], false), (&[2][..], true)] {
            let next = ask_show(&face, &cookie, scope, None).await;
            delivery.process(&st.journal, &rules).await.unwrap();
            let outcome = receipt(&t.pool, next).await;
            assert_eq!(outcome["gate"]["held"], json!([1]));
            assert_eq!(outcome.get("connected").is_some(), allowed);
            if allowed {
                let act = act_for(&t.pool, next).await;
                out.answer(Method::Post, POST, 201, r#"{"id":120}"#);
                queue.send(act).await.unwrap();
                assert_eq!(state_of(&t.pool, act).await, "sent");
            }
        }
        assert_eq!(writes(&out), 2);
        drop_role(t, &role, face).await;
    }
}

#[tokio::test]
async fn inverted_ids_respect_intake_order_and_sending_can_only_recover_by_read() {
    let Some(t) = TestDb::new("connected_order").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, _) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let later = ask_show(&face, &cookie, &[2], None).await;
    let first = ask_show(&face, &cookie, &[1], None).await;
    // Swap the two real request times. Both requests follow the saved grant.
    sqlx::query(
        "UPDATE request_intents i SET created_at=j.created_at FROM request_intents j
         WHERE (i.id=$1 AND j.id=$2) OR (i.id=$2 AND j.id=$1)",
    )
    .bind(first)
    .bind(later)
    .execute(&t.pool)
    .await
    .unwrap();
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let act = act_for(&t.pool, first).await;
    assert!(receipt(&t.pool, later).await.get("connected").is_none());
    sqlx::query("UPDATE acts SET state='sending',attempts=1,sent_at=now() WHERE id=$1")
        .bind(act)
        .execute(&t.pool)
        .await
        .unwrap();
    let restarted = client(&t, &out);
    restarted.engines.access.load(&t.pool).await.unwrap();
    drop(begin_run(&t, &restarted).await);
    let (_, queue) = create(&restarted);
    queue.send(act).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "unknown");
    let mut row = show(119);
    row["seasons"] = json!([{"seasonNumber":1,"status":2}]);
    out.answer(Method::Get, RECENT, 200, &page(std::slice::from_ref(&row)));
    out.answer(Method::Get, ONE, 200, &row.to_string());
    queue.confirm(act, 1, 1).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "confirmed");
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_missing_requester_id_preserves_the_season_limit_at_intake_and_dispatch() {
    let Some(t) = TestDb::new("connected_nameless").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, queue) = create(&st);
    let mut rules = request_rules();
    rules.season_gate = true;
    rules.max_seasons = 1;
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    sqlx::query(
        "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
        media_status,status,requested_by,requested_by_id,requested_at,seasons)
        VALUES ('plex',119,'show',1402,false,'approved','processing','processing',
            'BRIGHT friend',NULL,now()-interval '1 day','{1}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let over = ask_show(&face, &cookie, &[2], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    let outcome = receipt(&t.pool, over).await;
    assert_eq!(outcome["gate"]["held"], json!([1]));
    assert!(outcome.get("connected").is_none());
    // A different numeric identity takes precedence over a matching name.
    sqlx::query("UPDATE requests SET requested_by_id=9 WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    let next = ask_show(&face, &cookie, &[2], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    let act = act_for(&t.pool, next).await;
    sqlx::query("UPDATE requests SET requested_by_id=NULL WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    queue.send(act).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "failed");
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

async fn viewer_page(face: &PgPool, cookie: &str) -> String {
    use singularr::face::html::{self, Here, Shell};
    use singularr::requests::store::{face_my_requests, face_session};
    let person = face_session(face, cookie).await.unwrap().unwrap();
    let mine = face_my_requests(face, cookie).await.unwrap();
    html::my_requests(
        &Shell {
            quality: Default::default(),
            person: &person,
            owner_url: None,
            here: Here::MyRequests,
            poster_sources: None,
        },
        &mine,
        None,
    )
}

#[tokio::test]
async fn my_requests_joins_only_the_matching_receipt_and_shows_individual_decisions() {
    let Some(t) = TestDb::new("site_receipts").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let other = sign_viewer(&face, 1_000_009).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, queue) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let id = ask_show(&face, &cookie, &[1, 2], None).await;
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let act = act_for(&t.pool, id).await;
    assert!(
        viewer_page(&face, &cookie)
            .await
            .contains("Waiting to send")
    );
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    queue.send(act).await.unwrap();
    let waiting = viewer_page(&face, &cookie).await;
    assert!(waiting.contains("Waiting for confirmation"));
    assert!(!waiting.contains("Decisions by season"));
    out.answer(Method::Get, ONE, 200, &show(119).to_string());
    queue.confirm(act, 1, 1).await.unwrap();
    let details = "Season 1 approved / Season 2 declined";
    let confirmed = viewer_page(&face, &cookie).await;
    assert!(confirmed.contains("Decisions by season") && confirmed.contains(details));
    assert!(!confirmed.contains("_delivery") && !confirmed.contains("requestedBy"));
    let theirs = viewer_page(&face, &other).await;
    assert!(!theirs.contains(details) && !theirs.contains("Example series"));

    // A title alone, or even the same number on another season set, is insufficient.
    sqlx::query(
        "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
                    media_status,status,requested_by,requested_by_id,requested_at,seasons)
                 VALUES ('plex',119,'show',1402,false,'approved','processing','processing',
                    'Viewer',7,now(),'{1}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let count = async || {
        singularr::requests::store::face_my_requests(&face, &cookie)
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.tmdb_id == Some(1402))
            .count()
    };
    assert_eq!(count().await, 2);
    sqlx::query("UPDATE requests SET seasons='{2,1}' WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(count().await, 1);
    let decision_row = |page: &str, label: &str| {
        page.split("</li>")
            .any(|row| row.contains(details) && row.contains(label))
    };
    let active = viewer_page(&face, &cookie).await;
    assert!(decision_row(&active, "Downloading"));
    for (media, status, label) in [
        ("available", "available", "Available"),
        ("deleted", "removed", "Removed"),
    ] {
        sqlx::query("UPDATE requests SET request_status='completed',media_status=$1,status=$2 WHERE seerr_id=119")
            .bind(media).bind(status).execute(&t.pool).await.unwrap();
        let synced = viewer_page(&face, &cookie).await;
        assert!(decision_row(&synced, label));
    }
    sqlx::query("UPDATE requests SET is_4k=true WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(count().await, 2);
    sqlx::query("UPDATE requests SET is_4k=false,seerr_id=120 WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(count().await, 2);
    sqlx::query("UPDATE requests SET seerr_id=119 WHERE seerr_id=120")
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE requests SET request_status='declined',status='declined' WHERE seerr_id=119",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let changed = viewer_page(&face, &cookie).await;
    assert!(changed.contains("Declined") && !changed.contains(details));
    sqlx::query("UPDATE requests SET requested_by_id=9 WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(viewer_page(&face, &cookie).await.contains(details));
    let theirs = viewer_page(&face, &other).await;
    assert!(!theirs.contains(details));
    // A second sign-in after relinking still owns the original local
    // receipt, but cannot inherit decisions from the previous account.
    sqlx::query("UPDATE seerr_users SET seerr_user_id=77 WHERE seerr_user_id=7")
        .execute(&t.pool)
        .await
        .unwrap();
    let new = sign_viewer(&face, 1_000_007).await.unwrap();
    let remapped = viewer_page(&face, &new).await;
    assert!(remapped.contains("Example series") && !remapped.contains(details));
    sqlx::raw_sql(
        "UPDATE requests SET requested_by_id=7 WHERE seerr_id=119;
        INSERT INTO seerr_users(site,seerr_user_id,display_name,plex_id,user_type,is_owner)
        VALUES ('plex',7,'New Viewer',1000012,1,false)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let reused = sign_viewer(&face, 1_000_012).await.unwrap();
    let theirs = singularr::requests::store::face_my_requests(&face, &reused)
        .await
        .unwrap();
    assert!(!theirs.iter().any(|r| r.tmdb_id == Some(1402)));
    assert_eq!(writes(&out), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_sync_while_waiting_does_not_confirm_or_transfer_the_request() {
    use singularr::requests::store::face_my_requests;
    for (tag, known) in [("receipt_waiting", true), ("receipt_interrupted", false)] {
        let Some(t) = TestDb::new(tag).await else {
            return;
        };
        face_data(&t.pool).await;
        let (role, face) = face_role(&t).await;
        let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
        let out = Recorded::new();
        let st = client(&t, &out);
        access(&t, &st).await;
        let (delivery, queue) = create(&st);
        out.answer(Method::Get, RECENT, 200, &page(&[]));
        let id = ask_show(&face, &cookie, &[1, 2], None).await;
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
        let act = act_for(&t.pool, id).await;
        if known {
            out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
        } else {
            out.fail_once(Method::Post, POST, "interrupted");
        }
        queue.send(act).await.unwrap();
        sqlx::query(
            "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
                    media_status,status,requested_by,requested_by_id,requested_at,seasons)
                 VALUES ('plex',119,'show',1402,false,'approved','processing','processing',
                    'Viewer',7,now(),'{1,2}')",
        )
        .execute(&t.pool)
        .await
        .unwrap();
        let mine = face_my_requests(&face, &cookie).await.unwrap();
        let mut matching = mine.iter().filter(|r| r.tmdb_id == Some(1402));
        let item = matching.next().unwrap();
        assert_eq!(item.id, id);
        assert_eq!(item.status, "connected_checking");
        assert!(matching.next().is_none());
        if !known {
            // A season in common does not make this the same request.
            // The identical selection on a later day stays separate too.
            sqlx::query(
                "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
                    media_status,status,requested_by,requested_by_id,requested_at,seasons)
                 VALUES ('plex',120,'show',1402,false,'approved','processing','processing',
                    'Viewer',7,now(),'{2,3}'),
                    ('plex',121,'show',1402,false,'pending','pending','pending',
                    'Viewer',7,now()+interval '1 day','{1,2}')",
            )
            .execute(&t.pool)
            .await
            .unwrap();
            let rows = face_my_requests(&face, &cookie).await.unwrap();
            let other: Vec<_> = rows
                .iter()
                .filter(|r| r.source == "seerr" && r.tmdb_id == Some(1402))
                .map(|r| r.seasons.clone())
                .collect();
            assert_eq!(other, vec![vec![1, 2], vec![2, 3]]);
        }
        sqlx::query("UPDATE seerr_users SET plex_id=1000012 WHERE seerr_user_id=7")
            .execute(&t.pool)
            .await
            .unwrap();
        let new = sign_viewer(&face, 1_000_012).await.unwrap();
        let theirs = face_my_requests(&face, &new).await.unwrap();
        assert!(!theirs.iter().any(|r| r.tmdb_id == Some(1402)));
        queue.confirm(act, 1, 1).await.unwrap();
        assert_ne!(state_of(&t.pool, act).await, "confirmed");
        assert_eq!(writes(&out), 1);
        drop_role(t, &role, face).await;
    }
}

#[tokio::test]
async fn owner_inbox_shows_one_exact_request_with_no_private_delivery_evidence() {
    let Some(t) = TestDb::new("owner_receipt").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, queue) = create(&st);
    let app = routes::router(st.clone());
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let id = ask_show(&face, &cookie, &[1, 2], None).await;
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let act = act_for(&t.pool, id).await;
    let path =
        "/api/v1/requests?view=window&q=Example%20series&person=u-7&movie_size=0&show_size=1";
    let local = format!("connected-{id}");
    let before = get_ok(&app, path).await;
    assert_eq!(before["window"]["order"], json!([local]));
    assert_eq!(before["requests"][0]["by"]["name"], "Bright Friend");
    assert_eq!(before["requests"][0]["note"], "Waiting to send");
    assert_eq!(before["requests"][0]["what"]["seasons"], json!([1, 2]));
    let people = "/api/v1/requests?view=people&person=u-7";
    assert_eq!(get_ok(&app, people).await["people"][0]["requests"], 2);
    assert_eq!(before["window"]["episodes"], json!([]));
    assert!(!before.to_string().contains("_delivery"));
    let key = singularr::core::auth::mint_key();
    sqlx::query(
        "INSERT INTO api_keys (name,prefix,sha256,scopes,created_by)
        VALUES ('Viewer read',$1,$2,ARRAY['read'],'test')",
    )
    .bind(key.prefix)
    .bind(key.sha256)
    .execute(&t.pool)
    .await
    .unwrap();
    let bearer = format!("Bearer {}", key.secret);
    let (status, _, read) = call(&app, "GET", path, &[("Authorization", &bearer)], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read["window"]["order"], json!([]));
    assert_eq!(read["requests"], json!([]));
    let auth = [("Authorization", bearer.as_str())];
    let (_, _, directory) = call(&app, "GET", people, &auth, None).await;
    assert_eq!(directory["people"][0]["requests"], 1);
    let focus_path = "/api/v1/requests?view=window&person=u-7&movie_size=0&show_size=0";
    let (denied, _, _) = call(
        &app,
        "GET",
        &format!("{focus_path}&focus={local}"),
        &auth,
        None,
    )
    .await;
    assert_eq!(denied, StatusCode::BAD_REQUEST);
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    queue.send(act).await.unwrap();
    sqlx::query(
        "INSERT INTO requests (site,seerr_id,kind,tmdb_id,is_4k,request_status,
                    media_status,status,requested_by,requested_by_id,requested_at,seasons)
                 VALUES ('plex',119,'show',1402,false,'approved','processing','processing',
                    'Bright Friend',7,now(),'{2,1}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let list = "/api/v1/requests?view=window&person=u-7&movie_size=0";
    let activity = "/api/v1/requests?view=window&connected=true";
    let only = get_ok(&app, activity).await;
    assert_eq!(only["window"]["order"], json!([local]));
    assert_eq!(only["window"]["counts"].as_array().unwrap().len(), 1);
    assert_eq!(only["window"]["counts"][0]["overall"], 1);
    assert_eq!(only["window"]["counts"][0]["kind"], "show");
    let movies = get_ok(&app, &format!("{activity}&show_size=0")).await;
    assert_eq!(movies["requests"], json!([]));
    assert_eq!(movies["window"]["order"], json!([]));
    assert_eq!(
        get_ok(&app, &format!("{activity}&q=Bright%20season&show_size=1")).await["window"]["order"],
        json!([local])
    );
    assert_eq!(
        get_ok(&app, &format!("{activity}&q=unrelated")).await["requests"],
        json!([])
    );
    let (restricted, _, _) = call(&app, "GET", activity, &auth, None).await;
    assert_eq!(restricted, StatusCode::BAD_REQUEST);
    let (invalid, _, _) = call(
        &app,
        "GET",
        &format!("{activity}&focus=r-1"),
        &[("x-auth-request-email", "owner@example.com")],
        None,
    )
    .await;
    assert_eq!(invalid, StatusCode::BAD_REQUEST);
    let pending = get_ok(&app, list).await;
    assert_eq!(pending["window"]["order"].as_array().unwrap().len(), 2);
    let checking = get_ok(&app, &format!("{path}&status=waiting")).await;
    assert_eq!(checking["requests"][0]["note"], "Waiting for confirmation");
    assert_eq!(get_ok(&app, people).await["people"][0]["requests"], 2);
    let synced: i64 = sqlx::query_scalar("SELECT id FROM requests WHERE seerr_id=119")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    for alias in [local.clone(), format!("r-{synced}")] {
        let focused = get_ok(&app, &format!("{focus_path}&focus={alias}")).await;
        assert_eq!(focused["window"]["order"], json!([]));
        assert_eq!(focused["window"]["counts"], pending["window"]["counts"]);
        assert_eq!(focused["requests"], checking["requests"]);
        let visible = get_ok(&app, &format!("{path}&focus={alias}")).await;
        assert_eq!(visible["window"]["order"], json!([local]));
        assert_eq!(visible["requests"], checking["requests"]);
    }
    let (_, _, read) = call(
        &app,
        "GET",
        &format!("{focus_path}&focus=r-{synced}"),
        &auth,
        None,
    )
    .await;
    assert_eq!(read["requests"][0]["id"], format!("r-{synced}"));
    assert!(!read.to_string().contains("Waiting for confirmation"));
    out.answer(Method::Get, ONE, 200, &show(119).to_string());
    queue.confirm(act, 1, 1).await.unwrap();
    let current = get_ok(&app, &format!("{path}&status=moving")).await;
    let show = &current["requests"][0];
    assert_eq!(show["id"], local);
    assert_eq!(show["note"], "Downloading");
    assert_eq!(
        show["rules"][0]["detail"],
        "Season 1 approved / Season 2 declined"
    );
    assert_eq!(
        get_ok(&app, &format!("{path}&status=waiting")).await["window"]["order"],
        json!([])
    );
    sqlx::query("UPDATE requests SET request_status='unknown',status='unknown' WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    let unknown = get_ok(&app, path).await;
    assert_eq!(unknown["requests"][0]["note"], "Awaiting an update");
    assert_eq!(unknown["requests"][0]["status"], "attention");
    assert_eq!(unknown["requests"][0]["rules"], json!([]));
    sqlx::query("UPDATE requests SET seasons='{1}' WHERE seerr_id=119")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        get_ok(&app, list).await["window"]["order"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(writes(&out), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn activity_pages_connected_movies_without_losing_the_show_filter() {
    let Some(t) = TestDb::new("receipt_pages").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, _) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let show = ask_show(&face, &cookie, &[1, 2], None).await;
    for n in 1..=6 {
        let title = format!("Example movie {n}");
        let movie = singularr::requests::store::IntentWrite {
            kind: "movie",
            tmdb_id: 700 + n,
            seasons: &[],
            episode_number: None,
            episode_tmdb_id: None,
            episode_tvdb_id: None,
            title: Some(&title),
            year: None,
        };
        singularr::requests::store::insert_intent(&face, &cookie, &movie)
            .await
            .unwrap();
    }
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let app = routes::router(st);
    let path = "/api/v1/requests?view=window&connected=true&movie_size=5&movie_sort=title:asc";
    let first = get_ok(&app, &format!("{path}&show_size=0")).await;
    assert_eq!(first["requests"].as_array().unwrap().len(), 5);
    let counts = first["window"]["counts"].as_array().unwrap();
    assert_eq!(counts.len(), 2);
    assert!(
        counts
            .iter()
            .any(|c| c["kind"] == "movie" && c["matched"] == 6)
    );
    assert!(
        counts
            .iter()
            .any(|c| c["kind"] == "show" && c["matched"] == 1)
    );
    let second = get_ok(&app, &format!("{path}&show_size=0&movie_page=2")).await;
    let last = &second["requests"][0];
    assert_eq!(last["title"]["title"], "Example movie 6");
    assert_eq!(second["window"]["order"], json!([last["id"]]));
    assert!(
        !first["window"]["order"]
            .as_array()
            .unwrap()
            .contains(&last["id"])
    );
    let both = get_ok(&app, &format!("{path}&show_size=5&movie_page=2")).await;
    let ids = both["window"]["order"].as_array().unwrap();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&json!(format!("connected-{show}"))));
    assert!(ids.contains(&last["id"]));
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

async fn run_intake(t: &TestDb) {
    let run = runtime::run_and_wait(&t.pool, intents::JOB, json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(run.ok(), "{run:?}");
}

async fn queued_event(t: &TestDb, id: i64) -> bool {
    sqlx::query_scalar(
        "SELECT (body->>'queued')::boolean FROM events WHERE kind='request_intent_shadowed'
            AND body->>'intent_id'=$1",
    )
    .bind(id.to_string())
    .fetch_one(&t.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn scheduled_intake_and_shared_workers_confirm_once_for_both_desktops() {
    let Some(t) = TestDb::new("request_job").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    out.answer(Method::Get, ONE, 200, &show(119).to_string());
    let id = ask_show(&face, &cookie, &[1, 2], None).await;
    let (jobs, sync) = start_sync_jobs(&st).await;
    run_intake(&t).await;
    let act = act_for(&t.pool, id).await;
    assert!(queued_event(&t, id).await);
    for _ in 0..200 {
        if state_of(&t.pool, act).await == "confirmed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    run_intake(&t).await;
    jobs.stop().await;
    sync.stop();
    assert_eq!(state_of(&t.pool, act).await, "confirmed");
    assert_eq!(writes(&out), 1);
    assert_eq!(receipt(&t.pool, id).await["sent"], true);
    let detail = "Season 1 approved / Season 2 declined";
    let viewer = viewer_page(&face, &cookie).await;
    assert!(viewer.contains(detail));
    assert!(!viewer.contains("nothing is sent"));
    let owner = get_ok(
        &routes::router(st),
        &format!("/api/v1/requests?view=window&movie_size=0&show_size=0&focus=connected-{id}"),
    )
    .await;
    assert_eq!(owner["requests"][0]["note"], "Decisions by season");
    assert_eq!(owner["requests"][0]["rules"][0]["detail"], detail);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn the_worker_keeps_previews_when_sync_or_a_prior_grant_is_missing() {
    for mode in ["default", "sync_off", "late_grant"] {
        let Some(t) = TestDb::new(&format!("preview_{mode}")).await else {
            return;
        };
        face_data(&t.pool).await;
        let (role, face) = face_role(&t).await;
        let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
        let out = Recorded::new();
        let st = client(&t, &out);
        out.answer(Method::Get, RECENT, 200, &page(&[]));
        if mode == "sync_off" {
            access(&t, &st).await;
        }
        let id = ask_show(&face, &cookie, &[1], None).await;
        if mode == "late_grant" {
            access(&t, &st).await;
        }
        let (jobs, sync) = if mode == "sync_off" {
            (start_jobs(&st).await, None)
        } else {
            let (jobs, sync) = start_sync_jobs(&st).await;
            (jobs, Some(sync))
        };
        run_intake(&t).await;
        assert!(!queued_event(&t, id).await);
        if mode == "default" {
            access(&t, &st).await;
        }
        run_intake(&t).await;
        jobs.stop().await;
        if let Some(sync) = sync {
            sync.stop();
        }
        let outcome = receipt(&t.pool, id).await;
        assert_eq!(outcome["sent"], false);
        assert!(outcome.get("connected").is_none());
        let acts: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind='request-site'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
        assert_eq!(acts, 0, "{mode}");
        assert_eq!(writes(&out), 0);
        drop_role(t, &role, face).await;
    }
}

#[tokio::test]
async fn a_grant_in_progress_and_a_later_fixed_grant_cannot_admit_an_old_request() {
    for fixed in [false, true] {
        let Some(t) = TestDb::new(if fixed { "grant_boot" } else { "grant_commit" }).await else {
            return;
        };
        face_data(&t.pool).await;
        let (role, face) = face_role(&t).await;
        let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
        let out = Recorded::new();
        out.answer(Method::Get, RECENT, 200, &page(&[]));
        let st = configured_client(&t, &out, fixed.then_some("request"));
        if !fixed {
            drop(begin_run(&t, &st).await);
        }
        let mut grant = t.pool.begin().await.unwrap();
        if !fixed {
            sqlx::query(
                "INSERT INTO integration_access(integration,action,access,saved_by)
                 VALUES ('seerr','request','act','owner')",
            )
            .execute(&mut *grant)
            .await
            .unwrap();
        }
        let old = ask_show(&face, &cookie, &[1], None).await;
        grant.commit().await.unwrap();
        st.engines.access.load(&t.pool).await.unwrap();
        if fixed {
            drop(begin_run(&t, &st).await);
        }
        assert!(st.engines.access.allows("seerr", "request"));
        assert_eq!(st.engines.access.of("seerr").fixed(), fixed);
        let (delivery, _) = create(&st);
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
        assert!(!queued_event(&t, old).await);
        assert!(out.calls_sent().is_empty());
        let new = ask_show(&face, &cookie, &[2], None).await;
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
        assert!(queued_event(&t, new).await);
        assert_eq!(writes(&out), 0);
        drop_role(t, &role, face).await;
    }
}

#[tokio::test]
async fn only_the_owner_can_inspect_or_settle_the_handoff() {
    let Some(t) = TestDb::new("private_handoff").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, queue) = create(&st);
    let (key, _) = granted(
        &st,
        "Request privacy",
        vec![
            Grant::whole(Area::Acquire),
            Grant::whole(Area::Processing),
            Grant::whole(Area::Library),
        ],
    )
    .await;
    let app = routes::router(st.clone());
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let id = ask_show(&face, &cookie, &[1, 2], None).await;
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let act = act_for(&t.pool, id).await;
    let grants = get_ok(&app, "/api/v1/keys/grants").await;
    for area in grants["areas"].as_array().unwrap() {
        assert!(
            !area["integrations"]
                .as_array()
                .is_some_and(|list| list.iter().any(|i| {
                    i["id"] == "seerr"
                        && i["actions"]
                            .as_array()
                            .is_some_and(|actions| actions.iter().any(|a| a["id"] == "request"))
                }))
        );
    }
    let path = format!("/api/v1/acts/{act}");
    let auth = [("authorization", key.as_str())];
    for method in ["cancel", "done", "not-sent"] {
        let (status, _, _) = call(&app, "POST", &format!("{path}/{method}"), &auth, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    out.answer(Method::Get, ONE, 200, &show(119).to_string());
    queue.send(act).await.unwrap();
    queue.confirm(act, 1, 1).await.unwrap();
    assert_eq!(get_ok(&app, &path).await["state"], "confirmed");
    assert_eq!(
        call(&app, "GET", &path, &auth, None).await.0,
        StatusCode::FORBIDDEN
    );
    let list = "/api/v1/requests/intents";
    let owner = get_ok(&app, list).await;
    assert_eq!(
        owner["items"][0]["outcome"]["connected"]["receipt"]["number"],
        119
    );
    let (status, _, answer) = call(&app, "GET", list, &auth, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["items"][0]["id"], id);
    assert!(answer["items"][0]["outcome"].is_null());
    assert_eq!(writes(&out), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn an_episode_decision_cannot_consume_an_earlier_connected_season() {
    let Some(t) = TestDb::new("episode_order").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let app = routes::router(st.clone());
    let first = ask_show(&face, &cookie, &[1], None).await;
    let episode = ask_show(&face, &cookie, &[2], Some(3)).await;
    let path = format!("/api/v1/requests/intents/{episode}/episode/approve");
    let owner = [("x-auth-request-email", "owner@example.com")];
    let (status, _, body) = call(&app, "POST", &path, &owner, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "singularr.busy", "{body}");
    assert_eq!(
        intents::list(&t.pool, Some("new"), None, None)
            .await
            .unwrap()
            .total,
        2
    );
    let (delivery, _) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    for _ in 0..2 {
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
    }
    assert!(queued_event(&t, first).await);
    assert!(!queued_event(&t, episode).await);
    assert_eq!(
        call(&app, "POST", &path, &owner, None).await.0,
        StatusCode::OK
    );
    let preview = get_ok(&app, "/api/v1/requests/cutover").await;
    assert_eq!(preview["impact"]["localOpen"], 1);
    assert_eq!(preview["impact"]["unconfirmed"], 1);
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn a_restart_without_sync_holds_even_a_prepared_request() {
    let Some(t) = TestDb::new("no_request_sync").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let (delivery, _) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let id = ask_show(&face, &cookie, &[1], None).await;
    delivery
        .process(&st.journal, &request_rules())
        .await
        .unwrap();
    let act = act_for(&t.pool, id).await;
    let jobs = start_jobs(&st).await;
    acts_rest(&t.pool).await;
    jobs.stop().await;
    assert_eq!(state_of(&t.pool, act).await, "failed");
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn removing_a_read_override_cannot_enable_an_older_request() {
    for mode in ["read", "act"] {
        let Some(t) = TestDb::new(&format!("overridden_{mode}")).await else {
            return;
        };
        face_data(&t.pool).await;
        let (role, face) = face_role(&t).await;
        let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
        let out = Recorded::new();
        out.answer(Method::Get, RECENT, 200, &page(&[]));
        let limited = configured_client(&t, &out, Some(mode));
        sqlx::query(
            "INSERT INTO integration_access(integration,action,access,saved_by)
             VALUES ('seerr','request','act','owner')",
        )
        .execute(&t.pool)
        .await
        .unwrap();
        limited.engines.access.load(&t.pool).await.unwrap();
        drop(begin_run(&t, &limited).await);
        assert!(limited.engines.access.of("seerr").fixed());
        assert!(!limited.engines.access.allows("seerr", "request"));
        let old = ask_show(&face, &cookie, &[1], None).await;
        let resumed = client(&t, &out);
        resumed.engines.access.load(&t.pool).await.unwrap();
        drop(begin_run(&t, &resumed).await);
        assert!(resumed.engines.access.allows("seerr", "request"));
        let (delivery, _) = create(&resumed);
        delivery
            .process(&resumed.journal, &request_rules())
            .await
            .unwrap();
        assert!(!queued_event(&t, old).await);
        assert!(out.calls_sent().is_empty());
        let new = ask_show(&face, &cookie, &[2], None).await;
        delivery
            .process(&resumed.journal, &request_rules())
            .await
            .unwrap();
        assert!(queued_event(&t, new).await);
        assert_eq!(writes(&out), 0);
        drop_role(t, &role, face).await;
    }
}

#[tokio::test]
async fn refusing_native_approval_preserves_connected_intake() {
    let Some(t) = TestDb::new("wrong_approval").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let st = client(&t, &out);
    access(&t, &st).await;
    let app = routes::router(st.clone());
    let season = ask_show(&face, &cookie, &[1], None).await;
    let movie = singularr::requests::store::IntentWrite {
        kind: "movie",
        tmdb_id: 603,
        seasons: &[],
        episode_number: None,
        episode_tmdb_id: None,
        episode_tvdb_id: None,
        title: Some("Example movie"),
        year: None,
    };
    singularr::requests::store::insert_intent(&face, &cookie, &movie)
        .await
        .unwrap();
    let rows = intents::list(&t.pool, Some("new"), None, None)
        .await
        .unwrap()
        .items;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row.id == season));
    for row in &rows {
        let path = format!("/api/v1/requests/intents/{}/approve", row.id);
        let owner = [("x-auth-request-email", "owner@example.com")];
        assert_eq!(
            call(&app, "POST", &path, &owner, None).await.0,
            StatusCode::CONFLICT
        );
    }
    assert_eq!(
        intents::list(&t.pool, Some("new"), None, None)
            .await
            .unwrap()
            .total,
        2
    );
    let (delivery, _) = create(&st);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    for _ in 0..2 {
        delivery
            .process(&st.journal, &request_rules())
            .await
            .unwrap();
    }
    for row in rows {
        assert!(queued_event(&t, row.id).await);
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind='request-site'")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    assert_eq!(writes(&out), 0);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn matching_owners_share_request_intake_and_dispatch() {
    let Some(t) = TestDb::new("request_replicas").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let first = client(&t, &out);
    first.engines.access.load(&t.pool).await.unwrap();
    let first_lease = begin_run(&t, &first).await;
    let other = client(&t, &out);
    other.engines.access.load(&t.pool).await.unwrap();
    let second_lease = begin_run(&t, &other).await;
    let owner = client(&t, &out);
    owner.engines.access.load(&t.pool).await.unwrap();
    let owner_lease_active = begin_run(&t, &owner).await;
    owner
        .engines
        .access
        .set_actions(
            &t.pool,
            &owner.journal,
            "owner",
            "seerr",
            &[(
                "request".to_string(),
                singularr::core::outbound::Access::Act,
            )],
        )
        .await
        .unwrap();
    assert!(owner.engines.access.allows("seerr", "request"));
    assert!(!first.engines.access.allows("seerr", "request"));
    assert!(!other.engines.access.allows("seerr", "request"));
    let limited = configured_client(&t, &out, Some("read"));
    limited.engines.access.load(&t.pool).await.unwrap();
    let mut conflict = owner_lease(&t).await;
    assert!(
        conflict
            .start_requests(&limited.engines, true, &limited.config.request_rules)
            .await
            .is_err()
    );
    drop(conflict);
    for field in ["owner", "limit", "gate", "sync"] {
        let mut rules = first.config.request_rules.clone();
        match field {
            "owner" => rules.owners.push(7),
            "limit" => rules.max_seasons += 1,
            "gate" => rules.season_gate = !rules.season_gate,
            _ => {}
        }
        let peer = client(&t, &out);
        let mut conflict = owner_lease(&t).await;
        let error = conflict
            .start_requests(&peer.engines, field != "sync", &rules)
            .await
            .unwrap_err();
        assert!(error.contains("same request sites"), "{error}");
    }
    let (delivery, _) = create(&first);
    let (_, queue) = create(&other);
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    out.answer(Method::Get, ONE, 200, &show(119).to_string());
    let id = ask_show(&face, &cookie, &[1, 2], None).await;
    delivery
        .process(&first.journal, &request_rules())
        .await
        .unwrap();
    assert!(queued_event(&t, id).await);
    let act = act_for(&t.pool, id).await;
    queue.send(act).await.unwrap();
    queue.confirm(act, 1, 1).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "confirmed");
    assert_eq!(writes(&out), 1);
    drop(owner_lease_active);
    drop(second_lease);
    drop(first_lease);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn owner_reads_and_revokes_request_access_on_another_replica() {
    let Some(t) = TestDb::new("request_settings").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let cookie = sign_viewer(&face, 1_000_007).await.unwrap();
    let out = Recorded::new();
    let first = client(&t, &out);
    let other = client(&t, &out);
    let sender = client(&t, &out);
    let mut leases = Vec::new();
    for st in [&first, &other, &sender] {
        st.engines.access.load(&t.pool).await.unwrap();
        leases.push(begin_run(&t, st).await);
    }
    let owner = [("x-auth-request-email", "owner@example.com")];
    let path = "/api/v1/integrations/seerr";
    let a = routes::router(first.clone());
    let b = routes::router(other.clone());
    let grant = r#"{"actions":{"request":"act"}}"#;
    assert_eq!(
        call(&a, "PATCH", path, &owner, Some(grant)).await.0,
        StatusCode::OK
    );
    let list = get_ok(&b, "/api/v1/integrations").await;
    let panel = list["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "seerr")
        .unwrap();
    assert_eq!(panel["actions"][0]["access"], "act");
    let detail = get_ok(&b, path).await;
    assert_eq!(detail["actions"][0]["access"], "act");
    let field = detail["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["part"] == "access")
        .unwrap();
    assert_eq!(field["value"], "act");
    let workspace = get_ok(&routes::router(sender.clone()), "/api/v1/workspace").await;
    let summary = workspace["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "seerr")
        .unwrap();
    assert_eq!(summary["access"], "act");
    let id = ask_show(&face, &cookie, &[1], None).await;
    out.answer(Method::Get, RECENT, 200, &page(&[]));
    let (delivery, _) = create(&first);
    delivery
        .process(&first.journal, &request_rules())
        .await
        .unwrap();
    let act = act_for(&t.pool, id).await;
    let revoke = r#"{"actions":{"request":"read"}}"#;
    assert_eq!(
        call(&b, "PATCH", path, &owner, Some(revoke)).await.0,
        StatusCode::OK
    );
    assert_eq!(get_ok(&a, path).await["actions"][0]["access"], "read");
    let (_, queue) = create(&sender);
    queue.send(act).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "failed");
    assert_eq!(writes(&out), 0);
    drop(leases);
    drop_role(t, &role, face).await;
}
