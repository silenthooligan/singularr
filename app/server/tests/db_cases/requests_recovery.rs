//! The request and account passes recover by themselves and say what they hold: removals a
//! short or doubtful listing holds back, rows the database refuses, approvals, first reads, the
//! ratings job and the intent worker (review of 30 November, R6 and R2-F5; GitHub #151), and the
//! review of #178 (S1 to S6, its nits and the tests it found missing).
use super::*;
use singularr::catalog::model::TitleKind;
use singularr::notify::model::event_of;
use singularr::requests::store as rs;
use singularr::requests::sync::users_pass;

/// The owner's browser session.
pub(super) const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];

/// The advisory lock a portal transaction takes on a viewer (`lock_request_viewer`), held or let go
/// on a session of the test's: `%s` is `pg_advisory_lock` or `pg_advisory_unlock`.
pub(super) const VIEWER_KEY: &str =
    "SELECT %s(hashtextextended('singularr:request-viewer:' || $1::text, 0))";

/// The Plex account of a test's Seerr user.
pub(super) fn plex_id(user: i64) -> i64 {
    1_000_000 + user
}

/// A Seerr account as `/user` lists it.
pub(super) fn account(id: i64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "plexId": plex_id(id),
        "plexUsername": format!("friend{id}"),
        "displayName": format!("Friend {id}"),
        "userType": 1,
    })
}

/// The one page of a site's accounts, with the total Seerr gives in `pageInfo` or without it.
pub(super) fn answer_accounts(recorded: &Recorded, users: &[serde_json::Value], total: bool) {
    let mut body = serde_json::json!({ "results": users });
    if total {
        body["pageInfo"] =
            serde_json::json!({ "pages": 1, "pageSize": 100, "results": users.len(), "page": 1 });
    }
    recorded.answer(
        Method::Get,
        &format!("{SEERR}/api/v1/user?take=100&skip=0"),
        200,
        &body.to_string(),
    );
}

/// A movie request as `/request` lists it, with Seerr's request and media status codes.
pub(super) fn request(id: i64, status: i32, media: i32) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "status": status,
        "type": "movie",
        "is4k": false,
        "createdAt": "2026-11-01T10:00:00.000Z",
        "updatedAt": "2026-11-01T10:00:00.000Z",
        "media": { "tmdbId": 100_000 + id, "status": media },
        "requestedBy": { "id": 4, "displayName": "maple.reed" },
    })
}

pub(super) fn listing(requests: &[serde_json::Value]) -> serde_json::Value {
    serde_json::json!({ "results": requests })
}

