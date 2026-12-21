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
    state_over(
        &t.pool,
        Journal::new(),
        &[("SEERR_API_KEY", "test-key")],
        &Outbound::with_transport(allow, out.clone()),
    )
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
    let outbox = delivery.outbox(&st.journal);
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

#[tokio::test]
async fn a_lost_reply_survives_a_restart_with_a_single_post() {
    let Some(t) = TestDb::new("connected_restart").await else {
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
    let mut conn = t.pool.acquire().await.unwrap();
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
    out.fail_once(Method::Post, POST, "interrupted");
    queue.send(act).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "unknown");
    assert_eq!(writes(&out), 1);
    let restarted = client(&t, &out);
    restarted.engines.access.load(&t.pool).await.unwrap();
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
            "connected_revoke",
            "UPDATE integration_access SET access='read' WHERE integration='seerr' AND action='request'",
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
    let first = ask_show(&face, &cookie, &[1], None).await;
    delivery.process(&st.journal, &rules).await.unwrap();
    let act = act_for(&t.pool, first).await;
    let mut row = show(119);
    row["seasons"] = json!([{"seasonNumber":1,"status":2}]);
    out.answer(Method::Post, POST, 201, r#"{"id":119}"#);
    out.answer(Method::Get, ONE, 200, &row.to_string());
    queue.send(act).await.unwrap();
    queue.confirm(act, 1, 1).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "confirmed");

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
    sqlx::query(
        "UPDATE request_intents SET created_at=created_at-interval '2 seconds' WHERE id=$1",
    )
    .bind(first)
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
