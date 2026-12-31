//! The re-review of #178 (7 December): the owner's approval of an episode while a portal
//! transaction holds its viewer (N1), the ten minutes of a hold counted from when the rows it
//! holds now were first lacked, which Remove compares (N2 and open point a), a gateway's 502 to
//! 504 (N3), the tests it found missing (T1 to T4) and its nits.
use super::requests_recovery::{
    OWNER, VIEWER_KEY, account, account_ids, accounts_held, added, answer_accounts, before_0064,
    held_earlier, holds_now, listing, plex_id, remove, request, session, stored_requests,
};
use super::*;
use singularr::requests::store as rs;
use singularr::requests::sync::{self, UsersError, users_pass};

/// Hold (`pg_advisory_lock`) or let go of (`pg_advisory_unlock`) a viewer's key on a connection of
/// the test's, as a portal transaction holds it.
async fn viewer_key(conn: &mut sqlx::PgConnection, what: &str, plex: i64) {
    sqlx::query(sqlx::AssertSqlSafe(VIEWER_KEY.replace("%s", what)))
        .bind(plex)
        .execute(conn)
        .await
        .unwrap();
}

/// The holds the bell's removals item names, as Remove sends them back.
async fn bell_holds(app: &axum::Router) -> serde_json::Value {
    let ws = get_ok(app, "/api/v1/workspace").await;
    ws["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "removals")
        .map(|a| a["holds"].clone())
        .expect("the bell names the hold")
}

/// When the accounts pass's last complete read began.
async fn accounts_read_at(pool: &PgPool) -> chrono::DateTime<chrono::Utc> {
    sqlx::query_scalar("SELECT read_at FROM request_site_reads WHERE what = 'accounts'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A request Seerr dates `minutes` before now.
fn made_before(id: i64, minutes: i64) -> serde_json::Value {
    let mut r = request(id, 1, 2);
    let at = (chrono::Utc::now() - chrono::Duration::minutes(minutes))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    r["createdAt"] = serde_json::json!(at);
    r["updatedAt"] = serde_json::json!(at);
    r
}

const READ_ALL: PassConfig = PassConfig {
    page_size: 100,
    lookups: 0,
};

/// N1: the owner approves an episode a viewer asked for while a portal transaction of that viewer
/// holds it (a sign-in, a request, a stalled connection). The approval waits two seconds at most,
/// answers 409 (busy, not 503), and the request stays new.
#[tokio::test]
async fn an_episode_approved_while_its_viewer_is_held_answers_busy() {
    let Some(t) = TestDb::new("approve_held_viewer").await else {
        return;
    };
    face_data(&t.pool).await;
    let friend = session(&t.pool, 1_000_007).await;
    rs::insert_intent(
        &t.pool,
        &friend,
        &rs::IntentWrite {
            kind: "show",
            tmdb_id: 1402,
            seasons: &[2],
            episode_number: Some(1),
            episode_tmdb_id: Some(2001),
            episode_tvdb_id: None,
            title: Some("Example series"),
            year: None,
        },
    )
    .await
    .unwrap();
    let id = rs::face_my_requests(&t.pool, &friend).await.unwrap()[0].id;
    let app = routes::router(state_with(&t.pool, Journal::new(), &[]));
    let mut stalled = t.pool.acquire().await.unwrap();
    viewer_key(&mut stalled, "pg_advisory_lock", 1_000_007).await;
    let started = Instant::now();
    let answer = tokio::time::timeout(
        Duration::from_secs(30),
        call(
            &app,
            "POST",
            &format!("/api/v1/requests/intents/{id}/episode/approve"),
            &OWNER,
            None,
        ),
    )
    .await;
    let took = started.elapsed();
    viewer_key(&mut stalled, "pg_advisory_unlock", 1_000_007).await;
    drop(stalled);
    let (status, _, problem) = answer.expect("the approval waits a bounded time");
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["code"], "singularr.busy", "{problem}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    let state: String = sqlx::query_scalar("SELECT state FROM request_intents WHERE id = $1")
        .bind(id)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(state, "new");
    t.drop_db().await;
}

/// N2: the ten minutes of a hold count from when the rows it holds now were first lacked, not
/// from when holding began. A hold past ten minutes whose rows change keeps the new rows through
/// three reads in seconds; they go once their own ten minutes have passed.
#[tokio::test]
async fn other_rows_held_past_ten_minutes_wait_ten_minutes_of_their_own() {
    let Some(t) = TestDb::new("hold_other_rows").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let requests: Vec<serde_json::Value> = (1..=30).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&requests), 100);
    requests_pass(&t.pool, &journal, &site, READ_ALL)
        .await
        .unwrap();
    // Seerr lists the first 10 of the 30: the other 20 are held, past ten minutes.
    record_seerr(&recorded, &listing(&requests[..10]), 100);
    requests_pass(&t.pool, &journal, &site, READ_ALL)
        .await
        .unwrap();
    held_earlier(&t.pool, 30).await;
    // Then it lists the last 10 instead: 20 other rows are held, read three times in seconds.
    record_seerr(&recorded, &listing(&requests[20..]), 100);
    for read in 1..=3 {
        let (_, report) = requests_pass(&t.pool, &journal, &site, READ_ALL)
            .await
            .unwrap();
        assert_eq!(
            (report.removed, report.held),
            (0, 20),
            "read {read} of the other rows, seconds after the last"
        );
    }
    assert_eq!(stored_requests(&t.pool).await, 30);
    held_earlier(&t.pool, 10).await;
    let (_, report) = requests_pass(&t.pool, &journal, &site, READ_ALL)
        .await
        .unwrap();
    assert_eq!((report.removed, report.held), (20, 0));
    t.drop_db().await;
}

/// Open point (a): a hold whose rows changed for as many others since the bell's item was read is
/// another hold. Remove with that item removes nothing (409): it would remove accounts the owner
/// was never shown. The item read since names them, and Remove with it removes them.
#[tokio::test]
async fn an_item_read_before_its_rows_changed_removes_nothing() {
    let Some(t) = TestDb::new("remove_swapped").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let all = accounts_held(&t.pool, &journal, &recorded, &site).await;
    sqlx::query(
        "UPDATE request_site_reads SET held_since = now() - interval '1 hour'
         WHERE what = 'accounts'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(state_on(&t.pool, journal.clone(), &[], recorded.clone()));
    let shown = bell_holds(&app).await;
    assert_eq!(shown[0]["count"], 25);
    // The next complete read lists 15 others: 25 other accounts are held, as many as shown.
    answer_accounts(&recorded, &all[25..], true);
    let report = users_pass(&t.pool, &journal, &site, &request_rules())
        .await
        .unwrap();
    assert_eq!((report.removed, report.held), (0, 25));
    let (status, problem) = remove(&app, &serde_json::json!({ "holds": shown }), &OWNER).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(account_ids(&t.pool).await.len(), 40);
    let shown = bell_holds(&app).await;
    let (status, applied) = remove(&app, &serde_json::json!({ "holds": shown }), &OWNER).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(account_ids(&t.pool).await, (26..=40).collect::<Vec<i64>>());
    t.drop_db().await;
}

/// T1: Remove compares when holding began and when the rows held were first lacked. An item read
/// before either time moved (a minute back) removes nothing (409).
#[tokio::test]
async fn an_item_read_before_its_hold_began_again_removes_nothing() {
    let Some(t) = TestDb::new("remove_stale_since").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    accounts_held(&t.pool, &journal, &recorded, &site).await;
    sqlx::query(
        "UPDATE request_site_reads SET held_since = now() - interval '1 hour'
         WHERE what = 'accounts'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(state_on(&t.pool, journal.clone(), &[], recorded.clone()));
    let shown = bell_holds(&app).await;
    sqlx::query(
        "UPDATE request_site_reads SET held_since = held_since - interval '1 minute'
         WHERE what = 'accounts'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (status, problem) = remove(&app, &serde_json::json!({ "holds": shown }), &OWNER).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(account_ids(&t.pool).await.len(), 40);
    let shown = bell_holds(&app).await;
    sqlx::query(
        "UPDATE request_site_reads SET held_set_since = held_set_since - interval '1 minute'
         WHERE what = 'accounts'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (status, problem) = remove(&app, &serde_json::json!({ "holds": shown }), &OWNER).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(account_ids(&t.pool).await.len(), 40);
    let shown = bell_holds(&app).await;
    let (status, applied) = remove(&app, &serde_json::json!({ "holds": shown }), &OWNER).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(account_ids(&t.pool).await.len(), 15);
    t.drop_db().await;
}

/// T2: the accounts pass bounds its lock waits. A portal transaction that holds an account the
/// pass removes (5 stored, 3 listed: 2 go at once) makes it fail within the wait, and it writes
/// nothing.
#[tokio::test]
async fn the_accounts_pass_waits_a_bounded_time_for_a_held_viewer() {
    let Some(t) = TestDb::new("accounts_held_viewer").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let rules = request_rules();
    let five: Vec<serde_json::Value> = (1..=5).map(account).collect();
    answer_accounts(&recorded, &five, true);
    users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
    let before = accounts_read_at(&t.pool).await;
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let mut stalled = t.pool.acquire().await.unwrap();
    viewer_key(&mut stalled, "pg_advisory_lock", plex_id(5)).await;
    answer_accounts(&recorded, &five[..3], true);
    let started = Instant::now();
    let pass = tokio::time::timeout(
        Duration::from_secs(20),
        users_pass(&t.pool, &journal, &site, &rules),
    )
    .await;
    let took = started.elapsed();
    viewer_key(&mut stalled, "pg_advisory_unlock", plex_id(5)).await;
    drop(stalled);
    let failed = pass
        .expect("the pass waits a bounded time")
        .expect_err("a held account stops the pass");
    assert!(matches!(failed, UsersError::Busy), "{failed}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(account_ids(&t.pool).await, vec![1, 2, 3, 4, 5]);
    assert_eq!(accounts_read_at(&t.pool).await, before);
    assert_eq!(
        count(&kinds(&t.pool, mark).await, "request_account_removed"),
        0
    );
    t.drop_db().await;
}

/// T3: 0064 sets the read of a site read before it a quarter of an hour back. A request made five
/// minutes before the upgrade, which the version before may not have read, is told.
#[tokio::test]
async fn a_request_made_minutes_before_the_upgrade_is_told() {
    let Some(t) = TestDb::bare("upgrade_minutes").await else {
        return;
    };
    before_0064(&t.pool).await;
    sqlx::raw_sql(
        "INSERT INTO requests (site, seerr_id, kind, tmdb_id, is_4k, request_status, media_status,
                               status, requested_by, requested_by_id, requested_at,
                               seerr_updated_at, seasons)
         SELECT 'plex', n, 'movie', 100000 + n, false, 'pending', 'pending', 'pending',
                'maple.reed', 4, '2026-11-01T10:00:00Z', '2026-11-01T10:00:00Z', '{}'
         FROM generate_series(1, 5) n",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    db::migrate(&t.pool).await.expect("the upgrade applies");
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let mut listed = vec![made_before(6, 5)];
    listed.extend((1..=5).map(|id| request(id, 1, 2)));
    record_seerr(&recorded, &listing(&listed), 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = requests_pass(&t.pool, &journal, &site, READ_ALL)
        .await
        .unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(
        added(&t.pool, mark).await,
        vec![(6, Some("request.created"))]
    );
    t.drop_db().await;
}

/// T4: Remove's body names each hold once, as the bell lists them. No hold, a pass that is none, a
/// pass twice or a count below one is refused (400), and nothing changes.
#[tokio::test]
async fn remove_refuses_a_body_the_bell_never_sends() {
    let Some(t) = TestDb::new("remove_bad_body").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    accounts_held(&t.pool, &journal, &recorded, &site).await;
    let app = routes::router(state_on(&t.pool, journal.clone(), &[], recorded.clone()));
    let hold = holds_now(&t.pool, &["accounts"]).await["holds"][0].clone();
    let mut unknown = hold.clone();
    unknown["pass"] = serde_json::json!("titles");
    let mut none = hold.clone();
    none["count"] = serde_json::json!(0);
    let each_once = "Send the holds as the bell lists them: requests or accounts, each once.";
    let cases = [
        (
            "no hold",
            serde_json::json!({ "holds": [] }),
            "Send the holds to apply, as the bell lists them.",
        ),
        (
            "a pass that is none",
            serde_json::json!({ "holds": [unknown] }),
            each_once,
        ),
        (
            "a pass twice",
            serde_json::json!({ "holds": [hold.clone(), hold.clone()] }),
            each_once,
        ),
        (
            "a count of 0",
            serde_json::json!({ "holds": [none] }),
            each_once,
        ),
    ];
    let mut wrong = Vec::new();
    for (case, body, detail) in cases {
        let (status, answer) = remove(&app, &body, &OWNER).await;
        if status != StatusCode::BAD_REQUEST || answer["detail"] != detail {
            wrong.push(format!("{case}: {status} {answer}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(account_ids(&t.pool).await.len(), 40);
    t.drop_db().await;
}

/// N3: a gateway's 502 to 504 is no answer of the site (a proxy in front of a Seerr that is down).
/// The title counts no failure and waits 5 minutes, and a batch that read nothing else fails with
/// the cause.
#[tokio::test]
async fn a_gateway_answer_does_not_back_off_its_title() {
    use singularr::requests::ratings;
    let Some(t) = TestDb::new("ratings_gateway").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO discover_items (list, position, kind, tmdb_id, title)
         VALUES ('popular', 0, 'movie', 902, 'Behind a proxy 902')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let proxied = Recorded::new();
    proxied.answer(
        Method::Get,
        "/ratingscombined",
        502,
        "<html>502 Bad Gateway</html>",
    );
    let site = seerr_site(&outbound(proxied.clone()));
    for round in 1..=3 {
        let failed = ratings::warm(&t.pool, site.as_ref())
            .await
            .expect_err("nothing was read");
        assert!(failed.to_string().contains("Service error"), "{failed}");
        let (error, failures, wait) = sqlx::query_as::<_, (String, i32, f64)>(
            "SELECT error, failures, EXTRACT(EPOCH FROM retry_at - now())::float8
             FROM request_rating_sets WHERE tmdb_id = 902",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap();
        assert_eq!(
            (error.as_str(), failures),
            ("Service error", 0),
            "round {round}"
        );
        assert!((240.0..=300.0).contains(&wait), "round {round}: {wait}");
        sqlx::raw_sql(
            "UPDATE request_rating_sets SET retry_at = now();
             UPDATE request_rating_windows SET next_batch_at = now();",
        )
        .execute(&t.pool)
        .await
        .unwrap();
    }
    t.drop_db().await;
}

/// Nit 1: Remove reads the titles of the requests it removes on its own transaction. With one
/// connection to the database it applies them: it takes no second one while it holds the gate
/// and the rows.
#[tokio::test]
async fn remove_takes_no_second_connection() {
    let Some(t) = TestDb::new("remove_one_connection").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let requests: Vec<serde_json::Value> = (1..=30).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&requests), 100);
    requests_pass(&t.pool, &journal, &site, READ_ALL)
        .await
        .unwrap();
    record_seerr(&recorded, &listing(&requests[..10]), 100);
    requests_pass(&t.pool, &journal, &site, READ_ALL)
        .await
        .unwrap();
    type Times = (
        i64,
        chrono::DateTime<chrono::Utc>,
        chrono::DateTime<chrono::Utc>,
    );
    let (count, since, set_since): Times = sqlx::query_as(
        "SELECT cardinality(held)::bigint, held_since, held_set_since FROM request_site_reads
         WHERE what = 'requests'",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let one = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with((*t.pool.connect_options()).clone())
        .await
        .unwrap();
    let applied = sync::apply_held(
        &one,
        &journal,
        "plex",
        "user:owner@example.com",
        &[sync::NamedHold {
            pass: "requests".to_string(),
            count,
            since,
            set_since,
        }],
    )
    .await;
    one.close().await;
    let applied = applied.expect("Remove applies on the one connection it holds");
    assert_eq!((applied.requests, applied.accounts), (20, 0));
    assert_eq!(stored_requests(&t.pool).await, 10);
    t.drop_db().await;
}

/// Nit 3: the start's prune of a Seerr integration taken out of the configuration journals each
/// account it removes, with what became of its portal access, as the passes and Remove do.
#[tokio::test]
async fn an_integration_taken_out_journals_each_account_it_removes() {
    let Some(t) = TestDb::new("prune_accounts").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let three: Vec<serde_json::Value> = (1..=3).map(account).collect();
    answer_accounts(&recorded, &three, true);
    users_pass(&t.pool, &journal, &site, &request_rules())
        .await
        .unwrap();
    rs::set_portal_viewer(&t.pool, plex_id(2), "Friend 2", true)
        .await
        .unwrap();
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let without = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SONARR_URL", SONARR),
    ]))
    .unwrap();
    let report = singularr::api::state::prune_unconfigured(&t.pool, &journal, &without)
        .await
        .unwrap();
    assert_eq!(report.accounts, 3);
    let removed: Vec<(String, String, String, bool)> = core_store::events_after(&t.pool, mark, 100)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "request_account_removed")
        .map(|e| {
            (
                e.subject_id.clone(),
                e.actor.clone(),
                e.body["portal_access"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                e.body["pruned"] == true,
            )
        })
        .collect();
    let row = |id: &str, access: &str| {
        (
            id.to_string(),
            "config".to_string(),
            access.to_string(),
            true,
        )
    };
    assert_eq!(
        removed,
        vec![row("1", "ended"), row("2", "kept"), row("3", "ended")]
    );
    t.drop_db().await;
}