pub(super) async fn account_ids(pool: &PgPool) -> Vec<i64> {
    sqlx::query_scalar("SELECT seerr_user_id FROM seerr_users ORDER BY 1")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn request_ids(pool: &PgPool) -> Vec<i64> {
    sqlx::query_scalar("SELECT seerr_id FROM requests ORDER BY 1")
        .fetch_all(pool)
        .await
        .unwrap()
}

pub(super) async fn stored_requests(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM requests")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A portal session of a Plex account, as a sign-in leaves it. Its token.
pub(super) async fn session(pool: &PgPool, plex: i64) -> String {
    let token = singularr::face::session::new_token();
    rs::insert_session(
        pool,
        &singularr::face::session::token_sha256(&token),
        plex,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    token
}

/// The journal's events after `mark`, each with the notification it is (`None`: no channel is
/// told).
async fn told(pool: &PgPool, mark: i64) -> Vec<(String, Option<&'static str>)> {
    core_store::events_after(pool, mark, 10_000)
        .await
        .unwrap()
        .into_iter()
        .map(|e| {
            let event = event_of(&e.kind, &e.body);
            (e.kind, event)
        })
        .collect()
}

/// The journal's added requests after `mark`: each Seerr id with the notification it is.
pub(super) async fn added(pool: &PgPool, mark: i64) -> Vec<(i64, Option<&'static str>)> {
    let mut added: Vec<(i64, Option<&'static str>)> = core_store::events_after(pool, mark, 10_000)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "request_added")
        .map(|e| {
            let event = event_of(&e.kind, &e.body);
            (e.body["seerr_id"].as_i64().unwrap_or(0), event)
        })
        .collect();
    added.sort();
    added
}

/// A request made now, as Seerr dates it: after every read before it.
fn made_now(id: i64) -> serde_json::Value {
    let mut r = request(id, 1, 2);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    r["createdAt"] = serde_json::json!(now);
    r["updatedAt"] = serde_json::json!(now);
    r
}

/// Holding began, and the rows held now were first lacked, `minutes` earlier than they were, for
/// every pass that holds something: the time a hold needs besides its reads, without waiting for
/// it.
pub(super) async fn held_earlier(pool: &PgPool, minutes: i32) {
    sqlx::query(
        "UPDATE request_site_reads SET held_since = held_since - make_interval(mins => $1),
             held_set_since = held_set_since - make_interval(mins => $1)
         WHERE cardinality(held) > 0",
    )
    .bind(minutes)
    .execute(pool)
    .await
    .unwrap();
}

/// What these passes of the site hold now, as the bell's item names it (the pass, how many, since
/// when holding began and since when its rows were first lacked): the body of the owner's Remove.
pub(super) async fn holds_now(pool: &PgPool, passes: &[&str]) -> serde_json::Value {
    type Row = (
        String,
        i64,
        chrono::DateTime<chrono::Utc>,
        chrono::DateTime<chrono::Utc>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT what, cardinality(held)::bigint, held_since, held_set_since FROM request_site_reads
         WHERE site = 'plex' AND cardinality(held) > 0 AND what = ANY($1) ORDER BY what",
    )
    .bind(
        passes
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<String>>(),
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let holds: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(pass, count, since, set_since)| {
            serde_json::json!({
                "pass": pass, "count": count, "since": since, "set_since": set_since,
            })
        })
        .collect();
    serde_json::json!({ "holds": holds })
}

/// The owner's Remove with this body, as these headers send it. The test waits 30 s at most.
pub(super) async fn remove(
    app: &axum::Router,
    body: &serde_json::Value,
    headers: &[(&str, &str)],
) -> (StatusCode, serde_json::Value) {
    let (status, _, answer) = tokio::time::timeout(
        Duration::from_secs(30),
        call(
            app,
            "POST",
            "/api/v1/requests/removals",
            headers,
            Some(&body.to_string()),
        ),
    )
    .await
    .expect("Remove waits a bounded time");
    (status, answer)
}

/// A database with every migration before 0064: an installation of the version before it.
pub(super) async fn before_0064(pool: &PgPool) {
    sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            db::MIGRATOR
                .iter()
                .filter(|m| m.version < 64)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    }
    .run(pool)
    .await
    .unwrap();
}

/// The accounts of a site stored: 40, of which the site lists the first 15 on two complete reads.
/// The 25 others are held.
pub(super) async fn accounts_held(
    pool: &PgPool,
    journal: &Journal,
    recorded: &Recorded,
    site: &Arc<dyn RequestSite>,
) -> Vec<serde_json::Value> {
    let rules = request_rules();
    let all: Vec<serde_json::Value> = (1..=40).map(account).collect();
    answer_accounts(recorded, &all, true);
    users_pass(pool, journal, site, &rules).await.unwrap();
    answer_accounts(recorded, &all[..15], true);
    for _ in 1..=2 {
        users_pass(pool, journal, site, &rules).await.unwrap();
    }
    assert_eq!(account_ids(pool).await.len(), 40, "the 25 are held");
    all
}

/// A describer that needs no catalog: each event as a notice in plain words.
struct Plain;

#[async_trait::async_trait]
impl singularr::notify::service::Describe for Plain {
    async fn describe(
        &self,
        events: &[(singularr::core::model::Event, &'static str)],
    ) -> Result<Vec<singularr::notify::model::Notice>, String> {
        Ok(events
            .iter()
            .map(|(e, id)| singularr::notify::model::Notice {
                event: id.to_string(),
                seq: Some(e.id),
                at: e.at,
                kind: None,
                summary: e.kind.clone(),
                subject: e.subject_id.clone(),
                title: None,
                facts: Vec::new(),
                link: None,
                journal: serde_json::json!({ "seq": e.id }),
                test: false,
            })
            .collect())
    }
}

/// F1: 40 accounts, 25 removed at Seerr in one interval. The short listing is held, and applied
/// once three complete reads in a row list the same: the removed accounts lose their portal
/// sessions with their rows.
#[tokio::test]
async fn removed_accounts_lose_portal_access_once_the_short_listing_repeats() {
    let Some(t) = TestDb::new("held_accounts").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let rules = request_rules();
    let all: Vec<serde_json::Value> = (1..=40).map(account).collect();
    answer_accounts(&recorded, &all, true);
    users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
    assert_eq!(account_ids(&t.pool).await.len(), 40);
    let removed_friend = session(&t.pool, plex_id(30)).await;
    let kept_friend = session(&t.pool, plex_id(3)).await;
    assert!(
        rs::face_session(&t.pool, &removed_friend)
            .await
            .unwrap()
            .is_some()
    );

    answer_accounts(&recorded, &all[..15], true);
    for read in 1..=2 {
        let report = users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
        assert_eq!(report.removed, 0, "read {read}");
        assert_eq!(
            account_ids(&t.pool).await.len(),
            40,
            "read {read}: a listing far shorter than what is stored is held"
        );
    }
    // The reads five minutes apart, as the default interval runs them.
    held_earlier(&t.pool, 10).await;
    let report = users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
    assert_eq!(report.removed, 25, "the third read that lists the same");
    assert_eq!(account_ids(&t.pool).await, (1..=15).collect::<Vec<i64>>());
    assert!(
        rs::face_session(&t.pool, &removed_friend)
            .await
            .unwrap()
            .is_none(),
        "a removed account's portal session ends"
    );
    assert!(
        rs::face_session(&t.pool, &kept_friend)
            .await
            .unwrap()
            .is_some()
    );
    t.drop_db().await;
}

/// F2: 1,500 requests stored, the site lists 600 with consistent totals (a heavy requester's
/// account was deleted at Seerr). Additions and status changes go on at once; the 900 removals
/// wait for the same listing to repeat.
#[tokio::test]
async fn a_real_shrink_keeps_the_request_sync_going_and_is_applied_once_it_repeats() {
    let Some(t) = TestDb::new("requests_shrink").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 500,
        lookups: 0,
    };
    let all: Vec<serde_json::Value> = (1..=1500).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&all), 500);
    let (_, first) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(first.added, 1500);

    let mut left = all[..600].to_vec();
    left[0]["status"] = serde_json::json!(2);
    left[0]["media"]["status"] = serde_json::json!(3);
    left.push(request(1501, 1, 2));
    record_seerr(&recorded, &listing(&left), 500);
    for read in 1..=2 {
        let (_, report) = requests_pass(&t.pool, &journal, &site, config)
            .await
            .expect("a short listing still applies what it adds and moves");
        assert_eq!(
            (report.added, report.status_changed),
            if read == 1 { (1, 1) } else { (0, 0) },
            "read {read}"
        );
        assert_eq!(report.removed, 0, "read {read}");
        assert_eq!(stored_requests(&t.pool).await, 1501, "read {read}");
    }
    held_earlier(&t.pool, 10).await;
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(report.removed, 900);
    assert_eq!(stored_requests(&t.pool).await, 601);
    assert_eq!(count(&kinds(&t.pool, mark).await, "request_removed"), 900);
    t.drop_db().await;
}

/// F13: a listing without a total (no `pageInfo.results`) is not complete: it removes nothing,
/// for requests and for accounts, however often it comes. An incomplete read counts toward no
/// hold: three of them, past the time a hold needs, remove nothing.
#[tokio::test]
async fn a_listing_without_a_total_removes_nothing() {
    let Some(t) = TestDb::new("no_total").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 3,
        lookups: 0,
    };
    let requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    record_seerr(&recorded, &requests, 3);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(stored_requests(&t.pool).await, 8);
    // The first page of three without its total, and an empty second page.
    let results = requests["results"].as_array().unwrap();
    for (skip, page) in [(0, &results[..3]), (3, &results[..0])] {
        recorded.answer(
            Method::Get,
            &format!("{SEERR}/api/v1/request?take=3&skip={skip}"),
            200,
            &serde_json::json!({ "results": page }).to_string(),
        );
    }
    for read in 1..=3 {
        if read == 3 {
            held_earlier(&t.pool, 10).await;
        }
        let (_, report) = requests_pass(&t.pool, &journal, &site, config)
            .await
            .unwrap();
        assert_eq!(
            report.removed, 0,
            "read {read}: a page without its total proves nothing"
        );
        assert_eq!(stored_requests(&t.pool).await, 8, "read {read}");
    }

    let rules = request_rules();
    let five: Vec<serde_json::Value> = (1..=5).map(account).collect();
    answer_accounts(&recorded, &five, true);
    users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
    answer_accounts(&recorded, &five[..2], false);
    for read in 1..=3 {
        if read == 3 {
            held_earlier(&t.pool, 10).await;
        }
        let report = users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
        assert_eq!(report.removed, 0, "read {read}");
        assert_eq!(
            account_ids(&t.pool).await,
            vec![1, 2, 3, 4, 5],
            "read {read}"
        );
    }
    t.drop_db().await;
}

/// F18: an unreadable request with its id keeps its row and holds nothing else back. One without
/// an id makes the listing doubtful: its removals wait for the same listing to repeat, then go.
#[tokio::test]
async fn one_unreadable_request_does_not_hold_every_removal_for_ever() {
    let Some(t) = TestDb::new("unreadable_request").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    let requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    record_seerr(&recorded, &requests, 100);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();

    // 1960 was withdrawn; 1970 comes back with a kind no reader knows.
    let mut next = requests.clone();
    let results = next["results"].as_array_mut().unwrap();
    results.retain(|r| r["id"] != 1960);
    for r in results.iter_mut().filter(|r| r["id"] == 1970) {
        r["type"] = serde_json::json!("music");
    }
    record_seerr(&recorded, &next, 100);
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(
        report.removed, 1,
        "an unreadable request with its id holds nothing back"
    );
    let ids = request_ids(&t.pool).await;
    assert!(!ids.contains(&1960) && ids.contains(&1970), "{ids:?}");

    // 2010 is withdrawn too, and the listing holds an entry with no id at all.
    let results = next["results"].as_array_mut().unwrap();
    results.retain(|r| r["id"] != 2010);
    results.push(serde_json::json!("not a request"));
    record_seerr(&recorded, &next, 100);
    for read in 1..=2 {
        let (_, report) = requests_pass(&t.pool, &journal, &site, config)
            .await
            .unwrap();
        assert_eq!(report.removed, 0, "read {read}");
        assert!(request_ids(&t.pool).await.contains(&2010), "read {read}");
    }
    held_earlier(&t.pool, 10).await;
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(report.removed, 1, "the third read that lists the same");
    let ids = request_ids(&t.pool).await;
    assert!(!ids.contains(&2010) && ids.contains(&1970), "{ids:?}");
    t.drop_db().await;
}

/// F5: a name with U+0000 is kept without it, and a row the database refuses is counted while the
/// rest of the pass commits: requests, their titles, and accounts.
#[tokio::test]
async fn control_characters_are_cleaned_and_one_refused_row_is_skipped_and_counted() {
    let Some(t) = TestDb::new("control_characters").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 250,
    };
    let mut requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    requests["results"][0]["requestedBy"]["displayName"] = serde_json::json!("maple\u{0}reed\n");
    record_seerr(&recorded, &requests, 100);
    recorded.answer(
        Method::Get,
        &format!("{SEERR}/api/v1/movie/550"),
        200,
        r#"{"id":550,"title":"Fight\u0000 Club\u001b[31m","releaseDate":"1999-10-15"}"#,
    );
    // A row the database refuses, whatever the reason.
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_one_request() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.seerr_id = 2010 THEN RAISE EXCEPTION 'refused by the test'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER refuse_one_request BEFORE INSERT OR UPDATE ON requests
             FOR EACH ROW EXECUTE FUNCTION refuse_one_request();",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (ok, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .expect("one bad row does not fail the pass");
    assert_eq!(report.added, 7);
    assert_eq!(ok.counts["unreadable"], 1, "the refused row is counted");
    let name: String =
        sqlx::query_scalar("SELECT requested_by FROM requests WHERE seerr_id = 2031")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(name, "maplereed");
    let title: String = sqlx::query_scalar(
        "SELECT title FROM request_media WHERE kind = 'movie' AND tmdb_id = 550",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(title, "Fight Club[31m");
    assert!(!request_ids(&t.pool).await.contains(&2010));

    let rules = request_rules();
    let mut users: Vec<serde_json::Value> = (1..=3).map(account).collect();
    users[0]["displayName"] = serde_json::json!("Bright\u{0}Friend");
    users[1]["plexUsername"] = serde_json::json!("x\u{7}y");
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_one_account() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.seerr_user_id = 3 THEN RAISE EXCEPTION 'refused by the test'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER refuse_one_account BEFORE INSERT OR UPDATE ON seerr_users
             FOR EACH ROW EXECUTE FUNCTION refuse_one_account();",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    answer_accounts(&recorded, &users, true);
    let report = users_pass(&t.pool, &journal, &site, &rules)
        .await
        .expect("one bad account does not fail the pass");
    assert_eq!((report.read, report.unreadable), (2, 1));
    let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT seerr_user_id, display_name, plex_username FROM seerr_users ORDER BY 1",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "BrightFriend".to_string(), Some("friend1".to_string())),
            (2, "Friend 2".to_string(), Some("xy".to_string())),
        ]
    );
    t.drop_db().await;
}

/// F7 and F12: a request that leaves pending for processing is an approval, told once; a move
/// back to approved is none. The first read of a site, and the read after its rows were removed,
/// journal what they found and tell no channel; a request new after that is told.
#[tokio::test]
async fn an_approval_is_told_once_and_a_first_read_tells_nothing() {
    let Some(t) = TestDb::new("approvals_told").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    // A webhook channel told about every request event, there before the first read.
    const HOOK: &str = "https://hooks.example.com/singularr/requests";
    recorded.answer(Method::Post, HOOK, 200, "{}");
    let way_out = outbound(recorded.clone());
    let n = singularr::notify::service::Notifier::new(
        t.pool.clone(),
        journal.clone(),
        way_out,
        singularr::core::smtp::recorded::Recorded::new(),
    );
    let channel = n
        .create(
            &serde_json::from_value(serde_json::json!({
                "type": "webhook", "name": "Requests", "settings": { "url": HOOK },
                "events": ["request.created", "request.approved", "request.available",
                           "request.declined", "request.failed"],
            }))
            .unwrap(),
            "user:owner@example.com",
        )
        .await
        .unwrap();
    let delivered = || async {
        let mut rows = n.deliveries(Some(channel.id), None, 500).await.unwrap();
        rows.reverse();
        rows.into_iter().map(|d| d.event).collect::<Vec<String>>()
    };
    let mut requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    record_seerr(&recorded, &requests, 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(
        n.dispatch(&Plain).await.unwrap(),
        0,
        "the first read tells the channel nothing"
    );
    let first = told(&t.pool, mark).await;
    assert_eq!(first.len(), 8, "the first read is journaled");
    assert!(
        first
            .iter()
            .all(|(kind, event)| kind == "request_added" && event.is_none()),
        "{first:?}"
    );

    // Seerr approves 2031 and sets its media to processing in the same step.
    requests["results"][0]["status"] = serde_json::json!(2);
    requests["results"][0]["media"]["status"] = serde_json::json!(3);
    record_seerr(&recorded, &requests, 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(
        told(&t.pool, mark).await,
        vec![(
            "request_status_changed".to_string(),
            Some("request.approved")
        )]
    );
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    assert_eq!(delivered().await, vec!["request.approved"]);
    // Its media back to pending: the word is approved again, and that is no second approval.
    requests["results"][0]["media"]["status"] = serde_json::json!(2);
    record_seerr(&recorded, &requests, 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(
        told(&t.pool, mark).await,
        vec![("request_status_changed".to_string(), None)]
    );
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 0, "no second approval");
    // A request made since the last read is told.
    requests["results"]
        .as_array_mut()
        .unwrap()
        .insert(0, made_now(2040));
    record_seerr(&recorded, &requests, 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(
        told(&t.pool, mark).await,
        vec![("request_added".to_string(), Some("request.created"))]
    );
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    assert_eq!(
        delivered().await,
        vec!["request.approved", "request.created"]
    );

    // The configuration stops listing the site: its rows go. The read after it tells nothing.
    let without = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SONARR_URL", SONARR),
    ]))
    .unwrap();
    singularr::api::state::prune_unconfigured(&t.pool, &journal, &without)
        .await
        .unwrap();
    assert_eq!(stored_requests(&t.pool).await, 0);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    let again = told(&t.pool, mark).await;
    assert_eq!(again.len(), 9);
    assert!(again.iter().all(|(_, event)| event.is_none()), "{again:?}");
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 0);
    t.drop_db().await;
}

/// F24, R2-F5 and #151: a service that refuses three reads in a row fails no job. The job's line
/// says how many titles wait and why; a title that keeps failing waits longer each time; the
/// batch reads on past three failures; a `Retry-After` is held to a day and replaces the stored
/// one. A job fails only when no read was answered, with the cause.
#[tokio::test]
async fn the_ratings_job_says_what_happened_and_waits_longer_for_a_title_that_keeps_failing() {
    use singularr::requests::ratings;
    let Some(t) = TestDb::new("ratings_said").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO discover_items (list, position, kind, tmdb_id, title)
         SELECT 'popular', n - 701, 'movie', n, 'Discover ' || n FROM generate_series(701, 704) n",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    for n in 701..=703 {
        recorded.answer(
            Method::Get,
            &format!("/movie/{n}/ratingscombined"),
            500,
            "{}",
        );
    }
    recorded.answer(
        Method::Get,
        "/movie/704/ratingscombined",
        200,
        r#"{"rt":{"criticsScore":91,"audienceScore":88}}"#,
    );
    let line = ratings::warm(&t.pool, site.as_ref())
        .await
        .expect("titles the service refuses fail no job");
    assert!(line.contains("1 with scores"), "{line}");
    assert!(line.contains("3 waiting for the next read"), "{line}");
    assert!(line.contains("Service error"), "{line}");
    assert_eq!(
        recorded.urls_seen().len(),
        4,
        "the batch reads past three failures"
    );

    let failing = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_as::<_, (String, i32, f64)>(
                "SELECT error, failures, EXTRACT(EPOCH FROM retry_at - now())::float8
                 FROM request_rating_sets WHERE tmdb_id = 701",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let again = || {
        let pool = t.pool.clone();
        async move {
            sqlx::raw_sql(
                "UPDATE request_rating_sets SET retry_at = now() WHERE tmdb_id BETWEEN 701 AND 703;
                 UPDATE request_rating_windows SET next_batch_at = now();",
            )
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let (error, failures, wait) = failing().await;
    assert_eq!((error.as_str(), failures), ("Service error", 1));
    assert!((240.0..=300.0).contains(&wait), "{wait}");
    again().await;
    let line = ratings::warm(&t.pool, site.as_ref()).await.unwrap();
    assert!(line.contains("3 waiting for the next read"), "{line}");
    let (_, failures, wait) = failing().await;
    assert_eq!(failures, 2);
    assert!((3_300.0..=3_600.0).contains(&wait), "an hour: {wait}");
    again().await;
    ratings::warm(&t.pool, site.as_ref()).await.unwrap();
    let (_, failures, wait) = failing().await;
    assert_eq!(failures, 3);
    assert!((86_000.0..=86_400.0).contains(&wait), "a day: {wait}");

    // A Retry-After of 127 years is held to a day.
    recorded.answer_once(
        Method::Get,
        "/movie/801/ratingscombined",
        429,
        "{}",
        &[("Retry-After", "4000000000")],
    );
    ratings::refresh(&t.pool, site.as_ref(), TitleKind::Movie, 801)
        .await
        .unwrap();
    let blocked = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, f64>(
                "SELECT EXTRACT(EPOCH FROM blocked_until - now())::float8
                 FROM request_rating_windows WHERE connector = 'seerr'",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let held = blocked().await;
    assert!((86_000.0..=86_400.0).contains(&held), "{held}");
    // A later wait replaces the stored one, shorter or not.
    rs::block_rating_site(&t.pool, "seerr", 7_200)
        .await
        .unwrap();
    rs::block_rating_site(&t.pool, "seerr", 60).await.unwrap();
    let held = blocked().await;
    assert!((50.0..=60.0).contains(&held), "{held}");

    // No read answered at all: the job fails, with the cause.
    sqlx::raw_sql(
        "UPDATE request_rating_windows SET blocked_until = '-infinity', next_batch_at = now();
         INSERT INTO discover_items (list, position, kind, tmdb_id, title)
         SELECT 'popular', 10 + n - 901, 'movie', n, 'Unreachable ' || n FROM generate_series(901, 903) n",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let down = Recorded::new();
    down.fail(
        Method::Get,
        "/ratingscombined",
        "connection refused or unreachable",
    );
    let down_site = seerr_site(&outbound(down.clone()));
    let failed = ratings::warm(&t.pool, down_site.as_ref())
        .await
        .expect_err("nothing was read");
    assert!(failed.to_string().contains("No connection"), "{failed}");
    t.drop_db().await;
}

/// F4: a portal transaction that holds a viewer's lock holds the intent worker a bounded time,
/// and the worker goes on with the other viewers' intents. The intents take no season that is no
/// number and no title without end; a row that cannot be read is set failed and the batch goes
/// on.
#[tokio::test]
async fn the_intent_worker_waits_a_bounded_time_and_sets_an_unreadable_intent_failed() {
    use singularr::requests::intents;
    let Some(t) = TestDb::new("intent_worker").await else {
        return;
    };
    face_data(&t.pool).await;
    let friend = session(&t.pool, 1_000_007).await;
    let other = session(&t.pool, 1_000_009).await;
    let ask = |token: String, kind: &'static str, tmdb: i64, seasons: &'static [i32]| {
        let pool = t.pool.clone();
        async move {
            rs::insert_intent(
                &pool,
                &token,
                &rs::IntentWrite {
                    kind,
                    tmdb_id: tmdb,
                    seasons,
                    episode_number: None,
                    episode_tmdb_id: None,
                    episode_tvdb_id: None,
                    title: Some("A title"),
                    year: Some(2008),
                },
            )
            .await
            .unwrap();
        }
    };
    let state_of = |tmdb: i64| {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT state FROM request_intents WHERE tmdb_id = $1 ORDER BY id DESC LIMIT 1",
            )
            .bind(tmdb)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    ask(friend.clone(), "show", 1396, &[3]).await;
    ask(other.clone(), "movie", 603, &[]).await;
    let viewer_key = "SELECT %s(hashtextextended('singularr:request-viewer:' || $1::text, 0))";
    let mut stalled = t.pool.acquire().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(
        viewer_key.replace("%s", "pg_advisory_lock"),
    ))
    .bind(1_000_007_i64)
    .execute(&mut *stalled)
    .await
    .unwrap();
    let journal = Journal::new();
    let rules = request_rules();
    let started = Instant::now();
    let handled = tokio::time::timeout(
        Duration::from_secs(30),
        intents::process_new(&t.pool, &journal, &rules),
    )
    .await
    .expect("the worker waits a bounded time for a viewer's lock")
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(handled, 1, "the other viewer's intent is handled");
    assert_eq!(
        (state_of(1396).await, state_of(603).await),
        ("new".to_string(), "shadow".to_string())
    );
    sqlx::query(sqlx::AssertSqlSafe(
        viewer_key.replace("%s", "pg_advisory_unlock"),
    ))
    .bind(1_000_007_i64)
    .execute(&mut *stalled)
    .await
    .unwrap();
    drop(stalled);
    assert_eq!(
        intents::process_new(&t.pool, &journal, &rules)
            .await
            .unwrap(),
        1
    );
    assert_eq!(state_of(1396).await, "shadow");

    // What the portal's login cannot insert any more, whatever its triggers do.
    for (seasons, title) in [
        ("ARRAY[NULL]::integer[]", "'A show'"),
        ("ARRAY[-1]", "'A show'"),
        ("'{}'", "repeat('x', 1001)"),
    ] {
        let mut tx = t.pool.begin().await.unwrap();
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .unwrap();
        let refused = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO request_intents (plex_account_id, display_name, kind, tmdb_id, seasons, title)
             VALUES (1000009, 'Other Friend', 'show', 1396, {seasons}, {title})"
        )))
        .execute(&mut *tx)
        .await;
        let code = refused.err().and_then(|e| {
            e.as_database_error()
                .and_then(|d| d.code())
                .map(|c| c.to_string())
        });
        assert_eq!(code.as_deref(), Some("23514"), "{seasons}, {title}");
    }

    // A row from before the checks: set failed, and the batch goes on.
    let mut tx = t.pool.begin().await.unwrap();
    sqlx::raw_sql(
        "ALTER TABLE request_intents DROP CONSTRAINT IF EXISTS request_intents_seasons_numbers;
         SET LOCAL session_replication_role = replica;
         INSERT INTO request_intents (plex_account_id, display_name, kind, tmdb_id, seasons, title)
         VALUES (1000009, 'Other Friend', 'show', 4242, ARRAY[NULL]::integer[], 'A show');",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    ask(other.clone(), "movie", 604, &[]).await;
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let handled = intents::process_new(&t.pool, &journal, &rules)
        .await
        .expect("an unreadable intent stops no batch");
    assert_eq!(handled, 1);
    assert_eq!(
        (state_of(4242).await, state_of(604).await),
        ("failed".to_string(), "shadow".to_string())
    );
    let journaled = kinds(&t.pool, mark).await;
    assert_eq!(
        count(&journaled, "request_intent_failed"),
        1,
        "{journaled:?}"
    );
    assert_eq!(
        count(&journaled, "request_intent_shadowed"),
        1,
        "{journaled:?}"
    );
    let page = intents::list(&t.pool, None, None, None).await.unwrap();
    assert_eq!(page.total, 4, "the owner's list still reads");
    t.drop_db().await;
}

/// Removals on hold show in the jobs' lines at once, and in the bell when they persist, with one
/// owner action that applies them now: the requests go with their events, the accounts with
/// their portal sessions. A key may not.
#[tokio::test]
async fn removals_on_hold_show_in_the_job_lines_and_the_bell_and_the_owner_applies_them() {
    let Some(t) = TestDb::new("removals_on_hold").await else {
        return;
    };
    let recorded = Recorded::new();
    let all: Vec<serde_json::Value> = (1..=40).map(account).collect();
    answer_accounts(&recorded, &all, true);
    let requests: Vec<serde_json::Value> = (1..=30).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&requests), 100);
    recorded.answer(Method::Get, "/api/v1/movie/", 404, "{}");
    recorded.answer(Method::Get, "/ratings", 404, "{}");
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("SEERR_API_KEY", "test-key"),
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
        ],
        recorded.clone(),
    );
    let (jobs, sync) = start_sync_jobs(&st).await;
    let run = |key: &'static str| {
        let pool = t.pool.clone();
        async move {
            runtime::run_and_wait(&pool, key, serde_json::json!({}))
                .await
                .unwrap()
                .unwrap()
        }
    };
    assert!(run("seerr:accounts").await.ok());
    assert!(run("seerr:requests").await.ok());
    let removed_friend = session(&t.pool, plex_id(30)).await;

    // 25 accounts and 20 requests leave Seerr in one interval.
    answer_accounts(&recorded, &all[..15], true);
    record_seerr(&recorded, &listing(&requests[..10]), 100);
    let accounts = run("seerr:accounts").await;
    assert_eq!(
        accounts.detail.as_deref(),
        Some("15 accounts, 25 removals on hold"),
        "{accounts:?}"
    );
    let line = run("seerr:requests").await;
    assert!(
        line.detail
            .as_deref()
            .is_some_and(|d| d.ends_with("20 removals on hold")),
        "{line:?}"
    );
    let app = routes::router(st.clone());
    let owner: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let bell = |app: axum::Router| async move {
        let ws = get_ok(&app, "/api/v1/workspace").await;
        ws["attention"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "removals")
            .cloned()
            .collect::<Vec<serde_json::Value>>()
    };
    assert!(
        bell(app.clone()).await.is_empty(),
        "a new hold is no item yet"
    );
    sqlx::query(
        "UPDATE request_site_reads SET held_since = now() - interval '1 hour'
         WHERE cardinality(held) > 0",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let items = bell(app.clone()).await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["title"], "Seerr");
    assert_eq!(
        items[0]["detail"],
        "25 accounts and 20 requests no longer listed"
    );
    assert_eq!(items[0]["tone"], "warn");

    // Remove sends what the item names.
    let named = serde_json::json!({ "holds": items[0]["holds"] }).to_string();
    let (key, _) = granted(&st, "everything", vec![Grant::whole(Area::All)]).await;
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/requests/removals",
        &[("authorization", key.as_str())],
        Some(&named),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a key never applies them");
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (status, _, applied) = call(
        &app,
        "POST",
        "/api/v1/requests/removals",
        &owner,
        Some(&named),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(
        applied,
        serde_json::json!({ "requests": 20, "accounts": 25 })
    );
    assert_eq!(account_ids(&t.pool).await.len(), 15);
    assert_eq!(stored_requests(&t.pool).await, 10);
    assert!(
        rs::face_session(&t.pool, &removed_friend)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        actors_of(&t.pool, "request_removed").await,
        vec!["user:owner@example.com".to_string(); 20]
    );
    assert_eq!(count(&kinds(&t.pool, mark).await, "request_removed"), 20);
    assert!(bell(app.clone()).await.is_empty());
    let accounts = run("seerr:accounts").await;
    assert_eq!(accounts.detail.as_deref(), Some("15 accounts, 0 removed"));
    jobs.stop().await;
    sync.stop();
    t.drop_db().await;
}

// The review of #178 ------------------------------------------------------------------------------

/// S1: requests a hold removed that the site lists again were there before: they come back as
/// first reads and tell no channel. A request made since the previous read is told.
#[tokio::test]
async fn a_request_a_hold_removed_comes_back_without_a_notice() {
    let Some(t) = TestDb::new("readded").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    let all: Vec<serde_json::Value> = (1..=40).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&all), 100);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    // A half restored Seerr lists 15 of the 40 on three reads, ten minutes apart: 25 go.
    record_seerr(&recorded, &listing(&all[..15]), 100);
    for _ in 1..=2 {
        requests_pass(&t.pool, &journal, &site, config)
            .await
            .unwrap();
    }
    held_earlier(&t.pool, 10).await;
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(report.removed, 25);

    // Restored, it lists the 40 again, and a request made since.
    let mut back = vec![made_now(41)];
    back.extend(all.iter().cloned());
    record_seerr(&recorded, &listing(&back), 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(report.added, 26);
    let told: Vec<(i64, Option<&str>)> = added(&t.pool, mark)
        .await
        .into_iter()
        .filter(|(_, event)| event.is_some())
        .collect();
    assert_eq!(
        told,
        vec![(41, Some("request.created"))],
        "the 25 back tell nothing"
    );
    t.drop_db().await;
}

/// S1 and the seeding of 0064: an installation upgraded from a sync that could not write (a short
/// listing that latched, a name the database refused) finds its backlog on its first pass. What
/// was made before the upgrade tells no channel; a request made since does.
#[tokio::test]
async fn an_upgrade_from_a_stuck_sync_tells_only_what_is_new() {
    let Some(t) = TestDb::bare("stuck_upgrade").await else {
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
    // Seerr holds the 5 stored, 3 the sync never wrote, and one made after the upgrade.
    let mut listed = vec![made_now(9)];
    listed.extend((1..=8).map(|id| request(id, 1, 2)));
    record_seerr(&recorded, &listing(&listed), 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(report.added, 4);
    assert_eq!(
        added(&t.pool, mark).await,
        vec![
            (6, None),
            (7, None),
            (8, None),
            (9, Some("request.created"))
        ]
    );
    t.drop_db().await;
}

/// S1, the read a new request is compared with: only a complete read lists every request made
/// before it began. A Seerr that answers without its totals while it restores lists the older
/// requests only; the request made since the last complete read is new when a complete read
/// lists it, and is told.
#[tokio::test]
async fn a_request_an_incomplete_read_missed_is_told_when_listed() {
    let Some(t) = TestDb::new("missed_by_incomplete").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    let five: Vec<serde_json::Value> = (1..=5).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&five), 100);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    // That complete read began twenty minutes ago; a request was made five minutes ago.
    sqlx::query("UPDATE request_site_reads SET read_at = read_at - interval '20 minutes'")
        .execute(&t.pool)
        .await
        .unwrap();
    let mut new = request(6, 1, 2);
    let made = (chrono::Utc::now() - chrono::Duration::minutes(5))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    new["createdAt"] = serde_json::json!(made);
    new["updatedAt"] = serde_json::json!(made);
    // A read without its total lists the five older only.
    recorded.answer(
        Method::Get,
        &format!("{SEERR}/api/v1/request?take=100&skip=0"),
        200,
        &listing(&five).to_string(),
    );
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(report.added, 0);
    // Restored, Seerr lists the six with their total.
    let mut six = vec![new];
    six.extend(five.iter().cloned());
    record_seerr(&recorded, &listing(&six), 100);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(
        added(&t.pool, mark).await,
        vec![(6, Some("request.created"))],
        "the read without its total vouched for nothing"
    );
    t.drop_db().await;
}

/// The 0064 nit: the upgrade takes every intent the portal's login could insert before it. One
/// whose seasons have two dimensions is set failed with its seasons in one list, and from then on
/// such a list is refused as a check.
#[tokio::test]
async fn the_upgrade_takes_an_intent_whose_seasons_have_two_dimensions() {
    let Some(t) = TestDb::bare("intent_shapes").await else {
        return;
    };
    before_0064(&t.pool).await;
    let insert =
        "INSERT INTO request_intents (plex_account_id, display_name, kind, tmdb_id, seasons, title)
                  VALUES (1000009, 'Other Friend', 'show', 1396, ARRAY[[1,2],[3,4]], 'A show')";
    let mut tx = t.pool.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(insert).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    db::migrate(&t.pool).await.expect("the upgrade applies");
    let row: (String, Vec<i32>) = sqlx::query_as("SELECT state, seasons FROM request_intents")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(row, ("failed".to_string(), vec![1, 2, 3, 4]));
    let mut tx = t.pool.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    let refused = sqlx::query(insert).execute(&mut *tx).await;
    let code = refused.err().and_then(|e| {
        e.as_database_error()
            .and_then(|d| d.code())
            .map(|c| c.to_string())
    });
    assert_eq!(code.as_deref(), Some("23514"));
    // The pool closes only once every connection is back.
    tx.rollback().await.unwrap();
    t.drop_db().await;
}

/// S2: Remove waits a bounded time for a pass that holds what it changes, or a portal sign-in
/// that holds an account it removes, then answers 409 and removes nothing.
#[tokio::test]
async fn a_remove_while_a_pass_or_a_sign_in_holds_the_rows_answers_busy() {
    let Some(t) = TestDb::new("remove_busy").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    accounts_held(&t.pool, &journal, &recorded, &site).await;
    let app = routes::router(state_on(&t.pool, journal.clone(), &[], recorded.clone()));
    let named = holds_now(&t.pool, &["accounts"]).await;

    // An accounts pass that is writing.
    let mut pass = t.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM request_site_reads WHERE what = 'accounts' FOR UPDATE")
        .execute(&mut *pass)
        .await
        .unwrap();
    let started = Instant::now();
    let (status, problem) = remove(&app, &named, &OWNER).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert!(started.elapsed() < Duration::from_secs(15));
    pass.rollback().await.unwrap();
    assert_eq!(account_ids(&t.pool).await.len(), 40);

    // A portal sign-in of an account the hold removes.
    let mut sign_in = t.pool.acquire().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(
        VIEWER_KEY.replace("%s", "pg_advisory_lock"),
    ))
    .bind(plex_id(30))
    .execute(&mut *sign_in)
    .await
    .unwrap();
    let (status, problem) = remove(&app, &named, &OWNER).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(account_ids(&t.pool).await.len(), 40);
    sqlx::query(sqlx::AssertSqlSafe(
        VIEWER_KEY.replace("%s", "pg_advisory_unlock"),
    ))
    .bind(plex_id(30))
    .execute(&mut *sign_in)
    .await
    .unwrap();
    drop(sign_in);

    let (status, applied) = remove(&app, &named, &OWNER).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(account_ids(&t.pool).await.len(), 15);
    t.drop_db().await;
}

/// S3: Remove applies the holds the owner was shown, as the bell's item names them: the pass, how
/// many and since when. A hold the item does not name stays; one that changed since answers 409
/// and nothing is removed.
#[tokio::test]
async fn remove_applies_only_the_holds_the_bell_names() {
    let Some(t) = TestDb::new("remove_named").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    accounts_held(&t.pool, &journal, &recorded, &site).await;
    let requests: Vec<serde_json::Value> = (1..=30).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&requests), 100);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    record_seerr(&recorded, &listing(&requests[..10]), 100);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    // The accounts have been held an hour, the requests a moment: the bell names the accounts.
    sqlx::query(
        "UPDATE request_site_reads SET held_since = now() - interval '1 hour'
         WHERE what = 'accounts'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(state_on(&t.pool, journal.clone(), &[], recorded.clone()));
    let named = holds_now(&t.pool, &["accounts"]).await;

    // A hold that changed since the item was read removes nothing.
    let mut stale = named.clone();
    stale["holds"][0]["count"] = serde_json::json!(24);
    let (status, problem) = remove(&app, &stale, &OWNER).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(
        (
            account_ids(&t.pool).await.len(),
            stored_requests(&t.pool).await
        ),
        (40, 30)
    );

    // The item names the accounts alone, and Remove with it removes them alone.
    let ws = get_ok(&app, "/api/v1/workspace").await;
    let item = ws["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "removals")
        .cloned()
        .expect("the bell names the hold");
    assert_eq!(item["detail"], "25 accounts no longer listed");
    assert_eq!(item["holds"], named["holds"]);
    let (status, applied) =
        remove(&app, &serde_json::json!({ "holds": item["holds"] }), &OWNER).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(
        applied,
        serde_json::json!({ "requests": 0, "accounts": 25 })
    );
    assert_eq!(
        (
            account_ids(&t.pool).await.len(),
            stored_requests(&t.pool).await
        ),
        (15, 30)
    );
    assert_eq!(
        holds_now(&t.pool, &["requests"]).await["holds"][0]["count"],
        20,
        "the requests stay held"
    );
    assert_eq!(
        actors_of(&t.pool, "request_account_removed").await,
        vec!["user:owner@example.com".to_string(); 25]
    );
    t.drop_db().await;
}

/// Remove is refused from another site, as a change of viewer access is: a page elsewhere cannot
/// make the owner's browser apply removals.
#[tokio::test]
async fn a_remove_from_another_site_is_refused() {
    let Some(t) = TestDb::new("remove_cross_site").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    accounts_held(&t.pool, &journal, &recorded, &site).await;
    let app = routes::router(state_on(&t.pool, journal.clone(), &[], recorded.clone()));
    let named = holds_now(&t.pool, &["accounts"]).await;
    let elsewhere = [
        ("x-auth-request-email", "owner@example.com"),
        ("origin", "https://elsewhere.example"),
        ("sec-fetch-site", "cross-site"),
    ];
    let (status, problem) = remove(&app, &named, &elsewhere).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert_eq!(account_ids(&t.pool).await.len(), 40);
    let (status, applied) = remove(&app, &named, &OWNER).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(account_ids(&t.pool).await.len(), 15);
    t.drop_db().await;
}

/// S4: a hold lasts ten minutes as well as three reads. A job run by hand three times in a row,
/// or an interval of a minute, does not apply a short listing at once.
#[tokio::test]
async fn a_hold_lasts_ten_minutes_however_quick_the_reads() {
    let Some(t) = TestDb::new("hold_minutes").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    let requests: Vec<serde_json::Value> = (1..=30).map(|id| request(id, 1, 2)).collect();
    record_seerr(&recorded, &listing(&requests), 100);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    record_seerr(&recorded, &listing(&requests[..10]), 100);
    for read in 1..=3 {
        let (_, report) = requests_pass(&t.pool, &journal, &site, config)
            .await
            .unwrap();
        assert_eq!(
            (report.removed, report.held),
            (0, 20),
            "read {read}, seconds after the last"
        );
        assert_eq!(stored_requests(&t.pool).await, 30, "read {read}");
    }
    held_earlier(&t.pool, 10).await;
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!((report.removed, report.held), (20, 0));
    assert_eq!(stored_requests(&t.pool).await, 10);
    t.drop_db().await;
}

/// The rule of F1 holds by ids: a short listing of the same size that lacks other accounts starts
/// the count again (and the ten minutes, N2 of the re-review). Its rows go once it repeats.
#[tokio::test]
async fn another_short_listing_of_the_same_size_starts_the_count_again() {
    let Some(t) = TestDb::new("same_size").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let all = accounts_held(&t.pool, &journal, &recorded, &site).await;
    // Past the time a hold needs: what keeps the rows now is the count alone.
    held_earlier(&t.pool, 10).await;
    let rules = request_rules();
    answer_accounts(&recorded, &all[25..], true);
    for read in 1..=2 {
        let report = users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
        assert_eq!(
            (report.removed, report.held),
            (0, 25),
            "read {read} of the other 15"
        );
        assert_eq!(account_ids(&t.pool).await.len(), 40, "read {read}");
    }
    held_earlier(&t.pool, 10).await;
    let report = users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
    assert_eq!(report.removed, 25, "the third read of the other 15");
    assert_eq!(account_ids(&t.pool).await, (26..=40).collect::<Vec<i64>>());
    t.drop_db().await;
}

/// S5: each account a pass removes is journaled with who it was and what became of its portal
/// access: ended with it, or kept by the owner's grant.
#[tokio::test]
async fn each_removed_account_is_journaled() {
    let Some(t) = TestDb::new("accounts_journaled").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let rules = request_rules();
    let five: Vec<serde_json::Value> = (1..=5).map(account).collect();
    answer_accounts(&recorded, &five, true);
    users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
    rs::set_portal_viewer(&t.pool, plex_id(4), "Friend 4", true)
        .await
        .unwrap();
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    answer_accounts(&recorded, &five[..3], true);
    let report = users_pass(&t.pool, &journal, &site, &rules).await.unwrap();
    assert_eq!(report.removed, 2);
    let mut removed: Vec<(String, String, String, String, String)> =
        core_store::events_after(&t.pool, mark, 100)
            .await
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "request_account_removed")
            .map(|e| {
                let text = |key: &str| e.body[key].as_str().unwrap_or_default().to_string();
                (
                    e.subject_type.clone(),
                    e.subject_id.clone(),
                    e.actor.clone(),
                    text("display_name"),
                    text("portal_access"),
                )
            })
            .collect();
    removed.sort();
    let row = |id: &str, name: &str, access: &str| {
        (
            "account".to_string(),
            id.to_string(),
            "sync:seerr".to_string(),
            name.to_string(),
            access.to_string(),
        )
    };
    assert_eq!(
        removed,
        vec![row("4", "Friend 4", "kept"), row("5", "Friend 5", "ended")]
    );
    t.drop_db().await;
}

/// S6: a read the site did not answer (no connection, none in time) keeps its reason on the title
/// and does not lengthen its wait: an hour of the site down leaves no title waiting a day.
#[tokio::test]
async fn a_read_with_no_answer_does_not_back_off_its_title() {
    use singularr::requests::ratings;
    let Some(t) = TestDb::new("ratings_unanswered").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO discover_items (list, position, kind, tmdb_id, title)
         VALUES ('popular', 0, 'movie', 901, 'Unreachable 901')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let down = Recorded::new();
    down.fail(
        Method::Get,
        "/ratingscombined",
        "connection refused or unreachable",
    );
    let site = seerr_site(&outbound(down.clone()));
    for round in 1..=3 {
        let failed = ratings::warm(&t.pool, site.as_ref())
            .await
            .expect_err("nothing was read");
        assert!(failed.to_string().contains("No connection"), "{failed}");
        let (error, failures, wait) = sqlx::query_as::<_, (String, i32, f64)>(
            "SELECT error, failures, EXTRACT(EPOCH FROM retry_at - now())::float8
             FROM request_rating_sets WHERE tmdb_id = 901",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap();
        assert_eq!(
            (error.as_str(), failures),
            ("No connection", 0),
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

#[tokio::test]
async fn ratings_with_an_answer_keep_the_partial_result_and_the_pause() {
    use singularr::requests::ratings;
    let Some(t) = TestDb::new("ratings_partial_pause").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO discover_items (list, position, kind, tmdb_id, title)
         SELECT 'popular', n - 4201, 'movie', n, 'Movie ' || n FROM generate_series(4201, 4203) n",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let recorded = Recorded::new();
    let path = "/ratingscombined";
    recorded.answer_once(Method::Get, path, 200, r#"{"rt":{"criticsScore":91}}"#, &[]);
    recorded.answer_once(Method::Get, path, 503, "{}", &[]);
    recorded.answer_once(Method::Get, path, 429, "{}", &[("Retry-After", "60")]);
    let site = seerr_site(&outbound(recorded.clone()));
    let line = ratings::warm(&t.pool, site.as_ref()).await.unwrap();
    assert!(
        line.starts_with(
            "1 with scores · 0 without scores · 1 waiting for the next read (Service error)"
        ),
        "{line}"
    );
    assert!(line.contains(" · Ratings reads paused until "), "{line}");
    assert_eq!(recorded.urls_seen().len(), 3);
    t.drop_db().await;
}

/// The last failed read opens a pause. The next refusal does not erase the failure.
#[tokio::test]
async fn ratings_with_no_answer_still_fail_when_the_next_read_is_paused() {
    use singularr::requests::ratings;
    let Some(t) = TestDb::new("ratings_failed_pause").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(Method::Get, "/ratingscombined", 503, "{}");
    let site = seerr_site(&outbound(recorded.clone()));
    for tmdb in 4101..=4104 {
        ratings::refresh(&t.pool, site.as_ref(), TitleKind::Movie, tmdb)
            .await
            .unwrap();
    }
    sqlx::raw_sql(
        "INSERT INTO discover_items (list, position, kind, tmdb_id, title)
         VALUES ('popular', 0, 'movie', 4105, 'Trial'), ('popular', 1, 'movie', 4106, 'Paused')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let failure = ratings::warm(&t.pool, site.as_ref())
        .await
        .expect_err("the only read sent failed")
        .to_string();
    assert!(failure.contains("Publisher ratings not read"), "{failure}");
    assert!(failure.contains("Service error"), "{failure}");
    assert!(
        failure.contains(" · Ratings reads paused until "),
        "{failure}"
    );
    assert!(failure.ends_with(" UTC"), "{failure}");
    assert_eq!(recorded.urls_seen().len(), 5, "the last read was refused");
    t.drop_db().await;
}

/// GitHub #151: ratings reads the site does not answer, past the limit of failures, pause the
/// ratings reads alone. The request and account reads of the same site are still sent and
/// answered, and the ratings job's line names the pause and when it ends.
#[tokio::test]
async fn failing_ratings_reads_pause_the_ratings_alone_and_requests_and_accounts_go_on() {
    use singularr::requests::ratings;
    let Some(t) = TestDb::new("ratings_pause_alone").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    // A gateway answers the ratings reads 503: the providers behind the site are down.
    recorded.answer(Method::Get, "/ratingscombined", 503, "{}");
    for tmdb in 4101..=4105 {
        ratings::refresh(&t.pool, site.as_ref(), TitleKind::Movie, tmdb)
            .await
            .unwrap();
    }
    assert_eq!(recorded.urls_seen().len(), 5);

    record_seerr(&recorded, &listing(&[request(1, 1, 2)]), 100);
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .expect("the request reads go on");
    assert_eq!(report.added, 1);
    answer_accounts(&recorded, &[account(1)], true);
    users_pass(&t.pool, &journal, &site, &request_rules())
        .await
        .expect("the account reads go on");
    assert_eq!(account_ids(&t.pool).await, vec![1]);

    sqlx::raw_sql(
        "INSERT INTO discover_items (list, position, kind, tmdb_id, title)
         VALUES ('popular', 0, 'movie', 4106, 'Paused 4106')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let sent = recorded.urls_seen().len();
    let line = ratings::warm(&t.pool, site.as_ref())
        .await
        .expect("a pause fails no job");
    assert!(line.contains(" · Ratings reads paused until "), "{line}");
    assert!(line.ends_with(" UTC"), "{line}");
    assert_eq!(recorded.urls_seen().len(), sent, "nothing was sent");
    t.drop_db().await;
}

/// The S6 decision: a request Seerr approved and made available between two reads is told as
/// both, the approval and then the availability, once each.
#[tokio::test]
async fn a_request_approved_straight_to_available_is_told_both() {
    let Some(t) = TestDb::new("approved_available").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    let config = PassConfig {
        page_size: 100,
        lookups: 0,
    };
    const HOOK: &str = "https://hooks.example.com/singularr/requests";
    recorded.answer(Method::Post, HOOK, 200, "{}");
    let n = singularr::notify::service::Notifier::new(
        t.pool.clone(),
        journal.clone(),
        outbound(recorded.clone()),
        singularr::core::smtp::recorded::Recorded::new(),
    );
    let channel = n
        .create(
            &serde_json::from_value(serde_json::json!({
                "type": "webhook", "name": "Requests", "settings": { "url": HOOK },
                "events": ["request.created", "request.approved", "request.available"],
            }))
            .unwrap(),
            "user:owner@example.com",
        )
        .await
        .unwrap();
    let mut requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    record_seerr(&recorded, &requests, 100);
    requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 0);

    // 2031 was pending; Seerr approved it and its show is in the library by the next read.
    requests["results"][0]["status"] = serde_json::json!(2);
    requests["results"][0]["media"]["status"] = serde_json::json!(5);
    record_seerr(&recorded, &requests, 100);
    for read in 1..=2 {
        let mark = core_store::latest_event_id(&t.pool).await.unwrap();
        requests_pass(&t.pool, &journal, &site, config)
            .await
            .unwrap();
        let moved = told(&t.pool, mark).await;
        if read == 1 {
            assert_eq!(
                moved,
                vec![
                    (
                        "request_status_changed".to_string(),
                        Some("request.approved")
                    ),
                    (
                        "request_status_changed".to_string(),
                        Some("request.available")
                    ),
                ]
            );
        } else {
            assert!(moved.is_empty(), "read {read}: {moved:?}");
        }
    }
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 2);
    let mut delivered: Vec<String> = n
        .deliveries(Some(channel.id), None, 500)
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.event)
        .collect();
    delivered.reverse();
    assert_eq!(delivered, vec!["request.approved", "request.available"]);
    t.drop_db().await;
}

/// The #151 nit: the ratings job's line counts the titles that wait for their next read, whichever
/// batch failed them, and names each reason kept on them.
#[tokio::test]
async fn the_ratings_line_counts_every_title_waiting_and_names_each_reason() {
    use singularr::requests::ratings;
    let Some(t) = TestDb::new("ratings_waiting").await else {
        return;
    };
    let discover = |from: i64, to: i64| {
        let pool = t.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO discover_items (list, position, kind, tmdb_id, title)
                 SELECT 'popular', n, 'movie', n, 'Discover ' || n FROM generate_series($1, $2) n",
            )
            .bind(from)
            .bind(to)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    discover(701, 704).await;
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    for n in 701..=703 {
        recorded.answer(
            Method::Get,
            &format!("/movie/{n}/ratingscombined"),
            500,
            "{}",
        );
    }
    for n in [704, 706] {
        recorded.answer(
            Method::Get,
            &format!("/movie/{n}/ratingscombined"),
            200,
            r#"{"rt":{"criticsScore":91,"audienceScore":88}}"#,
        );
    }
    recorded.fail(
        Method::Get,
        "/movie/705/ratingscombined",
        "connection refused or unreachable",
    );
    let line = ratings::warm(&t.pool, site.as_ref()).await.unwrap();
    assert_eq!(
        line,
        "1 with scores · 0 without scores · 3 waiting for the next read (Service error)"
    );
    // The next batch reads two other titles: one scores, the site does not answer for the other.
    // The three of the first batch still wait.
    discover(705, 706).await;
    sqlx::query("UPDATE request_rating_windows SET next_batch_at = now()")
        .execute(&t.pool)
        .await
        .unwrap();
    let line = ratings::warm(&t.pool, site.as_ref()).await.unwrap();
    assert_eq!(
        line,
        "1 with scores · 0 without scores · 4 waiting for the next read (Service error, No connection)"
    );
    t.drop_db().await;
}

/// The intents nit: once a portal transaction held a viewer past the wait, the worker leaves that
/// viewer's other intents for the next run without waiting for each.
#[tokio::test]
async fn a_held_viewer_is_skipped_after_its_first_wait() {
    use singularr::requests::intents;
    let Some(t) = TestDb::new("held_viewer").await else {
        return;
    };
    face_data(&t.pool).await;
    let friend = session(&t.pool, 1_000_007).await;
    let other = session(&t.pool, 1_000_009).await;
    let ask = |token: &str, kind: &'static str, tmdb: i64, seasons: &'static [i32]| {
        let pool = t.pool.clone();
        let token = token.to_string();
        async move {
            rs::insert_intent(
                &pool,
                &token,
                &rs::IntentWrite {
                    kind,
                    tmdb_id: tmdb,
                    seasons,
                    episode_number: None,
                    episode_tvdb_id: None,
                    episode_tmdb_id: None,
                    title: Some("A title"),
                    year: Some(2008),
                },
            )
            .await
            .unwrap();
        }
    };
    for tmdb in 1396..=1400 {
        ask(&friend, "show", tmdb, &[1]).await;
    }
    ask(&other, "movie", 603, &[]).await;
    let mut stalled = t.pool.acquire().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(
        VIEWER_KEY.replace("%s", "pg_advisory_lock"),
    ))
    .bind(1_000_007_i64)
    .execute(&mut *stalled)
    .await
    .unwrap();
    let started = Instant::now();
    let handled = tokio::time::timeout(
        Duration::from_secs(60),
        intents::process(&t.pool, &Journal::new(), &request_rules()),
    )
    .await
    .expect("the worker waits a bounded time")
    .unwrap();
    let took = started.elapsed();
    assert_eq!((handled.recorded, handled.waiting), (1, 5));
    assert!(
        took < Duration::from_secs(6),
        "one wait for the held viewer, not one per intent: {took:?}"
    );
    // The pool closes only once every connection is back.
    sqlx::query(sqlx::AssertSqlSafe(
        VIEWER_KEY.replace("%s", "pg_advisory_unlock"),
    ))
    .bind(1_000_007_i64)
    .execute(&mut *stalled)
    .await
    .unwrap();
    drop(stalled);
    t.drop_db().await;
}
