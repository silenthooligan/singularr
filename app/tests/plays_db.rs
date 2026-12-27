//! Database-backed tests of play statistics: the three sources (the media server's sessions and
//! history, and Tautulli) written as one row per play, and the statistics routes end to end.
//!
//! Like `db.rs`, they run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may
//! create databases on, and say so and pass otherwise. Each test makes a database of its own
//! and drops it afterwards. The media server and Tautulli are recorded answers
//! (`tests/fixtures`), sent through the real outbound allowlist.
#![cfg(feature = "ssr")]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Datelike, Utc};
use serde_json::{Value, json};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::core::auth::{self, Caller};
use singularr::core::config::Config;
use singularr::core::journal::Journal;
use singularr::core::model::{Area, Grant, NewApiKey};
use singularr::core::outbound::recorded::Recorded;
use singularr::core::outbound::{Method, Outbound};
use singularr::core::runtime::{self, RunNow, Running, Runtime, Schedule, Timing};
use singularr::core::{db, store as core_store};
use singularr::engines::service::{EngineSet, allowlist, statuses};
use singularr::homemovies::service::HomeMovies;
use singularr::lifecycle::jobs as runtime_jobs;
use singularr::lifecycle::plex_runtime::Lease;
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::plays::model::{PlayRecord, from_history_play, from_server_play};
use singularr::plays::service::{self as plays, PlaysDeps};
use singularr::policy::ActivePolicy;
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const PLEX: &str = "http://10.0.0.30:32400";
const TAUTULLI: &str = "http://10.0.0.50:8181";
const KEY: &str = "f00dfeedf00dfeedf00dfeedf00dfeed";
/// The id Tautulli knows the media server's owner by, in the fixtures.
const OWNER_IN_TAUTULLI: i64 = 16_289_551;

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A database of its own for one test, dropped when the test ends.
struct TestDb {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDb {
    /// `None` when no test server is configured.
    async fn new(test: &str) -> Option<TestDb> {
        let t = TestDb::bare(test).await?;
        db::migrate(&t.pool).await.expect("the migrations apply");
        Some(t)
    }

    /// A database of its own with no migration applied: a test of a migration applies them.
    async fn bare(test: &str) -> Option<TestDb> {
        let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
            // The gate sets SINGULARR_TEST_DATABASE=required: a skip fails there.
            assert!(
                std::env::var("SINGULARR_TEST_DATABASE").as_deref() != Ok("required"),
                "{test}: no SINGULARR_TEST_DATABASE_URL (SINGULARR_TEST_DATABASE=required)"
            );
            eprintln!(
                "{test}: skipped, SINGULARR_TEST_DATABASE_URL is not set (see tools/gate.sh)"
            );
            return None;
        };
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("the test database server is reachable");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "mq_{test}_{:x}",
            nanos ^ ((std::process::id() as u128) << 64)
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .expect("create the test database");
        let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&format!("{base}/{name}"))
            .await
            .expect("connect to the test database");
        Some(TestDb { pool, admin, name })
    }

    /// The address of this database, for a process of its own (a Plex runtime's lease).
    fn url(&self) -> String {
        let admin = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
        let base = admin.rsplit_once('/').map(|(b, _)| b).unwrap_or(&admin);
        format!("{base}/{}", self.name)
    }

    async fn drop_db(self) {
        self.pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

fn env(extra: &[(&'static str, &'static str)]) -> BTreeMap<&'static str, &'static str> {
    let mut env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", "plex-token"),
        ("TAUTULLI_URL", TAUTULLI),
        ("TAUTULLI_API_KEY", KEY),
    ]);
    env.extend(extra.iter().copied());
    env
}

/// The plays passes over a test database, the media server and Tautulli answering from
/// `recorded`.
fn make_deps(pool: &PgPool, recorded: &Arc<Recorded>) -> PlaysDeps {
    let env = env(&[]);
    let config = Config::from(&env).unwrap();
    let out = Outbound::with_transport(allowlist(&config).unwrap(), recorded.clone());
    PlaysDeps::new(
        pool.clone(),
        Journal::new(),
        Arc::new(EngineSet::from_config(&config, &out)),
        Arc::new(Settings::new(&config, &env, None)),
    )
}

/// The machine identifier of the fixtures' Plex server (`plex_root.json`), and another server's.
const MACHINE: &str = "0123456789abcdef";
const OTHER_MACHINE: &str = "fedcba9876543210";

/// The Plex server says which server it is: `machine`.
fn record_identity(recorded: &Recorded, machine: &str) {
    let mut root: Value = serde_json::from_str(&fixture("plex_root.json")).unwrap();
    root["MediaContainer"]["machineIdentifier"] = json!(machine);
    recorded.answer(Method::Get, &format!("{PLEX}/"), 200, &root.to_string());
}

fn record_server(recorded: &Recorded) {
    record_identity(recorded, MACHINE);
    let at = |path: &str| format!("{PLEX}{path}");
    recorded.answer(
        Method::Get,
        &at("/status/sessions/history/all"),
        200,
        &fixture("plex_history.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/accounts"),
        200,
        &fixture("plex_accounts.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/devices"),
        200,
        &fixture("plex_devices.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/status/sessions"),
        200,
        &fixture("plex_sessions_idle.json"),
    );
}

fn record_tautulli(recorded: &Recorded) {
    recorded.answer(
        Method::Get,
        "cmd=get_tautulli_info",
        200,
        "{\"response\": {\"result\": \"success\", \"message\": null, \"data\": {\"tautulli_version\": \"v2.15.2\"}}}",
    );
    recorded.answer(
        Method::Get,
        "cmd=get_users",
        200,
        &fixture("tautulli_users.json"),
    );
    recorded.answer(
        Method::Get,
        "cmd=get_history",
        200,
        &fixture("tautulli_history.json"),
    );
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM plays")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// One play by a source's id: (history id, Tautulli id, account, name, started, watched,
/// decision, local, player).
type Row = (
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    i64,
    Option<i32>,
    Option<String>,
    Option<bool>,
    Option<String>,
);

async fn by_history(pool: &PgPool, id: i64) -> Row {
    sqlx::query_as(
        "SELECT history_id, tautulli_id, account_id, account_name,
                EXTRACT(EPOCH FROM started_at)::bigint, watched_secs, decision, local, player
         FROM plays WHERE history_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn by_tautulli(pool: &PgPool, id: i64) -> Row {
    sqlx::query_as(
        "SELECT history_id, tautulli_id, account_id, account_name,
                EXTRACT(EPOCH FROM started_at)::bigint, watched_secs, decision, local, player
         FROM plays WHERE tautulli_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_server_history_and_tautulli_make_one_row_per_play() {
    let Some(t) = TestDb::new("plays_sources").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    record_tautulli(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let history = deps.engines.play_history.clone().unwrap();

    // The media server's history: every entry a play, without durations or delivery.
    let said = plays::server_history_pass(&deps, &server).await.unwrap();
    assert_eq!(said, "40 entries, 40 new plays");
    assert_eq!(count(&t.pool).await, 40);
    let odyssey = by_history(&t.pool, 8692).await;
    assert_eq!(
        (odyssey.2, odyssey.4, odyssey.5, odyssey.6.clone()),
        (Some(108_218_570), 1_795_488_084, None, None)
    );
    // The name is the media server's, the player its device's.
    assert!(odyssey.3.is_some());
    assert!(odyssey.8.is_some());
    // Read again, nothing is added: the newest entry read is kept, and an entry read anew is
    // the play it was.
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "No new entries"
    );
    sqlx::query("DELETE FROM play_sources")
        .execute(&t.pool)
        .await
        .unwrap();
    plays::server_history_pass(&deps, &server).await.unwrap();
    assert_eq!(count(&t.pool).await, 40);

    // Tautulli: 27 of its 40 plays are plays the server's history knows, and stay one row
    // each; 13 are plays the history does not list (not finished, or older).
    let ok = plays::tautulli_pass(&deps, &history, true).await.unwrap();
    assert_eq!(ok.version.as_deref(), Some("v2.15.2"));
    assert_eq!(count(&t.pool).await, 53);
    assert_eq!(ok.counts["plays"], 40);
    assert_eq!(ok.counts["new"], 13);
    // One play known to both: Tautulli's times and delivery, the server's name for the person.
    let both = by_history(&t.pool, 8692).await;
    assert_eq!(
        (both.1, both.4, both.5, both.6.as_deref(), both.7),
        (
            Some(6679),
            1_795_395_674,
            Some(10_143),
            Some("direct play"),
            Some(false)
        )
    );
    assert_eq!(both.3, odyssey.3, "the server's name stays");
    // The owner as Tautulli names them is the server's owner account, and their play is one.
    let owner = by_tautulli(&t.pool, 6671).await;
    assert_eq!((owner.0, owner.2), (Some(8690), Some(1)));
    // A play Tautulli alone knows: not finished, so the server never marked it played.
    let open = by_tautulli(&t.pool, 6680).await;
    assert_eq!((open.0, open.6.as_deref()), (None, Some("transcode")));
    // Addresses are kept by default: each play Tautulli told of has its own, with its device and
    // its connection. Every play is the Plex server's.
    let kept: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE address IS NOT NULL),
                count(*) FILTER (WHERE device_id IS NOT NULL AND secure AND NOT relayed),
                count(*) FILTER (WHERE server_kind = 'plex')
         FROM plays",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(kept, (40, 40, 53));
    let one: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT address, product FROM plays WHERE tautulli_id = 6679")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert!(
        one.0
            .as_deref()
            .is_some_and(|a| a.starts_with("198.51.100."))
    );
    assert!(one.1.is_some());
    // The import run again adds nothing and changes nothing.
    let again = plays::tautulli_pass(&deps, &history, true).await.unwrap();
    assert_eq!(again.counts["new"], 0);
    assert_eq!(count(&t.pool).await, 53);
    // Turned off, the housekeeping forgets every address: the plays' own and those in the
    // sources' records.
    sqlx::query(
        "INSERT INTO settings (scope, key, value, saved_by)
         VALUES ('instance', 'jobs.plays.keepAddresses', 'false', 'test')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    deps.settings.reload(&t.pool).await.unwrap();
    assert!(!plays::keep_addresses(&deps.settings));
    plays::housekeeping(&deps).await.unwrap();
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM plays WHERE address IS NOT NULL OR raw #> '{tautulli,ip_address}' IS NOT NULL",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
    // And a play read while it is off keeps none.
    plays::tautulli_pass(&deps, &history, true).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM plays WHERE address IS NOT NULL")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    // An ordinary pass reads the newest days only.
    plays::tautulli_pass(&deps, &history, false).await.unwrap();
    assert!(
        recorded
            .urls_seen()
            .iter()
            .any(|u| u.contains("cmd=get_history") && u.contains("after=2026-11-"))
    );
    assert_eq!(count(&t.pool).await, 53);
    // Toward both, GET alone; Tautulli's key travels only in its own calls.
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
    assert!(
        recorded
            .urls_seen()
            .iter()
            .all(|u| u.starts_with(TAUTULLI) || !u.contains(KEY))
    );
    t.drop_db().await;
}

/// A session of the media server, playing or paused, `offset` seconds in.
fn session(state: &str, offset: i64) -> String {
    serde_json::json!({"MediaContainer": {"size": 1, "Metadata": [{
        "type": "movie", "title": "National Treasure: Book of Secrets", "ratingKey": "72171",
        "year": 2007, "librarySectionID": "1", "sessionKey": "12", "duration": 7_480_000,
        "viewOffset": offset * 1000,
        "User": {"id": "1", "title": "person-27"},
        "Player": {"title": "device-446", "state": state, "device": "SHIELD Android TV",
                   "platform": "Android", "product": "Plex for Android (TV)", "local": false,
                   "version": "10.24.0.1234", "platformVersion": "11",
                   "machineIdentifier": "device-446-id", "secure": true, "relayed": false,
                   "address": "10.0.0.9", "remotePublicAddress": "198.51.100.98"},
        "Session": {"id": "abc-123", "bandwidth": 20000, "location": "wan"},
        "Media": [{"videoResolution": "1080", "bitrate": 18000, "videoCodec": "h264",
                   "audioCodec": "eac3", "audioChannels": 6, "container": "mkv",
                   "selected": true}]
    }]}})
    .to_string()
}

#[tokio::test]
async fn current_streams_history_starts_at_workspace_midnight() {
    let Some(t) = TestDb::new("streams_history").await else {
        return;
    };
    let app = app(&t.pool, &Journal::new(), &Recorded::new());
    // Select a non-UTC zone well away from a day change while this test runs.
    let zone = if (14..=15).contains(&chrono::Timelike::hour(&Utc::now())) {
        "Pacific/Honolulu"
    } else {
        "Asia/Tokyo"
    };
    let (status, saved) = owner_send(
        &app,
        "PATCH",
        "/api/v1/settings",
        json!({"values":{"general.timeZone":zone}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    sqlx::query(
        "INSERT INTO plays (server, kind, title, started_at)
         SELECT 'plex', 'movie', 'Play ' || n,
            (date_trunc('day', now() AT TIME ZONE $1) - n * interval '1 second') AT TIME ZONE $1
         FROM unnest(ARRAY[0,1,518400,518401]) n",
    )
    .bind(zone)
    .execute(&t.pool)
    .await
    .unwrap();
    for (days, count) in [(1, 1), (7, 3)] {
        let path = format!("/api/v1/stats/plays?server=plex&kind=movie&days={days}");
        let history = owner_get(&app, &path).await;
        assert_eq!(history["total"], count, "{history}");
    }
    t.drop_db().await;
}

#[tokio::test]
async fn live_sessions_distinguish_empty_partial_and_recovered_servers() {
    let Some(t) = TestDb::new("live_sources").await else {
        return;
    };
    let recorded = Recorded::new();
    let first = format!("{PLEX}/status/sessions");
    let second = "http://10.0.0.31:32400";
    let east = format!("{second}/status/sessions");
    let none = r#"{"MediaContainer":{"size":0,"Metadata":[]}}"#;
    recorded.answer(Method::Get, &first, 200, none);
    recorded.answer(Method::Get, &east, 502, "unavailable");
    let journal = Journal::new();
    let app = app_with_servers(&t.pool, &journal, &recorded, Some(second)).0;
    let path = "/api/v1/server/sessions";
    let reading = owner_get(&app, path).await;
    assert_eq!(reading["sessions"], json!([]));
    assert_eq!(
        reading["sources"],
        json!([{"id":"plex","available":true},{"id":"east","available":false}])
    );
    for body in [
        "{}",
        r#"{"MediaContainer":{}}"#,
        r#"{"MediaContainer":{"size":"1"}}"#,
        r#"{"MediaContainer":{"size":1,"Metadata":[]}}"#,
        r#"{"MediaContainer":{"size":"bad","Metadata":[]}}"#,
    ] {
        recorded.answer(Method::Get, &east, 200, body);
        let malformed = owner_get(&app, path).await;
        assert_eq!(malformed["sources"][1]["available"], false, "{body}");
    }
    recorded.answer(Method::Get, &east, 200, r#"{"MediaContainer":{"size":0}}"#);
    let idle = owner_get(&app, path).await;
    assert_eq!(idle["sources"][1]["available"], true);
    assert_eq!(idle["sessions"], json!([]));
    recorded.answer(Method::Get, &east, 200, &session("paused", 12));
    let reading = owner_get(&app, path).await;
    assert_eq!(reading["sources"][1]["available"], true);
    assert_eq!(reading["sessions"][0]["server"], "east");
    assert_eq!(reading["sessions"][0]["state"], "paused");
    recorded.answer(Method::Get, &first, 502, "unavailable");
    recorded.answer(Method::Get, &east, 502, "unavailable");
    assert_eq!(get(&app, path, &[OWNER]).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(get(&app, path, &[]).await.0, StatusCode::UNAUTHORIZED);
    t.drop_db().await;
}

#[tokio::test]
async fn live_session_posters_are_private_and_do_not_follow_connection_replacement() {
    let Some(t) = TestDb::new("live_poster").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let make = |endpoint: &str| {
        recorded.answer(
            Method::Get,
            &format!("{endpoint}/status/sessions"),
            200,
            &session("playing", 12),
        );
        app_with_servers(&t.pool, &journal, &recorded, Some(endpoint)).0
    };
    let png = include_bytes!("fixtures/native_poster.png");
    recorded.answer_bytes_with(
        Method::Get,
        "/photo/:/transcode",
        200,
        png,
        &[("content-type", "image/png")],
    );
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions"),
        200,
        r#"{"MediaContainer":{"size":0}}"#,
    );
    let path = "/api/v1/server/sessions";
    let app = make("http://10.0.0.31:32400");
    let reading = owner_get(&app, path).await;
    let row = &reading["sessions"][0];
    assert_eq!(row["server"], "east");
    assert_eq!(row["offsetMs"], 12000);
    assert_eq!(row["durationMs"], 7480000);
    let poster = row["poster"].as_str().unwrap();
    assert!(poster.starts_with("/api/v1/server/sessions/"));
    assert_eq!(get(&app, poster, &[]).await.0, StatusCode::UNAUTHORIZED);
    let response = app
        .oneshot(
            Request::builder()
                .uri(poster)
                .header(OWNER.0, OWNER.1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(
        response.headers()["content-security-policy"],
        "default-src 'none'"
    );
    let bytes = axum::body::to_bytes(response.into_body(), png.len())
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), png);

    let replica = make("http://10.0.0.31:32400");
    assert_eq!(get(&replica, poster, &[OWNER]).await.0, StatusCode::OK);
    let replaced = make("http://10.0.0.32:32400");
    let now = owner_get(&replaced, path).await;
    let current = now["sessions"][0]["poster"].as_str().unwrap();
    assert_ne!(current, poster);
    assert_eq!(
        get(&replaced, poster, &[OWNER]).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get(&replaced, current, &[OWNER]).await.0, StatusCode::OK);
    t.drop_db().await;
}

#[tokio::test]
async fn live_sessions_share_delivery_but_only_the_owner_sees_a_retained_network() {
    let Some(t) = TestDb::new("plays_session_privacy").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions"),
        200,
        &session("playing", 60),
    );
    let journal = Journal::new();
    let app = app(&t.pool, &journal, &recorded);
    let key = auth::create_key(
        &t.pool,
        &journal,
        &Caller::Owner {
            email: OWNER.1.into(),
        },
        &NewApiKey {
            name: "full operator".into(),
            grants: Area::EACH.into_iter().map(Grant::whole).collect(),
        },
        &[],
    )
    .await
    .unwrap();
    let path = "/api/v1/server/sessions";
    let (status, delegated) = get(
        &app,
        path,
        &[("authorization", &format!("Bearer {}", key.secret))],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let owner = owner_get(&app, path).await;
    assert_eq!(owner["sessions"][0]["network"], "outside");
    assert_eq!(owner["sessions"][0]["server"], "plex");
    assert_eq!(owner["sources"], json!([{"id":"plex","available":true}]));
    assert_eq!(
        delegated["sessions"][0]["title"],
        owner["sessions"][0]["title"]
    );
    assert_eq!(delegated["sessions"][0]["bandwidth"], 20000);
    assert!(delegated["sessions"][0]["network"].is_null());
    let (status, saved) = owner_send(
        &app,
        "PATCH",
        "/api/v1/settings",
        json!({"values": {"jobs.plays.keepAddresses": false}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let hidden = owner_get(&app, path).await;
    assert_eq!(hidden["sessions"][0]["bandwidth"], 20000);
    assert!(hidden["sessions"][0]["network"].is_null());
}

/// Who watches what now is the `stats` grant's: a key without it, every other area granted, is
/// refused the live sessions and reads the home page without a person or a player; a key with
/// it reads both whole, as the owner does.
#[tokio::test]
async fn who_watches_now_needs_the_stats_grant() {
    let Some(t) = TestDb::new("plays_session_grant").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions"),
        200,
        &session("playing", 60),
    );
    let journal = Journal::new();
    let app = app(&t.pool, &journal, &recorded);
    let owner = Caller::Owner {
        email: OWNER.1.into(),
    };
    let mut bearer = BTreeMap::new();
    for (name, grants) in [
        (
            "without stats",
            Area::EACH
                .into_iter()
                .filter(|a| *a != Area::Stats)
                .map(Grant::whole)
                .collect::<Vec<_>>(),
        ),
        ("stats", vec![Grant::whole(Area::Stats)]),
    ] {
        let key = auth::create_key(
            &t.pool,
            &journal,
            &owner,
            &NewApiKey {
                name: name.into(),
                grants,
            },
            &[],
        )
        .await
        .unwrap();
        bearer.insert(name, format!("Bearer {}", key.secret));
    }
    let sessions = "/api/v1/server/sessions";
    let as_key = |name: &str| [("authorization", bearer[name].clone())];

    let [(h, v)] = as_key("without stats");
    let (status, refused) = get(&app, sessions, &[(h, v.as_str())]).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "singularr.forbidden");
    let (status, home) = get(&app, "/api/v1/home", &[(h, v.as_str())]).await;
    assert_eq!(status, StatusCode::OK, "{home}");
    let playing = &home["nowPlaying"][0];
    assert!(playing["title"]["title"].is_string(), "{home}");
    assert!(
        playing["user"].is_null() && playing["player"].is_null(),
        "{home}"
    );

    let mine = owner_get(&app, sessions).await;
    let poster = mine["sessions"][0]["poster"].as_str().unwrap();
    assert_eq!(
        get(&app, poster, &[(h, v.as_str())]).await.0,
        StatusCode::FORBIDDEN
    );
    assert!(mine["sessions"][0]["person"].is_string(), "{mine}");
    let my_home = owner_get(&app, "/api/v1/home").await;
    assert!(
        my_home["nowPlaying"][0]["user"]["name"].is_string(),
        "{my_home}"
    );
    assert!(my_home["nowPlaying"][0]["player"].is_string(), "{my_home}");

    let [(h, v)] = as_key("stats");
    let (status, granted) = get(&app, sessions, &[(h, v.as_str())]).await;
    assert_eq!(status, StatusCode::OK, "{granted}");
    assert_eq!(
        granted["sessions"][0]["person"],
        mine["sessions"][0]["person"]
    );
    let (status, home) = get(&app, "/api/v1/home", &[(h, v.as_str())]).await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert_eq!(
        (
            &home["nowPlaying"][0]["user"],
            &home["nowPlaying"][0]["player"]
        ),
        (
            &my_home["nowPlaying"][0]["user"],
            &my_home["nowPlaying"][0]["player"]
        )
    );
    t.drop_db().await;
}

#[tokio::test]
async fn a_session_is_one_play_from_start_through_a_pause_to_its_end() {
    let Some(t) = TestDb::new("plays_live").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let mut follower = singularr::plays::model::Follower::default();
    let mut files = std::collections::HashMap::new();

    assert_eq!(
        plays::live_pass(&deps, &server, &mut follower, &mut files)
            .await
            .unwrap(),
        1
    );
    type Live = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<bool>,
        Option<String>,
        bool,
        Option<f64>,
    );
    let read = || async {
        sqlx::query_as::<_, Live>(
            "SELECT session_id, decision, source_resolution, local, address,
                    stopped_at IS NOT NULL, progress
             FROM plays",
        )
        .fetch_all(&t.pool)
        .await
        .unwrap()
    };
    let rows = read().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (
            rows[0].0.as_deref(),
            rows[0].1.as_deref(),
            rows[0].2.as_deref(),
            rows[0].3,
            rows[0].4.clone(),
            rows[0].5
        ),
        (
            Some("abc-123"),
            Some("direct play"),
            Some("1080p"),
            Some(false),
            Some("198.51.100.98".to_string()),
            false
        )
    );
    // The player's app and platform with their versions, the device, the connection and the
    // file. It played directly: the file is what was sent.
    type Player = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<bool>,
        Option<bool>,
        Option<i64>,
    );
    let player: Player = sqlx::query_as(
        "SELECT server_kind, product_version, platform_version, device_id, secure, relayed,
                bandwidth
         FROM plays",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        player,
        (
            Some("plex".to_string()),
            Some("10.24.0.1234".to_string()),
            Some("11".to_string()),
            Some("device-446-id".to_string()),
            Some(true),
            Some(false),
            Some(20000)
        )
    );
    type File = (
        Option<String>,
        Option<String>,
        Option<i32>,
        Option<String>,
        Option<String>,
        Option<String>,
        Vec<String>,
    );
    let file: File = sqlx::query_as(
        "SELECT source_video_codec, source_audio_codec, source_audio_channels, source_container,
                stream_video_codec, stream_container, transcode_reasons
         FROM plays",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        file,
        (
            Some("h264".to_string()),
            Some("eac3".to_string()),
            Some(6),
            Some("mkv".to_string()),
            Some("h264".to_string()),
            Some("mkv".to_string()),
            Vec::new()
        )
    );
    // The sessions route says how the stream is delivered, and what it takes.
    let routes = app(&t.pool, &deps.journal, &recorded);
    let now = owner_get(&routes, "/api/v1/server/sessions").await;
    let first = &now["sessions"][0];
    assert_eq!(first["delivery"]["video"], "direct play");
    assert_eq!(first["delivery"]["stream"]["resolution"], "1080p");
    assert_eq!(
        (first["bandwidth"].clone(), first["network"].clone()),
        (json!(20000), json!("outside"))
    );
    // Paused, further in: the same play.
    recorded.answer(Method::Get, &sessions, 200, &session("paused", 600));
    plays::live_pass(&deps, &server, &mut follower, &mut files)
        .await
        .unwrap();
    let rows = read().await;
    assert_eq!((rows.len(), rows[0].5), (1, false));
    assert!(rows[0].6.unwrap() > 7.0);
    // Gone: the play ended.
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    assert_eq!(
        plays::live_pass(&deps, &server, &mut follower, &mut files)
            .await
            .unwrap(),
        0
    );
    let rows = read().await;
    assert_eq!((rows.len(), rows[0].5), (1, true));
    // The session's own record is kept whole, the player's addresses with it while the setting
    // keeps them.
    let raw: serde_json::Value = sqlx::query_scalar("SELECT raw FROM plays")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(raw["live"]["Session"]["id"], "abc-123");
    assert_eq!(
        raw["live"]["Player"]["remotePublicAddress"],
        "198.51.100.98"
    );
    // The history shows it with its server, its player and its address. Without a location
    // database a public address has no place.
    let history = owner_get(&routes, "/api/v1/stats/plays").await;
    let play = &history["plays"][0];
    assert_eq!(
        play["server"],
        json!({"id": "plex", "kind": "plex", "name": "Plex"})
    );
    assert_eq!(
        (
            play["address"].clone(),
            play["location"]["label"].clone(),
            play["location"]["local"].clone()
        ),
        (json!("198.51.100.98"), Value::Null, json!(false))
    );
    assert_eq!(
        (
            play["productVersion"].clone(),
            play["platformVersion"].clone(),
            play["secure"].clone(),
            play["relayed"].clone(),
            play["bandwidth"].clone()
        ),
        (
            json!("10.24.0.1234"),
            json!("11"),
            json!(true),
            json!(false),
            json!(20000)
        )
    );
    assert_eq!(
        play["delivery"]["source"],
        json!({"resolution": "1080p", "bitrate": 18000, "videoCodec": "h264",
               "audioCodec": "eac3", "audioChannels": 6, "container": "mkv"})
    );
    assert!(play["delivery"].get("reasons").is_none());

    // Tautulli tells of the same sitting later: still one play, with its times.
    let (start, stop): (i64, i64) = sqlx::query_as(
        "SELECT EXTRACT(EPOCH FROM started_at)::bigint, EXTRACT(EPOCH FROM stopped_at)::bigint
         FROM plays",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let row = serde_json::json!({
        "id": 9001, "reference_id": 9001, "user_id": OWNER_IN_TAUTULLI, "friendly_name": "owner",
        "rating_key": 72171, "media_type": "movie", "title": "National Treasure: Book of Secrets",
        "started": start - 20, "stopped": stop + 20, "play_duration": 540, "paused_counter": 40,
        "percent_complete": 8, "player": "device-446", "platform": "Android",
        "transcode_decision": "direct play", "location": "wan", "ip_address": "198.51.100.98"
    });
    let play = singularr::engines::tautulli::history_play(&row).unwrap();
    let done = plays::absorb_all(
        &deps,
        vec![from_history_play("plex", &play, Some(OWNER_IN_TAUTULLI))],
    )
    .await
    .unwrap();
    assert_eq!((done.new, done.changed), (0, 1));
    assert_eq!(count(&t.pool).await, 1);
    let merged = by_tautulli(&t.pool, 9001).await;
    assert_eq!((merged.4, merged.5), (start - 20, Some(540)));
    t.drop_db().await;
}

#[tokio::test]
async fn incomplete_tautulli_rows_do_not_hide_later_pages_and_broken_pages_fail_the_pass() {
    let Some(t) = TestDb::new("plays_history_pages").await else {
        return;
    };
    let recorded = Recorded::new();
    record_tautulli(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let history = deps.engines.play_history.clone().unwrap();
    let page = |rows: Vec<Value>| {
        json!({"response":{"result":"success","data":{"recordsFiltered":1001,"data": rows}}})
            .to_string()
    };
    recorded.answer_once(
        Method::Get,
        "&start=0&",
        200,
        &page(vec![Value::Null; plays::TAUTULLI_PAGE as usize]),
        &[],
    );
    recorded.answer_once(Method::Get, "&start=1000&", 200, &page(vec![json!({"row_id": 122, "started": 1700000000,"title":"Found on the next page","media_type":"movie"})]), &[]);
    let pass = plays::tautulli_pass(&deps, &history, true).await.unwrap();
    assert_eq!(pass.counts["read"], 1);
    assert_eq!(pass.counts["new"], 1);
    assert_eq!(count(&t.pool).await, 1);

    recorded.answer_once(
        Method::Get,
        "&start=0&",
        200,
        r#"{"response":{"result":"success","data":{}}}"#,
        &[],
    );
    let error = plays::tautulli_pass(&deps, &history, true)
        .await
        .unwrap_err();
    assert!(
        error.contains("missing or invalid data in get_history"),
        "{error}"
    );
    t.drop_db().await;
}

#[tokio::test]
async fn the_tautulli_key_is_never_in_an_error_or_the_journal() {
    let Some(t) = TestDb::new("plays_key").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "cmd=get_tautulli_info",
        200,
        &format!(
            "{{\"response\": {{\"result\": \"error\", \"message\": \"Invalid apikey {KEY}\", \"data\": {{}}}}}}"
        ),
    );
    let deps = make_deps(&t.pool, &recorded);
    let history = deps.engines.play_history.clone().unwrap();
    let outcome = plays::tautulli_pass(&deps, &history, true).await;
    let error = outcome.clone().unwrap_err();
    assert!(!error.contains(KEY), "{error}");
    deps.engines
        .report(&t.pool, &deps.journal, history.id(), "plays", outcome)
        .await
        .unwrap();
    // A failing answer, then no answer at all.
    let failing = Recorded::new();
    failing.answer(Method::Get, "cmd=get_tautulli_info", 502, "bad gateway");
    let other = make_deps(&t.pool, &failing);
    let other_history = other.engines.play_history.clone().unwrap();
    let again = plays::tautulli_pass(&other, &other_history, true).await;
    assert!(!again.clone().unwrap_err().contains(KEY));
    deps.engines
        .report(&t.pool, &deps.journal, history.id(), "plays", again)
        .await
        .unwrap();
    let events = core_store::events_after(&t.pool, 0, 1000).await.unwrap();
    assert!(events.iter().any(|e| e.kind == "engine_down"));
    for e in &events {
        let text = serde_json::to_string(e).unwrap();
        assert!(!text.contains(KEY), "{text}");
    }
    let state = statuses(&t.pool, &deps.engines).await.unwrap();
    let tautulli = state.iter().find(|s| s.engine == "tautulli").unwrap();
    let last = tautulli.last_error.clone().unwrap_or_default();
    assert!(!last.is_empty() && !last.contains(KEY), "{last}");
    t.drop_db().await;
}

// The routes ---------------------------------------------------------------------------------------

const OWNER: (&str, &str) = ("x-auth-request-email", "owner@example.com");

/// The application state over a test database, its integrations answering from `recorded`.
fn app(pool: &PgPool, journal: &Journal, recorded: &Arc<Recorded>) -> axum::Router {
    app_with(pool, journal, recorded).0
}

/// [`app`], with its integrations: the location database they hold is the one the routes read.
fn app_with(
    pool: &PgPool,
    journal: &Journal,
    recorded: &Arc<Recorded>,
) -> (axum::Router, Arc<EngineSet>) {
    app_with_servers(pool, journal, recorded, None)
}

fn app_with_servers(
    pool: &PgPool,
    journal: &Journal,
    recorded: &Arc<Recorded>,
    second: Option<&str>,
) -> (axum::Router, Arc<EngineSet>) {
    let env = env(&[("SINGULARR_TMDB_TOKEN", "tmdb-token")]);
    let mut config = Config::from(&env).unwrap();
    if let Some(url) = second {
        let mut east = config.media_servers[0].clone();
        east.id = "east".into();
        east.url = Some(url.into());
        config.media_servers.push(east);
    }
    let out = Outbound::with_transport(allowlist(&config).unwrap(), recorded.clone());
    let settings = Arc::new(Settings::new(&config, &env, None));
    let engines = Arc::new(EngineSet::from_config(&config, &out));
    let router = routes::router(AppState::new(Inner {
        engines: engines.clone(),
        metadata: Arc::new(ProviderSet::from_config(&config, &out).with_locale(settings.locale())),
        owners: singularr::core::identity::Allowlist::parse(&config.bootstrap.owner_emails),
        requests: Arc::new(Requests::new(&config.request_rules)),
        music: Arc::new(MusicLibrary::new("/media/music")),
        home_movies: Arc::new(HomeMovies::new("/media/homemovies", "/media/videos")),
        settings,
        pages: Default::default(),
        native_searches: Default::default(),
        guides: Default::default(),
        search: Arc::new(singularr::search::Search::new(pool.clone(), &config, &out)),
        notify: singularr::notify::service::Notifier::new(
            pool.clone(),
            journal.clone(),
            out.clone(),
            singularr::core::smtp::recorded::Recorded::new(),
        ),
        config,
        pool: pool.clone(),
        journal: journal.clone(),
        policy: singularr::policy::PolicyCell::handle(ActivePolicy::builtin()),
    }));
    (router, engines)
}

async fn get(app: &axum::Router, path: &str, headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let mut req = Request::builder().method("GET").uri(path);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// A call as the owner with a JSON body: its status and its answer.
async fn owner_send(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(OWNER.0, OWNER.1)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn owner_get(app: &axum::Router, path: &str) -> Value {
    let (status, body) = get(app, path, &[OWNER]).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body
}

/// A play as Tautulli would tell it: `minutes` long from `start`, every minute watched.
#[allow(clippy::too_many_arguments)]
fn sitting(
    id: i64,
    account: i64,
    name: &str,
    item: (&str, &str, &str),
    show: Option<(&str, &str, i32, i32)>,
    start: DateTime<Utc>,
    minutes: i64,
    how: (&str, &str, &str, &str),
) -> PlayRecord {
    let (kind, key, title) = item;
    let (decision, location, platform, player) = how;
    let mut row = json!({
        "id": id, "reference_id": id, "user_id": account, "friendly_name": name,
        "rating_key": key, "media_type": kind, "title": title,
        "started": start.timestamp(), "stopped": start.timestamp() + minutes * 60,
        "play_duration": minutes * 60, "paused_counter": 0, "percent_complete": 90,
        "player": player, "platform": platform, "transcode_decision": decision,
        "location": location
    });
    if let Some((show_title, show_key, season, number)) = show {
        row["grandparent_title"] = json!(show_title);
        row["grandparent_rating_key"] = json!(show_key);
        row["parent_media_index"] = json!(season);
        row["media_index"] = json!(number);
    }
    from_history_play(
        "plex",
        &singularr::engines::tautulli::history_play(&row).unwrap(),
        None,
    )
}

/// Six plays: two people on one movie at once yesterday, two episodes of a show three days
/// ago, the movie in the server's history alone ten days ago, and a movie forty days ago.
async fn known_plays(deps: &PlaysDeps) -> DateTime<Utc> {
    let today = Utc::now().date_naive();
    let at = |days: i64, hour: u32| {
        (today - chrono::Duration::days(days))
            .and_hms_opt(hour, 0, 0)
            .unwrap()
            .and_utc()
    };
    let movie = ("movie", "100", "Movie A");
    let entry = json!({
        "historyKey": "/status/sessions/history/77", "ratingKey": "100", "type": "movie",
        "title": "Movie A", "viewedAt": at(10, 12).timestamp(), "accountID": 1
    });
    let names = HashMap::from([(1, "owner".to_string())]);
    let records = vec![
        sitting(
            1,
            1,
            "owner",
            movie,
            None,
            at(1, 20),
            120,
            ("direct play", "lan", "Android", "TV"),
        ),
        sitting(
            2,
            2,
            "friend",
            movie,
            None,
            at(1, 21),
            120,
            ("transcode", "wan", "Roku", "Roku TV"),
        ),
        sitting(
            3,
            2,
            "friend",
            ("episode", "201", "Episode 1"),
            Some(("Show B", "200", 1, 1)),
            at(3, 10),
            45,
            ("copy", "wan", "Roku", "Roku TV"),
        ),
        sitting(
            4,
            2,
            "friend",
            ("episode", "202", "Episode 2"),
            Some(("Show B", "200", 1, 2)),
            at(3, 11),
            45,
            ("transcode", "wan", "Roku", "Roku TV"),
        ),
        sitting(
            5,
            3,
            "guest",
            ("movie", "300", "Movie C"),
            None,
            at(40, 12),
            60,
            ("direct play", "lan", "Android", "Phone"),
        ),
        from_server_play(
            "plex",
            &singularr::engines::plex::server_play(&entry).unwrap(),
            &names,
            &HashMap::new(),
        ),
    ];
    let done = plays::absorb_all(deps, records).await.unwrap();
    assert_eq!(done.new, 6);
    at(1, 21)
}

#[tokio::test]
async fn the_overview_adds_up_a_known_set_of_plays() {
    let Some(t) = TestDb::new("plays_overview").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let both = known_plays(&deps).await;
    let app = app(&t.pool, &deps.journal, &recorded);

    let o = owner_get(&app, "/api/v1/stats/overview?days=30").await;
    assert_eq!(o["range"]["days"], 30);
    assert_eq!(o["range"]["timeZone"], "UTC");
    assert_eq!(
        o["totals"],
        json!({"plays": 5, "hours": 5.5, "people": 2, "titles": 2})
    );
    assert_eq!(
        o["delivery"],
        json!({"directPlay": 1, "directStream": 1, "transcode": 2, "other": 1})
    );
    assert_eq!(o["network"], json!({"home": 1, "outside": 3, "other": 1}));
    // Two people on the movie at once, from the second one's start.
    assert_eq!(o["concurrent"]["streams"], 2);
    assert_eq!(
        o["concurrent"]["at"].as_str().unwrap()[..16],
        both.to_rfc3339()[..16]
    );
    // One bar a day, the days without plays at zero.
    let points = o["series"]["points"].as_array().unwrap();
    assert_eq!(
        (o["series"]["bucket"].as_str(), points.len()),
        (Some("day"), 30)
    );
    let day = |n: i64| {
        let d = (Utc::now().date_naive() - chrono::Duration::days(n)).to_string();
        points
            .iter()
            .find(|p| p["at"] == d.as_str())
            .unwrap()
            .clone()
    };
    assert_eq!(
        (
            day(1)["plays"].clone(),
            day(1)["directPlay"].clone(),
            day(1)["transcode"].clone()
        ),
        (json!(2), json!(1), json!(1))
    );
    assert_eq!(day(1)["hours"], 4.0);
    assert_eq!(
        (day(3)["directStream"].clone(), day(10)["other"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(day(0)["plays"], 0);
    // By hour and weekday.
    let hours = o["hours"].as_array().unwrap();
    assert_eq!(
        (hours[20].clone(), hours[21].clone(), hours[10].clone()),
        (json!(1), json!(1), json!(1))
    );
    let weekday = (Utc::now().date_naive() - chrono::Duration::days(1))
        .weekday()
        .num_days_from_monday() as usize;
    assert_eq!(o["grid"][weekday][20], 1);
    assert_eq!(
        o["weekdays"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .sum::<i64>(),
        5
    );
    // The most played.
    assert_eq!(o["top"]["movies"][0]["title"]["title"], "Movie A");
    assert_eq!(
        (
            o["top"]["movies"][0]["plays"].clone(),
            o["top"]["movies"][0]["people"].clone()
        ),
        (json!(3), json!(2))
    );
    assert_eq!(o["top"]["movies"][0]["title"]["kind"], "movie");
    assert_eq!(o["top"]["shows"][0]["title"]["title"], "Show B");
    assert_eq!(o["top"]["shows"][0]["title"]["kind"], "show");
    assert_eq!(o["top"]["shows"][0]["plays"], 2);
    assert_eq!(o["top"]["people"][0]["id"], 2);
    assert_eq!(o["top"]["people"][0]["plays"], 3);
    assert_eq!(o["top"]["platforms"][0]["name"], "Roku");
    assert_eq!(
        (
            o["top"]["platforms"][0]["plays"].clone(),
            o["top"]["platforms"][0]["hours"].clone()
        ),
        (json!(3), json!(3.5))
    );
    assert_eq!(o["top"]["players"][0]["name"], "Roku TV");
    assert_eq!(o["sources"][0]["kind"], "server");
    assert_eq!(o["sources"][1]["kind"], "history");
    // Every day, one kind, one person.
    let all = owner_get(&app, "/api/v1/stats/overview?days=all").await;
    assert_eq!(
        (all["totals"]["plays"].clone(), all["range"]["days"].clone()),
        (json!(6), Value::Null)
    );
    assert_eq!(all["series"]["points"].as_array().unwrap().len(), 41);
    let shows = owner_get(&app, "/api/v1/stats/overview?days=30&kind=show").await;
    assert_eq!(shows["totals"]["plays"], 2);
    assert!(shows["top"]["movies"].as_array().unwrap().is_empty());
    // A library the plays name no section of, by its id: none of them.
    let library = owner_get(&app, "/api/v1/stats/overview?days=all&library=plex-9").await;
    assert_eq!(library["totals"]["plays"], 0);
    let owner = owner_get(&app, "/api/v1/stats/overview?days=30&person=1").await;
    assert_eq!(owner["totals"]["plays"], 2);
    let (status, body) = get(&app, "/api/v1/stats/overview?days=week", &[OWNER]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    t.drop_db().await;
}

#[tokio::test]
async fn the_history_pages_and_filters_and_the_people_answer() {
    let Some(t) = TestDb::new("plays_history").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    known_plays(&deps).await;
    let app = app(&t.pool, &deps.journal, &recorded);

    let titles = |page: &Value| -> Vec<String> {
        page["plays"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                format!(
                    "{}{}",
                    p["title"]["title"].as_str().unwrap(),
                    p["episode"]["number"]
                        .as_i64()
                        .map(|n| format!(" {n}"))
                        .unwrap_or_default()
                )
            })
            .collect()
    };
    let first = owner_get(&app, "/api/v1/stats/plays?limit=2").await;
    assert_eq!(
        (first["total"].clone(), first["limit"].clone()),
        (json!(6), json!(2))
    );
    assert_eq!(titles(&first), vec!["Movie A", "Movie A"]);
    assert_eq!(
        first["plays"][0]["person"],
        json!({"id": 2, "name": "friend"})
    );
    assert_eq!(first["plays"][0]["network"], "outside");
    assert_eq!(first["plays"][0]["delivery"]["decision"], "transcode");
    assert_eq!(first["plays"][0]["sources"], json!(["tautulli"]));
    assert_eq!(first["plays"][0]["watchedSeconds"], 7200);
    assert_eq!(first["plays"][0]["playing"], false);
    assert!(first["plays"][0]["title"]["id"].is_null());
    let second = owner_get(
        &app,
        &format!("/api/v1/stats/plays?limit=2&before={}", first["next"]),
    )
    .await;
    assert_eq!(titles(&second), vec!["Show B 2", "Show B 1"]);
    assert_eq!(
        second["plays"][0]["episode"],
        json!({"season": 1, "number": 2, "title": "Episode 2"})
    );
    assert_eq!(second["plays"][0]["title"]["kind"], "show");
    let third = owner_get(
        &app,
        &format!("/api/v1/stats/plays?limit=2&before={}", second["next"]),
    )
    .await;
    assert_eq!(titles(&third), vec!["Movie A", "Movie C"]);
    assert!(third["next"].is_null());
    assert_eq!(third["plays"][0]["sources"], json!(["server"]));
    for (query, total) in [
        ("person=2", 3),
        ("kind=show", 2),
        ("kind=movie", 4),
        ("decision=transcode", 2),
        ("decision=direct-stream", 1),
        ("platform=Roku", 3),
        ("days=30", 5),
        ("days=30&person=1", 2),
        ("title=movie-999", 0),
    ] {
        let page = owner_get(&app, &format!("/api/v1/stats/plays?{query}")).await;
        assert_eq!(page["total"], total, "{query}");
        assert_eq!(
            page["plays"].as_array().unwrap().len() as i64,
            total,
            "{query}"
        );
    }
    let (status, body) = get(&app, "/api/v1/stats/plays?decision=sideways", &[OWNER]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("decision"),
        "{body}"
    );

    // The people, the most active first, and one of them.
    let people = owner_get(&app, "/api/v1/stats/people?days=all").await;
    let ids: Vec<i64> = people["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![2, 1, 3]);
    assert_eq!(people["people"][0]["name"], "friend");
    let friend = owner_get(&app, "/api/v1/stats/people/2?days=30").await;
    assert_eq!(
        (
            friend["person"]["plays"].clone(),
            friend["person"]["hours"].clone()
        ),
        (json!(3), json!(3.5))
    );
    assert_eq!(friend["top"][0]["title"]["title"], "Show B");
    assert_eq!(friend["devices"][0]["name"], "Roku TV");
    assert_eq!(friend["devices"][0]["plays"], 3);
    assert_eq!(friend["recent"].as_array().unwrap().len(), 3);
    assert_eq!(friend["delivery"]["transcode"], 2);
    let (status, body) = get(&app, "/api/v1/stats/people/99", &[OWNER]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    t.drop_db().await;
}

#[tokio::test]
async fn statistics_are_the_owner_s_and_a_title_carries_its_plays() {
    let Some(t) = TestDb::new("plays_owner").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/603?append_to_response=",
        200,
        &fixture("tmdb_movie_603.json"),
    );
    let deps = make_deps(&t.pool, &recorded);
    let app = app(&t.pool, &deps.journal, &recorded);
    // A key granted every area but `stats` reads no statistics; nobody reads them without a
    // sign-in. A key granted `stats` reads them.
    let created = auth::create_key(
        &t.pool,
        &deps.journal,
        &Caller::Owner {
            email: "owner@example.com".into(),
        },
        &NewApiKey {
            name: "script".into(),
            grants: Area::EACH
                .into_iter()
                .filter(|a| *a != Area::Stats)
                .map(Grant::whole)
                .collect(),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", created.secret);
    for path in [
        "/api/v1/stats/overview",
        "/api/v1/stats/plays",
        "/api/v1/stats/people",
        "/api/v1/stats/people/1",
        "/api/v1/stats/libraries",
        "/api/v1/stats/players",
        "/api/v1/stats/graphs",
        "/api/v1/stats/options",
    ] {
        let (status, body) = get(&app, path, &[("authorization", bearer.as_str())]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["code"], "singularr.forbidden", "{path}: {body}");
        let (status, _) = get(&app, path, &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }

    // The Matrix, in the catalog, played twice by one person and once by another.
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('test:the-matrix', 'movie', 603, 'The Matrix', 'matrix', 1999) RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let start = Utc::now() - chrono::Duration::days(2);
    let mut records = vec![
        sitting(
            11,
            1,
            "owner",
            ("movie", "603", "The Matrix"),
            None,
            start,
            130,
            ("direct play", "lan", "Android", "TV"),
        ),
        sitting(
            12,
            2,
            "friend",
            ("movie", "603", "The Matrix"),
            None,
            start + chrono::Duration::days(1),
            60,
            ("transcode", "wan", "Roku", "Roku TV"),
        ),
        sitting(
            13,
            1,
            "owner",
            ("movie", "603", "The Matrix"),
            None,
            start - chrono::Duration::days(30),
            136,
            ("direct play", "lan", "Android", "TV"),
        ),
    ];
    for r in &mut records {
        r.title_id = Some(title);
    }
    plays::absorb_all(&deps, records).await.unwrap();
    let record = owner_get(&app, "/api/v1/metadata/titles/movie/603").await;
    let plays = &record["plays"];
    assert_eq!(
        (
            plays["count"].clone(),
            plays["people"].clone(),
            plays["hours"].clone()
        ),
        (json!(3), json!(2), json!(5.4))
    );
    assert_eq!(plays["recent"].as_array().unwrap().len(), 3);
    assert_eq!(
        plays["recent"][0]["person"],
        json!({"id": 2, "name": "friend"})
    );
    assert_eq!(plays["recent"][0]["decision"], "transcode");
    // The field it had stays.
    assert!(
        record["library"].get("plays").is_some(),
        "{}",
        record["library"]
    );
    // A key reads the counts and nobody's plays.
    let (status, keyed) = get(
        &app,
        "/api/v1/metadata/titles/movie/603",
        &[("authorization", bearer.as_str())],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{keyed}");
    assert_eq!(keyed["plays"]["count"], 3);
    assert!(keyed["plays"]["recent"].as_array().unwrap().is_empty());
    // The history filters by the title's id.
    let page = owner_get(&app, "/api/v1/stats/plays?title=movie-603").await;
    assert_eq!(page["total"], 3);
    assert_eq!(page["plays"][0]["title"]["id"], "movie-603");

    // Match within the show before counting, sorting or paging. Specials use season zero.
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key,kind,tmdb_id,title,sort_title)
          VALUES ('test:watch','show',9101,'Test show','test show'),
                 ('test:other','show',9102,'Other show','other show');
         INSERT INTO plays (server,kind,title,show_title,title_id,season,episode,started_at)
          SELECT 'plex','episode','Test',t.title,t.id,s,e,now()-n*interval '1 hour'
          FROM titles t CROSS JOIN (VALUES (0,2,1),(1,1,2),(1,2,3),(1,2,4),(2,2,5)) AS x(s,e,n)
          WHERE t.ext_key IN ('test:watch','test:other')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let path = "/api/v1/stats/plays?title=show-9101&season=1&episode=2&limit=1";
    let first = owner_get(&app, path).await;
    assert_eq!(first["total"], 2);
    assert_eq!(first["plays"].as_array().unwrap().len(), 1);
    assert_eq!(first["plays"][0]["episode"]["number"], 2);
    assert_eq!(first["plays"][0]["episode"]["season"], 1);
    assert_eq!(first["plays"][0]["title"]["id"], "show-9101");
    let special = owner_get(&app, &path.replace("season=1", "season=0")).await;
    assert_eq!(special["total"], 1);
    let missing = owner_get(&app, &path.replace("episode=2", "episode=3")).await;
    assert_eq!(missing["total"], 0);
    for invalid in [
        "season=1&episode=2",
        "title=movie-603&season=1&episode=2",
        "title=show-9101&episode=2",
        "title=show-9101&season=1",
        "title=show-9101&season=-1&episode=2",
        "title=show-9101&season=1&episode=0",
    ] {
        assert_eq!(
            get(&app, &format!("/api/v1/stats/plays?{invalid}"), &[OWNER])
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    t.drop_db().await;
}

/// A play Tautulli told of while no Plex server was configured has Tautulli's id for its server.
/// Its keys are the Plex server's. It links through the Plex server Tautulli reads now: as it is
/// written, and in the housekeeping for one written before. Another server's item of the
/// same key is another item.
#[tokio::test]
async fn a_tautulli_play_links_through_the_plex_server() {
    let Some(t) = TestDb::new("plays_tautulli_link").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('test:the-matrix', 'movie', 603, 'The Matrix', 'matrix', 1999) RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO title_server (server, rating_key, title_id) VALUES ('plex', '603', $1)",
    )
    .bind(title)
    .execute(&t.pool)
    .await
    .unwrap();
    let start = Utc::now() - chrono::Duration::days(2);
    let play = |id: i64, server: &str, hours: i64| {
        let mut r = sitting(
            id,
            1,
            "owner",
            ("movie", "603", "The Matrix"),
            None,
            start + chrono::Duration::hours(hours),
            60,
            ("direct play", "lan", "Android", "TV"),
        );
        r.server = server.to_string();
        r
    };
    let tautulli = deps.engines.play_history.clone().unwrap();
    assert_eq!(tautulli.id(), "tautulli");
    plays::absorb_all(&deps, vec![play(21, "tautulli", 0), play(22, "emby", 3)])
        .await
        .unwrap();
    let linked = || async {
        sqlx::query_as::<_, (String, Option<i64>)>(
            "SELECT server, title_id FROM plays ORDER BY tautulli_id",
        )
        .fetch_all(&t.pool)
        .await
        .unwrap()
    };
    let expected = vec![
        ("tautulli".to_string(), Some(title)),
        ("emby".to_string(), None),
    ];
    assert_eq!(linked().await, expected);
    // Written before the Plex server was configured, and linked by the housekeeping.
    sqlx::query("UPDATE plays SET title_id = NULL")
        .execute(&t.pool)
        .await
        .unwrap();
    plays::housekeeping(&deps).await.unwrap();
    assert_eq!(linked().await, expected);
    t.drop_db().await;
}

/// A play of [`sitting`] with the address it came from and the app it played in, at a version.
fn placed(mut r: PlayRecord, address: &str, product: &str, version: &str) -> PlayRecord {
    r.address = Some(address.to_string());
    r.product = Some(product.to_string());
    r.product_version = Some(version.to_string());
    r
}

/// Four plays from four places on two media servers: the history in the order of a column and
/// by each filter, every address shown alone and then placed by a location database, and the
/// libraries, the players, the graphs and what the filters choose from.
#[tokio::test]
async fn the_history_sorts_and_filters_and_each_address_is_placed() {
    let Some(t) = TestDb::new("plays_places").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let today = Utc::now().date_naive();
    let day = |days: i64| today - chrono::Duration::days(days);
    let at = |days: i64, hour: u32| day(days).and_hms_opt(hour, 0, 0).unwrap().and_utc();
    let movie_a = ("movie", "100", "Movie A");
    let mut home = placed(
        sitting(
            41,
            1,
            "owner",
            movie_a,
            None,
            at(1, 20),
            120,
            ("direct play", "lan", "Android", "TV"),
        ),
        "10.0.0.5",
        "Plex for Android (TV)",
        "10.1",
    );
    home.library_key = Some("1".to_string());
    home.source_resolution = Some("1080p".to_string());
    home.stream_resolution = Some("1080p".to_string());
    let mut paris = placed(
        sitting(
            42,
            2,
            "friend",
            movie_a,
            None,
            at(1, 21),
            90,
            ("transcode", "wan", "Roku", "Roku TV"),
        ),
        "203.0.113.7",
        "Plex for Roku",
        "8.1",
    );
    paris.library_key = Some("1".to_string());
    paris.source_resolution = Some("1080p".to_string());
    paris.stream_resolution = Some("720p".to_string());
    paris.transcode_reasons = vec!["VideoBitrateNotSupported".to_string()];
    let mut toronto = placed(
        sitting(
            43,
            2,
            "friend",
            ("movie", "300", "Movie C"),
            None,
            at(3, 10),
            45,
            ("copy", "wan", "Roku", "Roku TV"),
        ),
        "198.51.100.20",
        "Plex for Roku",
        "8.0",
    );
    toronto.library_key = Some("2".to_string());
    toronto.source_resolution = Some("4K".to_string());
    toronto.stream_resolution = Some("4K".to_string());
    let mut berlin = placed(
        sitting(
            44,
            3,
            "guest",
            ("movie", "400", "Movie D"),
            None,
            at(5, 12),
            60,
            ("direct play", "wan", "iOS", "Phone"),
        ),
        "2001:db8::5",
        "Jellyfin Mobile",
        "2.0",
    );
    berlin.server = "jellyfin".to_string();
    berlin.server_kind = Some("jellyfin".to_string());
    let done = plays::absorb_all(&deps, vec![home, paris, toronto, berlin])
        .await
        .unwrap();
    assert_eq!(done.new, 4);
    sqlx::query(
        "INSERT INTO libraries (id, name, kind, integration, section_key)
         VALUES ('plex-1', 'Movies', 'movie', 'plex', '1')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (app, engines) = app_with(&t.pool, &deps.journal, &recorded);
    let watched = |page: &Value| -> Vec<i64> {
        page["plays"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["watchedSeconds"].as_i64().unwrap())
            .collect()
    };

    // In the order of a column, a page at a time; ties go newest first.
    let shortest = owner_get(&app, "/api/v1/stats/plays?sort=duration&dir=asc").await;
    assert_eq!(watched(&shortest), vec![2700, 3600, 5400, 7200]);
    assert_eq!(
        (
            shortest["page"].clone(),
            shortest["total"].clone(),
            shortest["next"].clone()
        ),
        (json!(1), json!(4), Value::Null)
    );
    let by_person = owner_get(&app, "/api/v1/stats/plays?sort=person&dir=asc").await;
    let names: Vec<&str> = by_person["plays"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["person"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["friend", "friend", "guest", "owner"]);
    assert_eq!(watched(&by_person)[..2], [5400, 2700]);
    // Newest first, a page follows the last play shown: a play that starts meanwhile moves no
    // row from one page to the next.
    let newest = owner_get(&app, "/api/v1/stats/plays?sort=date&dir=desc&limit=2").await;
    assert_eq!(
        (newest["page"].clone(), watched(&newest)),
        (Value::Null, vec![5400, 7200])
    );
    let meanwhile = placed(
        sitting(
            45,
            1,
            "owner",
            ("movie", "500", "Movie E"),
            None,
            Utc::now() - chrono::Duration::minutes(5),
            1,
            ("direct play", "lan", "Android", "TV"),
        ),
        "10.0.0.5",
        "Plex for Android (TV)",
        "10.1",
    );
    plays::absorb_all(&deps, vec![meanwhile]).await.unwrap();
    let after = owner_get(
        &app,
        &format!(
            "/api/v1/stats/plays?sort=date&dir=desc&limit=2&before={}",
            newest["next"]
        ),
    )
    .await;
    assert_eq!(watched(&after), vec![2700, 3600]);
    sqlx::query("DELETE FROM plays WHERE tautulli_id = 45")
        .execute(&t.pool)
        .await
        .unwrap();
    let second = owner_get(&app, "/api/v1/stats/plays?sort=date&limit=2&page=2").await;
    assert_eq!(watched(&second), vec![2700, 3600]);
    assert_eq!(second["page"], 2);
    // Each filter, alone and together.
    for (query, total) in [
        ("server=plex".to_string(), 3),
        ("server=jellyfin".to_string(), 1),
        ("player=Roku%20TV".to_string(), 2),
        ("product=Plex%20for%20Roku".to_string(), 2),
        ("platform=iOS".to_string(), 1),
        ("address=203.0.113.7".to_string(), 1),
        (format!("from={}&to={}", day(3), day(1)), 3),
        (format!("from={}", day(5)), 4),
        (format!("to={}", day(4)), 1),
        (format!("from={}&person=2&kind=movie", day(1)), 1),
        ("sort=duration&server=plex".to_string(), 3),
    ] {
        let page = owner_get(&app, &format!("/api/v1/stats/plays?{query}")).await;
        assert_eq!(page["total"], total, "{query}");
        assert_eq!(
            page["plays"].as_array().unwrap().len() as i64,
            total,
            "{query}"
        );
    }
    for query in [
        "sort=sideways".to_string(),
        "sort=date&dir=up".to_string(),
        format!("from={}&to={}", day(1), day(3)),
    ] {
        let (status, body) = get(&app, &format!("/api/v1/stats/plays?{query}"), &[OWNER]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
    }

    // Without a location database an address is shown alone. A home address is the local
    // network.
    let people = owner_get(&app, "/api/v1/stats/people?days=all").await;
    let person = |id: i64| {
        people["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id}: {people}"))
    };
    assert_eq!(person(1)["lastLocation"]["label"], "Local network");
    assert_eq!(
        (
            person(2)["lastAddress"].clone(),
            person(2)["lastLocation"]["label"].clone(),
            person(2)["addresses"].clone()
        ),
        (json!("203.0.113.7"), Value::Null, json!(2))
    );

    // With one, each address is placed, on this machine.
    let file = format!(
        "{}/tests/fixtures/geoip/test-city.mmdb",
        env!("CARGO_MANIFEST_DIR")
    );
    engines.geoip.load(std::path::Path::new(&file)).unwrap();
    let placed_now = owner_get(&app, "/api/v1/stats/plays?sort=duration&dir=asc").await;
    let labels: Vec<Value> = placed_now["plays"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["location"]["label"].clone())
        .collect();
    assert_eq!(
        labels,
        vec![
            json!("Toronto, Ontario, Canada"),
            json!("Berlin, Germany"),
            json!("Paris, Île-de-France, France"),
            json!("Local network")
        ]
    );
    assert_eq!(placed_now["plays"][2]["location"]["countryCode"], "FR");
    assert_eq!(
        placed_now["plays"][1]["server"],
        json!({"id": "jellyfin", "kind": "jellyfin", "name": "jellyfin"})
    );
    assert_eq!(placed_now["plays"][1]["productVersion"], "2.0");
    let friend = owner_get(&app, "/api/v1/stats/people/2?days=all").await;
    let who = &friend["person"];
    assert_eq!(
        (
            who["addresses"].clone(),
            who["lastAddress"].clone(),
            who["lastLocation"]["label"].clone()
        ),
        (
            json!(2),
            json!("203.0.113.7"),
            json!("Paris, Île-de-France, France")
        )
    );
    assert_eq!(
        (
            who["lastPlayer"].clone(),
            who["lastProduct"].clone(),
            who["lastPlatform"].clone(),
            who["lastTitle"].clone()
        ),
        (
            json!("Roku TV"),
            json!("Plex for Roku"),
            json!("Roku"),
            json!("Movie A")
        )
    );
    assert_eq!(
        who["lastServer"],
        json!({"id": "plex", "kind": "plex", "name": "Plex"})
    );
    let stats_key = auth::create_key(
        &t.pool,
        &deps.journal,
        &Caller::Owner {
            email: "owner@example.com".into(),
        },
        &NewApiKey {
            name: "Aggregate reader".into(),
            grants: vec![Grant::whole(Area::Stats)],
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", stats_key.secret);
    let (status, private) = get(
        &app,
        "/api/v1/stats/people/2?days=all",
        &[("authorization", bearer.as_str())],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(private["person"]["addresses"], 0);
    assert!(private["addresses"].as_array().unwrap().is_empty());
    assert_eq!(
        (
            private["network"]["home"].as_i64(),
            private["network"]["outside"].as_i64()
        ),
        (Some(0), Some(0))
    );
    let recent = private["recent"].as_array().unwrap();
    assert!(!recent.is_empty());
    assert!(
        recent
            .iter()
            .all(|p| p["address"].is_null() && p["location"].is_null() && p["network"].is_null())
    );
    let places: Vec<(Value, Value, Value)> = friend["addresses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["address"].clone(),
                a["location"]["label"].clone(),
                a["player"].clone(),
            )
        })
        .collect();
    assert_eq!(
        places,
        vec![
            (
                json!("203.0.113.7"),
                json!("Paris, Île-de-France, France"),
                json!("Roku TV")
            ),
            (
                json!("198.51.100.20"),
                json!("Toronto, Ontario, Canada"),
                json!("Roku TV")
            ),
        ]
    );
    assert_eq!(
        (
            friend["products"][0]["name"].clone(),
            friend["products"][0]["version"].clone(),
            friend["products"][0]["plays"].clone()
        ),
        (json!("Plex for Roku"), json!("8.1"), json!(2))
    );
    assert_eq!(friend["devices"][0]["name"], "Roku TV");
    assert_eq!(friend["platforms"][0]["name"], "Roku");
    assert_eq!(
        (
            friend["hours"].as_array().unwrap().len(),
            friend["weekdays"].as_array().unwrap().len()
        ),
        (24, 7)
    );
    assert_eq!(
        (
            friend["hours"][21]["plays"].clone(),
            friend["hours"][10]["plays"].clone()
        ),
        (json!(1), json!(1))
    );
    let overview = owner_get(&app, "/api/v1/stats/overview?days=30").await;
    assert_eq!(
        overview["top"]["people"][0]["lastLocation"]["label"],
        "Paris, Île-de-France, France"
    );

    // The libraries: a section the workspace knows by its name, another by its id.
    let libraries = owner_get(&app, "/api/v1/stats/libraries?days=all").await;
    let library = |id: &str| {
        libraries["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id}: {libraries}"))
    };
    let movies = library("plex-1");
    assert_eq!(
        (
            movies["name"].clone(),
            movies["kind"].clone(),
            movies["plays"].clone(),
            movies["people"].clone(),
            movies["hours"].clone(),
            movies["lastTitle"].clone()
        ),
        (
            json!("Movies"),
            json!("movie"),
            json!(2),
            json!(2),
            json!(3.5),
            json!("Movie A")
        )
    );
    assert_eq!(
        movies["server"],
        json!({"id": "plex", "kind": "plex", "name": "Plex"})
    );
    let other = library("plex-2");
    assert_eq!(
        (other["name"].clone(), other["plays"].clone()),
        (json!("plex-2"), json!(1))
    );

    // The apps with their newest version, the platforms, the players.
    let players = owner_get(&app, "/api/v1/stats/players?days=all").await;
    assert_eq!(
        (
            players["products"][0]["name"].clone(),
            players["products"][0]["version"].clone(),
            players["products"][0]["platform"].clone(),
            players["products"][0]["plays"].clone()
        ),
        (
            json!("Plex for Roku"),
            json!("8.1"),
            json!("Roku"),
            json!(2)
        )
    );
    assert_eq!(players["products"].as_array().unwrap().len(), 3);
    assert_eq!(
        (
            players["platforms"][0]["name"].clone(),
            players["platforms"][0]["plays"].clone()
        ),
        (json!("Roku"), json!(2))
    );
    assert_eq!(
        (
            players["players"][0]["name"].clone(),
            players["players"][0]["product"].clone()
        ),
        (json!("Roku TV"), json!("Plex for Roku"))
    );

    // The graphs.
    let graphs = owner_get(&app, "/api/v1/stats/graphs?days=30").await;
    let labelled = |list: &Value| -> Vec<(String, i64)> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|l| {
                (
                    l["label"].as_str().unwrap().to_string(),
                    l["plays"].as_i64().unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(
        labelled(&graphs["resolutions"]["source"]),
        vec![("1080p".to_string(), 2), ("4K".to_string(), 1)]
    );
    assert_eq!(
        labelled(&graphs["resolutions"]["stream"]),
        vec![
            ("1080p".to_string(), 1),
            ("4K".to_string(), 1),
            ("720p".to_string(), 1)
        ]
    );
    assert_eq!(
        labelled(&graphs["reasons"]),
        vec![("VideoBitrateNotSupported".to_string(), 1)]
    );
    assert_eq!(graphs["reasons"][0]["hours"], 1.5);
    assert_eq!(
        graphs["delivery"],
        json!({"directPlay": 2, "directStream": 1, "transcode": 1, "other": 0})
    );
    let servers: Vec<(Value, Value)> = graphs["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["server"]["id"].clone(), s["plays"].clone()))
        .collect();
    assert_eq!(
        servers,
        vec![(json!("plex"), json!(3)), (json!("jellyfin"), json!(1))]
    );
    let streams: Vec<(String, i64)> = graphs["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["at"].as_str().unwrap().to_string(),
                s["streams"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        streams,
        vec![
            (day(5).to_string(), 1),
            (day(3).to_string(), 1),
            (day(1).to_string(), 2)
        ]
    );
    assert_eq!(
        (
            graphs["hours"][20]["plays"].clone(),
            graphs["hours"][21]["hours"].clone()
        ),
        (json!(1), json!(1.5))
    );
    assert_eq!(graphs["people"][0]["id"], 2);
    assert_eq!(graphs["platforms"][0]["name"], "Roku");
    assert_eq!(graphs["series"]["points"].as_array().unwrap().len(), 30);

    // What the filters choose from, and the location database in use with its credit.
    let options = owner_get(&app, "/api/v1/stats/options").await;
    assert_eq!(
        options["servers"],
        json!([
            {"id": "plex", "kind": "plex", "name": "Plex"},
            {"id": "jellyfin", "kind": "jellyfin", "name": "jellyfin"}
        ])
    );
    assert_eq!(
        options["people"][0],
        json!({"id": 2, "name": "friend", "server": "plex"})
    );
    assert_eq!(
        (
            options["players"][0].clone(),
            options["products"][0].clone(),
            options["platforms"][0].clone()
        ),
        (json!("Roku TV"), json!("Plex for Roku"), json!("Roku"))
    );
    assert_eq!(options["locations"]["database"], "test-city.mmdb");
    assert!(options["locations"]["built"].is_string());
    assert_eq!(
        (
            options["locations"]["credit"].clone(),
            options["locations"]["url"].clone()
        ),
        (json!("IP geolocation by DB-IP"), json!("https://db-ip.com"))
    );
    let movies_library = options["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == "plex-1")
        .cloned();
    assert_eq!(
        movies_library,
        Some(json!({"id": "plex-1", "name": "Movies"}))
    );

    // The location column in the order of the place, then the address.
    let by_place = owner_get(&app, "/api/v1/stats/plays?sort=address&dir=asc").await;
    let places: Vec<Value> = by_place["plays"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["location"]["label"].clone())
        .collect();
    assert_eq!(
        places,
        vec![
            json!("Berlin, Germany"),
            json!("Local network"),
            json!("Paris, Île-de-France, France"),
            json!("Toronto, Ontario, Canada")
        ]
    );
    assert_eq!(
        (by_place["page"].clone(), by_place["total"].clone()),
        (json!(1), json!(4))
    );
    let last_first = owner_get(
        &app,
        "/api/v1/stats/plays?sort=address&dir=desc&limit=1&page=2",
    )
    .await;
    assert_eq!(
        last_first["plays"][0]["location"]["label"],
        "Paris, Île-de-France, France"
    );

    // Addresses turned off: the kept ones go at once, sync or no sync. While it is off no answer
    // carries an address or a location, even one a play still holds.
    let (status, saved) = owner_send(
        &app,
        "PATCH",
        "/api/v1/settings",
        json!({"values": {"jobs.plays.keepAddresses": false}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM plays WHERE address IS NOT NULL")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    sqlx::query("UPDATE plays SET address = '203.0.113.7' WHERE tautulli_id = 42")
        .execute(&t.pool)
        .await
        .unwrap();
    let bare = owner_get(&app, "/api/v1/stats/plays").await;
    for p in bare["plays"].as_array().unwrap() {
        assert!(
            p.get("address").is_none() && p.get("location").is_none(),
            "{p}"
        );
    }
    let friend = owner_get(&app, "/api/v1/stats/people/2?days=all").await;
    assert_eq!(
        (
            friend["person"]["lastAddress"].clone(),
            friend["person"]["lastLocation"].clone(),
            friend["person"]["addresses"].clone()
        ),
        (Value::Null, Value::Null, json!(0))
    );
    assert!(friend["addresses"].as_array().unwrap().is_empty());
    let people = owner_get(&app, "/api/v1/stats/people?days=all").await;
    assert!(
        people["people"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["lastAddress"].is_null() && p["lastLocation"].is_null()),
        "{people}"
    );
    let overview = owner_get(&app, "/api/v1/stats/overview?days=30").await;
    assert!(overview["top"]["people"][0]["lastAddress"].is_null());

    // Nothing was asked of anyone to place an address.
    assert!(
        recorded.urls_seen().is_empty(),
        "{:?}",
        recorded.urls_seen()
    );
    t.drop_db().await;
}

// The plays as jobs -------------------------------------------------------------------------------

/// The runtime's waits, short enough for a test.
fn quick() -> Timing {
    Timing {
        tick: Duration::from_millis(100),
        poll: Duration::from_millis(200),
        reap: Duration::from_millis(200),
        lease: Duration::from_secs(5),
        grace: Duration::from_secs(1),
    }
}

/// The plays schedules of the test configuration (a Plex server and Tautulli) as a start writes
/// them, the location database's aside: `kinds` picks them. No run is due before a test asks for
/// one: a run the runtime started by itself at its start would race the test's own (a second
/// reading of a playing session moves the play's last reading, so its stop).
fn plays_schedules(deps: &PlaysDeps, kinds: &[&str]) -> Vec<Schedule> {
    runtime_jobs::schedules(deps.settings.config(), &deps.settings, Some(&deps.engines))
        .into_iter()
        .filter(|s| kinds.contains(&s.kind.as_str()))
        .map(|mut s| {
            s.jitter = Duration::ZERO;
            s.first = Duration::from_secs(3600);
            s
        })
        .collect()
}

/// The plays jobs of one process over `deps`, on a pool of their own. A sessions handler of its
/// own: a new runtime is a new start.
fn plays_runtime(pool: &PgPool, deps: &PlaysDeps) -> Running {
    let own = PgPoolOptions::new()
        .max_connections(12)
        .connect_lazy_with(pool.connect_options().as_ref().clone());
    Runtime::new(own, quick())
        .handle(
            plays::SESSIONS_KIND,
            Arc::new(plays::SessionsJob::new(deps.clone())),
        )
        .handle(
            plays::HISTORY_KIND,
            Arc::new(plays::ServerHistoryJob(deps.clone())),
        )
        .handle(
            plays::TAUTULLI_KIND,
            Arc::new(plays::TautulliJob(deps.clone())),
        )
        .workers("sync", 3)
        .start()
}

/// Run a schedule after this moment and wait for its end: it ended well.
async fn ran(pool: &PgPool, key: &str) -> runtime::Ended {
    let ended = runtime::run_and_wait(pool, key, json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(ended.ok(), "{key}: {ended:?}");
    ended
}

/// Run a schedule after this moment and wait for its end: it failed.
async fn failed(pool: &PgPool, key: &str) -> runtime::Ended {
    let ended = runtime::run_and_wait(pool, key, json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(!ended.ok(), "{key}: {ended:?}");
    ended
}

/// A schedule's failed runs in a row.
async fn failures(pool: &PgPool, key: &str) -> i32 {
    sqlx::query_scalar("SELECT failures FROM job_schedules WHERE key = $1")
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The seconds from a schedule's last run to its next.
async fn next_in(pool: &PgPool, key: &str) -> f64 {
    sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM next_run_at - last_run_at)::float8 FROM job_schedules
         WHERE key = $1",
    )
    .bind(key)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A play of the sessions: its session, whether it is open, its watched seconds, its last
/// reading.
type SessionPlay = (Option<String>, bool, Option<i32>, DateTime<Utc>);

/// The plays the sessions told of, oldest first. The histories' plays are left out.
async fn session_plays(pool: &PgPool) -> Vec<SessionPlay> {
    sqlx::query_as(
        "SELECT session_id, stopped_at IS NULL, watched_secs, last_seen_at FROM plays
         WHERE session_id IS NOT NULL ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The plays jobs keep the ids, the labels and the intervals of their loops: each media server's
/// sessions every 60 s, its history and Tautulli's every 900 s (a setting no shorter than 300 s),
/// the location database once a day. The histories are the integrations' jobs: the integrations
/// panel lists them and an integration's sync runs them. The sessions are not. Each media
/// server's sessions have a worker of the sync queue.
#[tokio::test]
async fn the_plays_jobs_keep_the_ids_and_intervals_of_their_loops() {
    let Some(t) = TestDb::new("plays_jobs").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    record_tautulli(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let all = runtime_jobs::schedules(deps.settings.config(), &deps.settings, Some(&deps.engines));
    type Planned<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, u64, u64);
    let plays: Vec<Planned> = all
        .iter()
        .filter(|s| {
            s.kind.starts_with("player.")
                || s.kind.starts_with("plays.")
                || s.kind == plays::TAUTULLI_KIND
        })
        .map(|s| {
            (
                s.key.as_str(),
                s.kind.as_str(),
                s.queue.as_str(),
                s.integration.as_deref(),
                s.every.as_secs(),
                s.floor.as_secs(),
            )
        })
        .collect();
    assert_eq!(
        plays,
        vec![
            (
                "plex:plays",
                "player.history",
                "sync",
                Some("plex"),
                900,
                300
            ),
            (
                "tautulli:plays",
                "history.plays",
                "sync",
                Some("tautulli"),
                900,
                300
            ),
            ("plex:sessions", "player.sessions", "sync", None, 60, 10),
            (
                "plays:locations",
                "plays.locations",
                "default",
                None,
                86_400,
                86_400
            ),
        ]
    );
    assert!(
        runtime_jobs::workers(Some(&deps.engines)).contains(&("sync", 4)),
        "the server, its history, its sessions and Tautulli"
    );

    // The Jobs page and the integrations panel, from the schedules alone.
    let kinds = [
        plays::SESSIONS_KIND,
        plays::HISTORY_KIND,
        plays::TAUTULLI_KIND,
        "plays.locations",
    ];
    Runtime::reconcile(&t.pool, &plays_schedules(&deps, &kinds))
        .await
        .unwrap();
    let routes = app(&t.pool, &deps.journal, &recorded);
    let panel = owner_get(&routes, "/api/v1/jobs").await;
    let listed: Vec<(String, String, Value, u64)> = panel["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| {
            (
                j["id"].as_str().unwrap().to_string(),
                j["label"].as_str().unwrap().to_string(),
                j["integration"].clone(),
                j["every"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        vec![
            (
                "plays:locations".to_string(),
                "Location database".to_string(),
                Value::Null,
                86_400
            ),
            (
                "plex:plays".to_string(),
                "Plex play history".to_string(),
                json!("plex"),
                900
            ),
            (
                "plex:sessions".to_string(),
                "Plex sessions".to_string(),
                Value::Null,
                60
            ),
            (
                "tautulli:plays".to_string(),
                "Tautulli play history".to_string(),
                json!("tautulli"),
                900
            ),
        ]
    );
    let integrations = owner_get(&routes, "/api/v1/integrations").await;
    let jobs_of = |id: &str| {
        integrations["integrations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .map(|i| i["jobs"].clone())
    };
    assert_eq!(jobs_of("plex"), Some(json!(["plex:plays", "plex:server"])));
    assert_eq!(jobs_of("tautulli"), Some(json!(["tautulli:plays"])));
    let (status, started) = owner_send(
        &routes,
        "POST",
        "/api/v1/integrations/tautulli/sync",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["jobs"], json!(["tautulli:plays"]));
    // A run asked for by its id, as the Jobs page asks it.
    let (status, started) = owner_send(
        &routes,
        "POST",
        "/api/v1/jobs/plex:sessions/run",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["jobs"], json!(["plex:sessions"]));
    t.drop_db().await;
}

/// The sessions job follows a play from one run to the next: one play while it plays, closed once
/// its session is gone. While something plays the next run comes after 10 s, after it the
/// schedule's 60 s. The Tautulli job reads everything once, then only the newest days while its
/// marker stands. Each history run writes its pass row.
#[tokio::test]
async fn the_sessions_job_asks_for_the_next_run_sooner_while_something_plays() {
    let Some(t) = TestDb::new("plays_again").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    record_tautulli(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    Runtime::reconcile(
        &t.pool,
        &plays_schedules(
            &deps,
            &[
                plays::SESSIONS_KIND,
                plays::HISTORY_KIND,
                plays::TAUTULLI_KIND,
            ],
        ),
    )
    .await
    .unwrap();
    let running = plays_runtime(&t.pool, &deps);
    let ended = ran(&t.pool, "plex:sessions").await;
    assert_eq!(ended.detail.as_deref(), Some("1 playing"));
    assert_eq!(next_in(&t.pool, "plex:sessions").await, 10.0);
    let first = session_plays(&t.pool).await;
    assert_eq!(
        (first.len(), first[0].0.as_deref(), first[0].1),
        (1, Some("abc-123"), true)
    );
    // Further in: the same play.
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 70));
    ran(&t.pool, "plex:sessions").await;
    assert_eq!(session_plays(&t.pool).await.len(), 1);
    // Gone: the play ended. The sessions are read every minute again.
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    let ended = ran(&t.pool, "plex:sessions").await;
    assert_eq!(ended.detail.as_deref(), Some("Nothing playing"));
    assert_eq!(next_in(&t.pool, "plex:sessions").await, 60.0);
    let after = session_plays(&t.pool).await;
    assert_eq!((after.len(), after[0].1), (1, false));
    // The sessions write no pass row. The histories do, under the passes of their loops.
    ran(&t.pool, "plex:plays").await;
    ran(&t.pool, "tautulli:plays").await;
    let rows: Vec<(String, String, bool)> =
        sqlx::query_as("SELECT integration, pass, ok FROM integration_health ORDER BY 1, 2")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![
            ("plex".to_string(), "plays".to_string(), true),
            ("tautulli".to_string(), "plays".to_string(), true),
        ]
    );
    // Tautulli's whole read stands in its marker: the next run reads the newest days alone.
    let marked = singularr::lifecycle::claims::marked_at(&t.pool, "tautulli", plays::WHOLE_AT)
        .await
        .unwrap()
        .expect("a whole read marks its time");
    let before = recorded.urls_seen().len();
    ran(&t.pool, "tautulli:plays").await;
    let asked: Vec<String> = recorded.urls_seen()[before..]
        .iter()
        .filter(|u| u.contains("cmd=get_history"))
        .cloned()
        .collect();
    assert!(
        !asked.is_empty() && asked.iter().all(|u| u.contains("after=")),
        "{asked:?}"
    );
    assert_eq!(
        singularr::lifecycle::claims::marked_at(&t.pool, "tautulli", plays::WHOLE_AT)
            .await
            .unwrap(),
        Some(marked)
    );
    running.stop().await;
    t.drop_db().await;
}

/// A play open when the process stops is taken up by the first sessions run after the start: a
/// session that still plays stays one play, one that ended meanwhile ends at the last reading
/// that saw it. No play is doubled, no stop is lost.
#[tokio::test]
async fn a_play_open_across_a_restart_stays_one_play() {
    let Some(t) = TestDb::new("plays_restart").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    Runtime::reconcile(&t.pool, &plays_schedules(&deps, &[plays::SESSIONS_KIND]))
        .await
        .unwrap();
    let first = plays_runtime(&t.pool, &deps);
    ran(&t.pool, "plex:sessions").await;
    first.stop().await;
    assert_eq!(session_plays(&t.pool).await.len(), 1);

    // The next process: the session still plays, further in. It is the same play.
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 90));
    let second = plays_runtime(&t.pool, &deps);
    ran(&t.pool, "plex:sessions").await;
    second.stop().await;
    let still = session_plays(&t.pool).await;
    assert_eq!((still.len(), still[0].1), (1, true), "{still:?}");
    let seen = still[0].3;

    // The session ended while no process ran: the first run after the start ends the play at the
    // last reading that saw it.
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    let third = plays_runtime(&t.pool, &deps);
    ran(&t.pool, "plex:sessions").await;
    third.stop().await;
    let ended = session_plays(&t.pool).await;
    assert_eq!((ended.len(), ended[0].1), (1, false), "{ended:?}");
    let stopped: DateTime<Utc> = sqlx::query_scalar("SELECT stopped_at FROM plays")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(stopped, seen);
    t.drop_db().await;
}

/// Two runs of one schedule never overlap: while its job is open a run asked for starts nothing.
/// The table holds no second open job. A worker killed mid-run leaves its job running until its
/// lease ends. The reaper then gives it back. Another process runs it.
#[tokio::test]
async fn a_sessions_job_whose_worker_died_runs_again_after_its_lease() {
    let Some(t) = TestDb::new("plays_lease").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions"),
        200,
        &session("playing", 60),
    );
    let deps = make_deps(&t.pool, &recorded);
    Runtime::reconcile(&t.pool, &plays_schedules(&deps, &[plays::SESSIONS_KIND]))
        .await
        .unwrap();
    // The worker that held this run is gone. Its lease ends in a second.
    let held: i64 = sqlx::query_scalar(
        "INSERT INTO jobs (kind, queue, schedule_key, state, attempts, locked_by, locked_until,
                           started_at)
         VALUES ('player.sessions', 'sync', 'plex:sessions', 'running', 1, 'gone',
                 now() + interval '1 second', now())
         RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        runtime::run_now(&t.pool, "plex:sessions").await.unwrap(),
        RunNow::Running
    );
    let second = sqlx::query(
        "INSERT INTO jobs (kind, queue, schedule_key) VALUES ('player.sessions', 'sync', 'plex:sessions')",
    )
    .execute(&t.pool)
    .await;
    assert!(second.is_err(), "one open job per schedule");
    let running = plays_runtime(&t.pool, &deps);
    let ended = tokio::time::timeout(Duration::from_secs(15), runtime::ended(&t.pool, held))
        .await
        .expect("the job runs again after its lease")
        .unwrap()
        .unwrap();
    assert!(ended.ok(), "{ended:?}");
    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM jobs WHERE id = $1")
        .bind(held)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(attempts, 2);
    assert_eq!(session_plays(&t.pool).await.len(), 1);
    running.stop().await;
    t.drop_db().await;
}

/// A failed sessions run while a play is open (here the server answers 500) is tried again after
/// 10 s, six times in a row, then after the schedule's 60 s. Each failure counts. The sessions
/// followed stay as they were: the next reading that answers goes on with the same play.
#[tokio::test]
async fn a_failed_sessions_run_is_tried_again_soon_while_something_plays() {
    let Some(t) = TestDb::new("plays_retry").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    Runtime::reconcile(&t.pool, &plays_schedules(&deps, &[plays::SESSIONS_KIND]))
        .await
        .unwrap();
    let running = plays_runtime(&t.pool, &deps);
    ran(&t.pool, "plex:sessions").await;
    let before = session_plays(&t.pool).await;
    assert_eq!((before.len(), before[0].1), (1, true));
    let started = || async {
        sqlx::query_scalar::<_, DateTime<Utc>>(
            "SELECT started_at FROM plays WHERE session_id IS NOT NULL",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap()
    };
    let start = started().await;

    recorded.answer(Method::Get, &sessions, 500, "{}");
    for n in 1..=8 {
        failed(&t.pool, "plex:sessions").await;
        let wait = if n <= plays::BUSY_RETRIES as i32 {
            10.0
        } else {
            60.0
        };
        assert_eq!(next_in(&t.pool, "plex:sessions").await, wait, "failure {n}");
        assert_eq!(failures(&t.pool, "plex:sessions").await, n);
        assert_eq!(session_plays(&t.pool).await, before, "failure {n}");
    }
    // The server answers again: the same play goes on, read again soon.
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 90));
    ran(&t.pool, "plex:sessions").await;
    assert_eq!(
        (
            next_in(&t.pool, "plex:sessions").await,
            failures(&t.pool, "plex:sessions").await
        ),
        (10.0, 0)
    );
    let after = session_plays(&t.pool).await;
    assert_eq!((after.len(), after[0].1), (1, true), "{after:?}");
    assert_eq!(started().await, start);
    running.stop().await;
    t.drop_db().await;
}

/// A reading whose write fails leaves the sessions followed as they were. The session it saw end
/// ends at the next reading that is written, as of the last reading that saw it. However many
/// runs read it playing before it ended, its stop is the last of them: the play's own last
/// reading, as written.
#[tokio::test]
async fn a_failed_write_keeps_the_stop() {
    let Some(t) = TestDb::new("plays_unwritten").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    Runtime::reconcile(&t.pool, &plays_schedules(&deps, &[plays::SESSIONS_KIND]))
        .await
        .unwrap();
    let running = plays_runtime(&t.pool, &deps);
    ran(&t.pool, "plex:sessions").await;
    let seen = Utc::now();

    // The session is gone. No play can be closed: the reading that saw it go is not written.
    sqlx::query(
        "ALTER TABLE plays ADD CONSTRAINT plays_no_stop CHECK (stopped_at IS NULL) NOT VALID",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    // A run asked for waits for any run that is going on: once it ended, every reading sees the
    // session gone, and the play's last reading is the one written.
    failed(&t.pool, "plex:sessions").await;
    let last: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_seen_at FROM plays WHERE session_id IS NOT NULL")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    // The play is still followed: the next reading comes soon.
    assert_eq!(next_in(&t.pool, "plex:sessions").await, 10.0);
    assert!(session_plays(&t.pool).await[0].1);
    sqlx::query("ALTER TABLE plays DROP CONSTRAINT plays_no_stop")
        .execute(&t.pool)
        .await
        .unwrap();

    let ended = ran(&t.pool, "plex:sessions").await;
    assert_eq!(ended.detail.as_deref(), Some("Nothing playing"));
    let (started, stopped): (DateTime<Utc>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT started_at, stopped_at FROM plays WHERE session_id IS NOT NULL")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    // The last reading that saw it.
    assert!(last.is_some());
    assert_eq!(stopped, last);
    assert!(started < seen && started <= stopped.unwrap());
    running.stop().await;
    t.drop_db().await;
}

/// A run dropped while its reading is written may have committed it. It leaves the sessions it
/// followed in doubt: the next reading takes up the open plays from the table first. The play
/// the dropped run opened keeps its start.
#[tokio::test]
async fn a_reading_in_doubt_takes_up_the_open_plays_first() {
    let Some(t) = TestDb::new("plays_doubt").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let mut stale = plays::Following::default();
    assert_eq!(stale.read(&deps, &server).await.unwrap(), 0);

    // A copy writes a play this one never learns of, as a run dropped after its write committed
    // leaves it.
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let mut dropped = stale.clone();
    assert_eq!(dropped.read(&deps, &server).await.unwrap(), 1);
    let started = || async {
        sqlx::query_scalar::<_, DateTime<Utc>>(
            "SELECT started_at FROM plays WHERE session_id IS NOT NULL",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap()
    };
    let start = started().await;

    stale.doubt();
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 70));
    assert_eq!(stale.read(&deps, &server).await.unwrap(), 1);
    assert_eq!(started().await, start);
    let plays = session_plays(&t.pool).await;
    assert_eq!((plays.len(), plays[0].1), (1, true), "{plays:?}");
    t.drop_db().await;
}

/// Two sessions of one account at once: one item on two players.
fn two_sessions(state: &str, offset: i64) -> String {
    let mut v: Value = serde_json::from_str(&session(state, offset)).unwrap();
    let mut other = v["MediaContainer"]["Metadata"][0].clone();
    other["sessionKey"] = json!("13");
    other["Session"]["id"] = json!("def-456");
    other["Player"]["title"] = json!("device-447");
    other["Player"]["machineIdentifier"] = json!("device-447-id");
    v["MediaContainer"]["Metadata"]
        .as_array_mut()
        .unwrap()
        .push(other);
    v["MediaContainer"]["size"] = json!(2);
    v.to_string()
}

/// Two sessions of one account at once, of one item on two players, are two plays from their
/// start to their end.
#[tokio::test]
async fn two_sessions_of_one_account_at_once_stay_two_plays() {
    let Some(t) = TestDb::new("plays_two").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &two_sessions("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let mut following = plays::Following::default();
    assert_eq!(following.read(&deps, &server).await.unwrap(), 2);
    recorded.answer(Method::Get, &sessions, 200, &two_sessions("playing", 70));
    assert_eq!(following.read(&deps, &server).await.unwrap(), 2);
    let ids = |plays: Vec<SessionPlay>| -> Vec<(Option<String>, bool)> {
        plays.into_iter().map(|p| (p.0, p.1)).collect()
    };
    assert_eq!(
        ids(session_plays(&t.pool).await),
        vec![
            (Some("abc-123".to_string()), true),
            (Some("def-456".to_string()), true)
        ]
    );
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    assert_eq!(following.read(&deps, &server).await.unwrap(), 0);
    assert_eq!(
        ids(session_plays(&t.pool).await),
        vec![
            (Some("abc-123".to_string()), false),
            (Some("def-456".to_string()), false)
        ]
    );
    t.drop_db().await;
}

/// The session `abc-123` playing episode `number` of a show, `key` its item.
fn episode(state: &str, offset: i64, key: &str, number: i64) -> String {
    let mut v: Value = serde_json::from_str(&session(state, offset)).unwrap();
    let item = &mut v["MediaContainer"]["Metadata"][0];
    item["type"] = json!("episode");
    item["ratingKey"] = json!(key);
    item["title"] = json!(format!("Episode {number}"));
    item["grandparentTitle"] = json!("The Show");
    item["grandparentRatingKey"] = json!("5000");
    item["parentIndex"] = json!(1);
    item["index"] = json!(number);
    v.to_string()
}

/// Plex keeps a player's session id across items. A session that goes on to the next episode is
/// two plays: the first closed at the last reading that saw it, the second opened at the reading
/// that first showed it. The second ends when the session is gone. Across a restart between two
/// items the next start ends the first item's play as of its last write.
#[tokio::test]
async fn a_session_that_goes_on_to_the_next_episode_is_two_plays() {
    let Some(t) = TestDb::new("plays_autoplay").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    type Item = (Option<String>, String, DateTime<Utc>, Option<DateTime<Utc>>);
    let items = || async {
        sqlx::query_as::<_, Item>(
            "SELECT rating_key, title, started_at, stopped_at FROM plays
             WHERE session_id IS NOT NULL ORDER BY started_at",
        )
        .fetch_all(&t.pool)
        .await
        .unwrap()
    };
    let mut following = plays::Following::default();
    for (offset, key, number) in [(600, "5001", 1), (610, "5001", 1), (5, "5002", 2)] {
        recorded.answer(
            Method::Get,
            &sessions,
            200,
            &episode("playing", offset, key, number),
        );
        assert_eq!(following.read(&deps, &server).await.unwrap(), 1);
    }
    let two = items().await;
    assert_eq!(
        two.iter()
            .map(|p| (p.0.as_deref(), p.1.as_str()))
            .collect::<Vec<_>>(),
        vec![(Some("5001"), "Episode 1"), (Some("5002"), "Episode 2")]
    );
    let first_stop = two[0].3.expect("the first play ended");
    assert!(two[0].2 < first_stop && first_stop < two[1].2, "{two:?}");
    assert_eq!(two[1].3, None);
    // The session is gone: the second play ends at the one reading that saw it.
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    assert_eq!(following.read(&deps, &server).await.unwrap(), 0);
    let ended = items().await;
    assert_eq!(
        (ended[0].clone(), ended[1].3),
        (two[0].clone(), Some(two[1].2))
    );

    // A restart between two items: the next start takes up the first item's play from the table.
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &episode("playing", 5, "5003", 3),
    );
    let mut before = plays::Following::default();
    assert_eq!(before.read(&deps, &server).await.unwrap(), 1);
    let written: DateTime<Utc> =
        sqlx::query_scalar("SELECT last_seen_at FROM plays WHERE rating_key = '5003'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &episode("playing", 5, "5004", 4),
    );
    let mut after = plays::Following::default();
    assert_eq!(after.read(&deps, &server).await.unwrap(), 1);
    let four = items().await;
    assert_eq!(four.len(), 4, "{four:?}");
    assert_eq!(
        (
            four[2].0.as_deref(),
            four[2].3,
            four[3].0.as_deref(),
            four[3].3
        ),
        (Some("5003"), Some(written), Some("5004"), None)
    );
    t.drop_db().await;
}

// Identity across change: a moved, rebuilt or reinstalled service -----------------------------------

/// The test configuration without its Plex server: Tautulli alone, as after the owner removed the
/// Plex connection.
fn deps_without_plex(pool: &PgPool, recorded: &Arc<Recorded>) -> PlaysDeps {
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
        ("TAUTULLI_URL", TAUTULLI),
        ("TAUTULLI_API_KEY", KEY),
    ]);
    let config = Config::from(&env).unwrap();
    let out = Outbound::with_transport(allowlist(&config).unwrap(), recorded.clone());
    PlaysDeps::new(
        pool.clone(),
        Journal::new(),
        Arc::new(EngineSet::from_config(&config, &out)),
        Arc::new(Settings::new(&config, &env, None)),
    )
}

/// A start of the application after one that read the fixtures' Plex server at another address:
/// it takes the Plex runtime's lease with this address (`None`: no Plex server any more), as a
/// start takes it. One lease per test: a dropped lease's session lets go of its lock a moment
/// later.
async fn switch_plex(t: &TestDb, url: Option<&'static str>) {
    sqlx::query(
        "UPDATE plex_runtime SET revision = 0, integration = 'plex',
                endpoint_hash = 'endpoint-before', credential_hash = NULL
         WHERE singleton",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let database = t.url();
    let mut env = BTreeMap::from([("DATABASE_URL", database.as_str())]);
    if let Some(url) = url {
        env.insert("PLEX_URL", url);
        env.insert("PLEX_TOKEN", "plex-token");
    }
    let config = Config::from(&env).unwrap();
    drop(Lease::acquire(&config, 0).await.unwrap());
}

/// How many plays each server holds, by its id.
async fn plays_by_server(pool: &PgPool) -> Vec<(String, i64)> {
    sqlx::query_as("SELECT server, count(*) FROM plays GROUP BY server ORDER BY server")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Each play's stop, by its id.
async fn stops(pool: &PgPool) -> Vec<(i64, Option<DateTime<Utc>>)> {
    sqlx::query_as("SELECT id, stopped_at FROM plays ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The plays Tautulli's row `id` names, oldest first: (account, item).
async fn by_tautulli_all(pool: &PgPool, id: i64) -> Vec<(Option<i64>, Option<String>)> {
    sqlx::query_as("SELECT account_id, rating_key FROM plays WHERE tautulli_id = $1 ORDER BY id")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The review's sequence A (finding 1): the owner removes the Plex connection, and Tautulli is
/// read on alone, its newest days and then all of it. Each play stays one play of the Plex
/// server, the owner's plays the owner account's, and no stop changes.
#[tokio::test]
async fn a_disconnected_plex_keeps_each_play_once_and_its_owner() {
    let Some(t) = TestDb::new("plays_disconnect").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    record_tautulli(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let history = deps.engines.play_history.clone().unwrap();
    plays::server_history_pass(&deps, &server).await.unwrap();
    plays::tautulli_pass(&deps, &history, true).await.unwrap();
    assert_eq!(count(&t.pool).await, 53);
    let before = stops(&t.pool).await;

    switch_plex(&t, None).await;
    let alone = deps_without_plex(&t.pool, &recorded);
    let tautulli = alone.engines.play_history.clone().unwrap();
    for whole in [false, true] {
        let pass = plays::tautulli_pass(&alone, &tautulli, whole)
            .await
            .unwrap();
        assert_eq!(pass.counts["new"], 0, "whole: {whole}");
    }
    assert_eq!(
        plays_by_server(&t.pool).await,
        vec![("plex".to_string(), 53)]
    );
    assert_eq!(stops(&t.pool).await, before);
    let owner = by_tautulli(&t.pool, 6671).await;
    assert_eq!((owner.0, owner.2), (Some(8690), Some(1)));
    t.drop_db().await;
}

/// The review's sequence B (finding 1): the owner gives the same Plex server another address.
/// Nothing about its plays changes: not their server, not their stops, not the play that is
/// open. The history and Tautulli read on from where they stood.
#[tokio::test]
async fn a_new_address_of_the_same_plex_server_changes_no_play() {
    let Some(t) = TestDb::new("plays_readdress").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    record_tautulli(&recorded);
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions"),
        200,
        &session("playing", 60),
    );
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let history = deps.engines.play_history.clone().unwrap();
    plays::server_history_pass(&deps, &server).await.unwrap();
    plays::tautulli_pass(&deps, &history, true).await.unwrap();
    let mut following = plays::Following::default();
    assert_eq!(following.read(&deps, &server).await.unwrap(), 1);
    assert_eq!(count(&t.pool).await, 54);
    let before = stops(&t.pool).await;

    switch_plex(&t, Some(PLEX)).await;
    assert_eq!(
        plays_by_server(&t.pool).await,
        vec![("plex".to_string(), 54)]
    );
    assert_eq!(stops(&t.pool).await, before);
    let open = session_plays(&t.pool).await;
    assert_eq!((open.len(), open[0].1), (1, true), "{open:?}");
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "No new entries"
    );
    let again = plays::tautulli_pass(&deps, &history, true).await.unwrap();
    assert_eq!(again.counts["new"], 0);
    assert_eq!(count(&t.pool).await, 54);
    t.drop_db().await;
}

/// Another Plex server behind the address the fixtures' server had: its machine identifier says
/// so (finding 1). The first server's plays are retired as they were: its open play is closed at
/// its last reading, no other play is given a stop. The other server's history is read from its
/// start. The first server's keys name nothing of the other's (finding 3): no retired play is
/// linked by key, nor a play Tautulli tells of from before the change. The filter offers the
/// server in use alone, and every play counts once.
#[tokio::test]
async fn another_plex_server_behind_the_address_is_another_server() {
    let Some(t) = TestDb::new("plays_other_server").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions"),
        200,
        &session("playing", 60),
    );
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "40 entries, 40 new plays"
    );
    let mut following = plays::Following::default();
    assert_eq!(following.read(&deps, &server).await.unwrap(), 1);

    // The other server: an identifier of its own and a history of two entries, numbered from 1.
    // Its item 139879 is not the first server's (The Odyssey there).
    record_identity(&recorded, OTHER_MACHINE);
    let an_hour_ago = Utc::now() - chrono::Duration::hours(1);
    let mut first = history_entry(1, an_hour_ago);
    first["ratingKey"] = json!("139879");
    let second = history_entry(2, an_hour_ago - chrono::Duration::minutes(5));
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions/history/all"),
        200,
        &history_page(&[first, second], 2),
    );
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "2 entries, 2 new plays"
    );
    assert_eq!(
        plays_by_server(&t.pool).await,
        vec![
            ("plex".to_string(), 2),
            ("retired:plex:0123456789abcdef".to_string(), 41)
        ]
    );
    let history_stops: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM plays
         WHERE stopped_at IS NOT NULL AND session_id IS NULL AND tautulli_id IS NULL",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(history_stops, 0, "a play of the history alone has no stop");
    let (started, stopped): (DateTime<Utc>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT started_at, stopped_at FROM plays WHERE session_id IS NOT NULL")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(stopped, Some(started), "the one reading that saw it");

    // The catalog knows the other server's item 139879. Tautulli tells late of a play a month
    // old: the first server's.
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('test:another', 'movie', 900001, 'Another Movie', 'another movie', 2026)
         RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO title_server (server, rating_key, title_id) VALUES ('plex', '139879', $1)",
    )
    .bind(title)
    .execute(&t.pool)
    .await
    .unwrap();
    plays::absorb_all(
        &deps,
        vec![sitting(
            7001,
            1,
            "owner",
            ("movie", "139879", "The Odyssey"),
            None,
            Utc::now() - chrono::Duration::days(30),
            60,
            ("direct play", "lan", "Android", "TV"),
        )],
    )
    .await
    .unwrap();
    plays::housekeeping(&deps).await.unwrap();
    let linked: Vec<(String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT server, history_id, tautulli_id FROM plays WHERE title_id IS NOT NULL ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(linked, vec![("plex".to_string(), Some(1), None)]);

    let app = app(&t.pool, &deps.journal, &recorded);
    let options = owner_get(&app, "/api/v1/stats/options").await;
    let offered: Vec<&str> = options["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(offered, ["plex"]);
    let all = owner_get(&app, "/api/v1/stats/overview?days=all").await;
    assert_eq!(all["totals"]["plays"], 44);
    t.drop_db().await;
}

/// Plays a release before 0071 retired at a new address of the same server (finding 1), whose
/// entries the history had not told again before the upgrade (Plex removed then, or its next
/// read not yet run): each comes back to the server when the history tells its entry again (the
/// same entry, item, person and moment marked played), and is stored once. A retired play whose
/// entry the history marks played at another moment stays retired.
#[tokio::test]
async fn a_play_an_earlier_release_retired_comes_back_with_its_entry() {
    let Some(t) = TestDb::new("plays_come_back").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let base: DateTime<Utc> = DateTime::from_timestamp(Utc::now().timestamp() - 86_400, 0).unwrap();
    let at = |id: i64| base + chrono::Duration::minutes(id - 2600);
    // As the rename left them: entry 2001 of the history alone; a play its sessions followed,
    // which the history marked played as entry 2002; entry 2003, marked played a minute later
    // than the history says now.
    let retired = [
        (2001, at(2001), at(2001), None, None),
        (
            2002,
            at(2002) - chrono::Duration::minutes(40),
            at(2002),
            Some("abc-1"),
            Some(at(2002)),
        ),
        (
            2003,
            at(2003),
            at(2003) + chrono::Duration::minutes(1),
            None,
            None,
        ),
    ];
    for (entry, started, viewed, session, stopped) in retired {
        sqlx::query(
            "INSERT INTO plays (server, kind, title, rating_key, account_id, history_id,
                                session_id, started_at, stopped_at, viewed_at, raw)
             VALUES ('retired:plex:endpoint-before', 'movie', $1, $2, 1, $3, $4, $5, $6, $7,
                     '{\"server\": {}}')",
        )
        .bind(format!("Movie {entry}"))
        .bind((entry + 100_000).to_string())
        .bind(entry)
        .bind(session)
        .bind(started)
        .bind(stopped)
        .bind(viewed)
        .execute(&t.pool)
        .await
        .unwrap();
    }
    let entries: Vec<Value> = (2001..=2004)
        .rev()
        .map(|id| history_entry(id, at(id)))
        .collect();
    record_history_at(&recorded, 0, &entries, 4);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "4 entries, 2 new plays"
    );
    assert_eq!(
        plays_by_server(&t.pool).await,
        vec![
            ("plex".to_string(), 4),
            ("retired:plex:endpoint-before".to_string(), 1)
        ]
    );
    type Entry = (i64, String, Option<String>, Option<DateTime<Utc>>);
    let entries_now: Vec<Entry> = sqlx::query_as(
        "SELECT history_id, server, session_id, stopped_at FROM plays
         WHERE history_id IN (2001, 2002, 2003) ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        entries_now,
        vec![
            (2001, "plex".to_string(), None, None),
            (
                2002,
                "plex".to_string(),
                Some("abc-1".to_string()),
                Some(at(2002))
            ),
            (2003, "retired:plex:endpoint-before".to_string(), None, None),
            (2003, "plex".to_string(), None, None),
        ]
    );
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "No new entries"
    );
    assert_eq!(count(&t.pool).await, 5);
    t.drop_db().await;
}

/// A source's row number names a stored play only when that play is the record's: the same item
/// and person at a near time (finding 2). A reinstalled Tautulli numbers its rows again: its row
/// 6700 is now another person's play of another item, a new play; its row 6701 is a play the
/// server's history holds, found by what it is. A rebuilt Plex database numbers its history
/// again: its entry 9001 is another play too. Nothing overwrites another play.
#[tokio::test]
async fn a_source_s_reused_id_never_overwrites_another_play() {
    let Some(t) = TestDb::new("plays_generations").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let today = Utc::now().date_naive();
    let day = |days: i64, hour: u32| {
        (today - chrono::Duration::days(days))
            .and_hms_opt(hour, 0, 0)
            .unwrap()
            .and_utc()
    };
    let how = ("direct play", "lan", "Android", "TV");
    // The first Tautulli: Alice's movies A and B.
    let first = plays::absorb_all(
        &deps,
        vec![
            sitting(
                6700,
                5,
                "alice",
                ("movie", "100", "Movie A"),
                None,
                day(34, 20),
                90,
                how,
            ),
            sitting(
                6701,
                5,
                "alice",
                ("movie", "101", "Movie B"),
                None,
                day(41, 20),
                90,
                how,
            ),
        ],
    )
    .await
    .unwrap();
    assert_eq!(first.new, 2);
    // The reinstalled one: its row 6700 is Bob's movie C.
    let reused = plays::absorb_all(
        &deps,
        vec![sitting(
            6700,
            6,
            "bob",
            ("movie", "102", "Movie C"),
            None,
            day(17, 21),
            60,
            how,
        )],
    )
    .await
    .unwrap();
    assert_eq!((reused.new, reused.changed), (1, 0));
    assert_eq!(
        by_tautulli_all(&t.pool, 6700).await,
        vec![
            (Some(5), Some("100".to_string())),
            (Some(6), Some("102".to_string()))
        ]
    );
    // The server's history holds Carol's movie D yesterday. The reinstalled Tautulli's row 6701
    // is that play.
    let names = HashMap::from([(7, "carol".to_string())]);
    let entry = |id: i64, key: &str, title: &str, at: DateTime<Utc>| {
        let v = json!({
            "historyKey": format!("/status/sessions/history/{id}"), "ratingKey": key,
            "type": "movie", "title": title, "viewedAt": at.timestamp(), "accountID": 7
        });
        from_server_play(
            "plex",
            &singularr::engines::plex::server_play(&v).unwrap(),
            &names,
            &HashMap::new(),
        )
    };
    let marked = day(1, 21) + chrono::Duration::minutes(50);
    let held = plays::absorb_all(&deps, vec![entry(9001, "103", "Movie D", marked)])
        .await
        .unwrap();
    assert_eq!(held.new, 1);
    let found = plays::absorb_all(
        &deps,
        vec![sitting(
            6701,
            7,
            "carol",
            ("movie", "103", "Movie D"),
            None,
            day(1, 21),
            55,
            how,
        )],
    )
    .await
    .unwrap();
    assert_eq!((found.new, found.changed), (0, 1));
    let carol = by_history(&t.pool, 9001).await;
    assert_eq!((carol.1, carol.2), (Some(6701), Some(7)));
    assert_eq!(
        by_tautulli_all(&t.pool, 6701).await,
        vec![
            (Some(5), Some("101".to_string())),
            (Some(7), Some("103".to_string()))
        ]
    );
    // The rebuilt Plex database: its entry 9001 is Carol's movie E three hours ago.
    let rebuilt = plays::absorb_all(
        &deps,
        vec![entry(
            9001,
            "104",
            "Movie E",
            Utc::now() - chrono::Duration::hours(3),
        )],
    )
    .await
    .unwrap();
    assert_eq!((rebuilt.new, rebuilt.changed), (1, 0));
    let entries: Vec<(Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT rating_key, tautulli_id FROM plays WHERE history_id = 9001 ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        entries,
        vec![
            (Some("103".to_string()), Some(6701)),
            (Some("104".to_string()), None)
        ]
    );
    assert_eq!(count(&t.pool).await, 5);
    t.drop_db().await;
}

/// A play keeps the title it was linked to (finding 3). The Plex server's item is another title
/// now, as after a rebuilt database: Tautulli's next whole read leaves the link as it was.
#[tokio::test]
async fn a_play_keeps_the_title_it_was_linked_to() {
    let Some(t) = TestDb::new("plays_kept_link").await else {
        return;
    };
    let recorded = Recorded::new();
    record_tautulli(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let history = deps.engines.play_history.clone().unwrap();
    let mut titles = Vec::new();
    for (key, tmdb, name) in [
        ("test:first", 900_011_i64, "First Title"),
        ("test:second", 900_012_i64, "Second Title"),
    ] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
             VALUES ($1, 'movie', $2, $3, lower($3), 2026) RETURNING id",
        )
        .bind(key)
        .bind(tmdb)
        .bind(name)
        .fetch_one(&t.pool)
        .await
        .unwrap();
        titles.push(id);
    }
    sqlx::query(
        "INSERT INTO title_server (server, rating_key, title_id) VALUES ('plex', '138963', $1)",
    )
    .bind(titles[0])
    .execute(&t.pool)
    .await
    .unwrap();
    let linked = || async {
        sqlx::query_scalar::<_, Option<i64>>("SELECT title_id FROM plays WHERE tautulli_id = 6680")
            .fetch_one(&t.pool)
            .await
            .unwrap()
    };
    plays::tautulli_pass(&deps, &history, true).await.unwrap();
    assert_eq!(linked().await, Some(titles[0]));
    // The server's item 138963 is the second title now.
    sqlx::query(
        "UPDATE title_server SET title_id = $1 WHERE server = 'plex' AND rating_key = '138963'",
    )
    .bind(titles[1])
    .execute(&t.pool)
    .await
    .unwrap();
    plays::tautulli_pass(&deps, &history, true).await.unwrap();
    assert_eq!(linked().await, Some(titles[0]));
    t.drop_db().await;
}

/// An entry of the Plex server's history: entry `id`, an item of its own, marked played at `at`
/// by the owner.
fn history_entry(id: i64, at: DateTime<Utc>) -> Value {
    json!({
        "historyKey": format!("/status/sessions/history/{id}"),
        "ratingKey": (id % 1_000_000 + 100_000).to_string(), "type": "movie",
        "title": format!("Movie {id}"), "viewedAt": at.timestamp(), "accountID": 1,
        "deviceID": 161
    })
}

/// A page of the Plex server's history: these entries, of a history `total` entries long.
fn history_page(entries: &[Value], total: usize) -> String {
    json!({"MediaContainer": {"size": entries.len(), "totalSize": total, "Metadata": entries}})
        .to_string()
}

/// The Plex server answers the page of its history that starts at `start` with these entries.
fn record_history_at(recorded: &Recorded, start: u32, entries: &[Value], total: usize) {
    recorded.answer(
        Method::Get,
        &format!(
            "{PLEX}/status/sessions/history/all?sort=viewedAt:desc&X-Plex-Container-Start={start}&"
        ),
        200,
        &history_page(entries, total),
    );
}

/// The review's finding 5: an entry of the server's history that cannot be read (here one without
/// a title) ends no read. The pages are read on by the entries received, and the entry is counted.
/// Finding F6 of the outbound review: an entry whose id lies far from its page's others (here the
/// largest id there is) is refused and holds no cursor, so the next entries are read.
#[tokio::test]
async fn the_server_history_is_read_to_its_end() {
    let Some(t) = TestDb::new("plays_history_end").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let base = Utc::now() - chrono::Duration::days(1);
    let at = |id: i64| base + chrono::Duration::minutes(id - 2600);
    // 520 entries, the newest first: 2520 to 2001. One on the first page has no title.
    let mut entries: Vec<Value> = (2001..=2520)
        .rev()
        .map(|id| history_entry(id, at(id)))
        .collect();
    entries[100]["title"] = json!("");
    let page = plays::SERVER_PAGE as usize;
    record_history_at(&recorded, 0, &entries[..page], 520);
    record_history_at(&recorded, plays::SERVER_PAGE, &entries[page..], 520);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "519 entries, 519 new plays, 1 skipped"
    );
    assert_eq!(count(&t.pool).await, 519);

    // The newest entry has the largest id there is, the next one is real.
    let mut newest = vec![history_entry(i64::MAX, base), history_entry(2521, at(2521))];
    newest.extend(entries[..20].iter().cloned());
    record_history_at(&recorded, 0, &newest, 542);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "1 entry, 1 new play, 1 skipped"
    );
    let mut next = vec![history_entry(2522, at(2522)), history_entry(2521, at(2521))];
    next.extend(entries[..20].iter().cloned());
    record_history_at(&recorded, 0, &next, 542);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "1 entry, 1 new play"
    );
    assert_eq!(count(&t.pool).await, 521);
    let far: i64 = sqlx::query_scalar("SELECT count(*) FROM plays WHERE history_id > 1000000")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(far, 0);
    t.drop_db().await;
}

/// Two more ways the cursor skipped entries (finding 5, F6). A play reported late (a new id, an
/// old time) sorts onto a page an ordinary read never reaches: the whole history is read again
/// each day, and finds it. A rebuilt Plex database numbers its history from 1 again, below the
/// cursor: the whole history is read, and the cursor starts again from it.
#[tokio::test]
async fn the_server_history_is_read_whole_each_day_and_when_its_ids_start_again() {
    let Some(t) = TestDb::new("plays_history_whole").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let base = Utc::now() - chrono::Duration::days(1);
    let at = |id: i64| base + chrono::Duration::minutes(id - 2600);
    // 501 entries: 2501 to 2001.
    let entries: Vec<Value> = (2001..=2501)
        .rev()
        .map(|id| history_entry(id, at(id)))
        .collect();
    record_history_at(&recorded, 0, &entries[..500], 501);
    record_history_at(&recorded, 500, &entries[500..], 501);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "501 entries, 501 new plays"
    );

    // A new play, and one reported late: its id is new, its time that of the oldest entries.
    let mut first = vec![history_entry(2503, at(2503))];
    first.extend(entries[..499].iter().cloned());
    let late = history_entry(2502, at(2001) + chrono::Duration::seconds(30));
    let second = vec![entries[499].clone(), late, entries[500].clone()];
    record_history_at(&recorded, 0, &first, 503);
    record_history_at(&recorded, 500, &second, 503);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "1 entry, 1 new play"
    );
    assert_eq!(count(&t.pool).await, 502);
    // A day later the whole history is read again.
    sqlx::query(
        "UPDATE markers SET value = jsonb_build_object('at', '2026-01-01T00:00:00Z')
         WHERE scope = 'plex' AND name = $1",
    )
    .bind(plays::WHOLE_AT)
    .execute(&t.pool)
    .await
    .unwrap();
    let said = plays::server_history_pass(&deps, &server).await.unwrap();
    assert!(said.ends_with(", 1 new play"), "{said}");
    assert_eq!(count(&t.pool).await, 503);

    // The Plex database is rebuilt: its history starts again from 1.
    let now = Utc::now();
    let restarted: Vec<Value> = (1..=3)
        .rev()
        .map(|id| history_entry(id, now - chrono::Duration::minutes(10 - id)))
        .collect();
    record_history_at(&recorded, 0, &restarted, 3);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "3 entries, 3 new plays"
    );
    let mut more = vec![history_entry(4, now - chrono::Duration::minutes(1))];
    more.extend(restarted.iter().cloned());
    record_history_at(&recorded, 0, &more, 4);
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "1 entry, 1 new play"
    );
    assert_eq!(count(&t.pool).await, 507);
    t.drop_db().await;
}

/// A row of Tautulli's history: play `id` of movie `key` by account `user`, an hour from `start`.
fn tautulli_row(id: i64, user: i64, key: &str, title: &str, start: DateTime<Utc>) -> Value {
    json!({
        "id": id, "reference_id": id, "user_id": user, "friendly_name": format!("person-{user}"),
        "rating_key": key, "media_type": "movie", "title": title,
        "started": start.timestamp(), "stopped": start.timestamp() + 3600,
        "play_duration": 3600, "paused_counter": 0, "percent_complete": 90,
        "player": "TV", "platform": "Android", "transcode_decision": "direct play",
        "location": "lan"
    })
}

/// One page of Tautulli's history holding these rows.
fn tautulli_page(rows: &[Value]) -> String {
    json!({"response": {"result": "success", "message": null, "data": {
        "recordsFiltered": rows.len(), "recordsTotal": rows.len(), "data": rows
    }}})
    .to_string()
}

/// The review's finding 6: one row fails nothing else. Control characters are taken out of the
/// text and of the record kept (here U+0000, which PostgreSQL refuses in text and in JSON). A row
/// the database refuses all the same (here by a check this test adds) is skipped and counted, and
/// the rest of the page is written.
#[tokio::test]
async fn one_bad_row_is_skipped_and_counted() {
    let Some(t) = TestDb::new("plays_bad_row").await else {
        return;
    };
    let recorded = Recorded::new();
    record_tautulli(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let history = deps.engines.play_history.clone().unwrap();
    sqlx::query(
        "ALTER TABLE plays ADD CONSTRAINT plays_test_refused
         CHECK (title <> 'Refused by the database') NOT VALID",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let start = Utc::now() - chrono::Duration::days(1);
    let mut nul = tautulli_row(
        7202,
        2,
        "202",
        "Night\u{0}fall",
        start + chrono::Duration::hours(2),
    );
    nul["player"] = json!("TV\u{0} room");
    nul["note\u{0}"] = json!("a\u{0}b");
    let rows = [
        tautulli_row(7201, 2, "201", "Daybreak", start),
        nul,
        tautulli_row(
            7203,
            2,
            "203",
            "Refused by the database",
            start + chrono::Duration::hours(4),
        ),
    ];
    recorded.answer(Method::Get, "cmd=get_history", 200, &tautulli_page(&rows));
    let pass = plays::tautulli_pass(&deps, &history, true)
        .await
        .expect("one bad row fails nothing else");
    assert_eq!(
        (
            pass.counts["read"].clone(),
            pass.counts["new"].clone(),
            pass.counts["skipped"].clone()
        ),
        (json!(3), json!(2), json!(1))
    );
    let kept: (String, Option<String>, Value) = sqlx::query_as(
        "SELECT title, player, raw -> 'tautulli' FROM plays WHERE tautulli_id = 7202",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        (kept.0.as_str(), kept.1.as_deref(), kept.2["note"].clone()),
        ("Nightfall", Some("TV room"), json!("ab"))
    );
    assert_eq!(count(&t.pool).await, 2);
    t.drop_db().await;
}

/// The review's finding 8: a Tautulli play dated ahead of now (a clock set wrong) does not hold
/// back the ordinary reads. They read from the newest play that has begun.
#[tokio::test]
async fn a_tautulli_play_dated_ahead_does_not_hold_the_newest_reads() {
    let Some(t) = TestDb::new("plays_ahead").await else {
        return;
    };
    let recorded = Recorded::new();
    record_tautulli(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let history = deps.engines.play_history.clone().unwrap();
    let yesterday = Utc::now() - chrono::Duration::days(1);
    let ahead: DateTime<Utc> = "2031-06-01T20:00:00Z".parse().unwrap();
    let how = ("direct play", "lan", "Android", "TV");
    let stored = plays::absorb_all(
        &deps,
        vec![
            sitting(
                7301,
                2,
                "friend",
                ("movie", "301", "Movie F"),
                None,
                yesterday,
                60,
                how,
            ),
            sitting(
                7302,
                2,
                "friend",
                ("movie", "302", "Movie G"),
                None,
                ahead,
                60,
                how,
            ),
        ],
    )
    .await
    .unwrap();
    assert_eq!(stored.new, 2);
    let before = recorded.urls_seen().len();
    plays::tautulli_pass(&deps, &history, false).await.unwrap();
    let from = (yesterday - chrono::Duration::days(2)).date_naive();
    let asked: Vec<String> = recorded.urls_seen()[before..]
        .iter()
        .filter(|u| u.contains("cmd=get_history"))
        .cloned()
        .collect();
    assert!(
        !asked.is_empty() && asked.iter().all(|u| u.contains(&format!("after={from}"))),
        "{asked:?}"
    );
    t.drop_db().await;
}

/// The review's finding 9: a play's stop is its own last reading, which no other writer moves.
/// The process stops while a play is open; meanwhile the housekeeping links the play to its title
/// and writes its row. The next start finds the session gone and ends the play at the reading
/// that last saw it. A play left open by a media server no longer read is closed by the
/// housekeeping.
#[tokio::test]
async fn a_play_stops_at_its_last_reading() {
    let Some(t) = TestDb::new("plays_last_reading").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let mut before = plays::Following::default();
    assert_eq!(before.read(&deps, &server).await.unwrap(), 1);
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('test:book-of-secrets', 'movie', 6637, 'National Treasure: Book of Secrets',
                 'national treasure book of secrets', 2007)
         RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO title_server (server, rating_key, title_id) VALUES ('plex', '72171', $1)",
    )
    .bind(title)
    .execute(&t.pool)
    .await
    .unwrap();
    plays::housekeeping(&deps).await.unwrap();
    // The session ended while no process ran. The next start reads the table first.
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    let mut after = plays::Following::default();
    assert_eq!(after.read(&deps, &server).await.unwrap(), 0);
    let (started, stopped, linked): (DateTime<Utc>, Option<DateTime<Utc>>, Option<i64>) =
        sqlx::query_as(
            "SELECT started_at, stopped_at, title_id FROM plays WHERE session_id IS NOT NULL",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(linked, Some(title));
    assert_eq!(stopped, Some(started), "the one reading that saw it");

    // A media server no longer read left a play open.
    let mut gone = sitting(
        7401,
        9,
        "guest",
        ("movie", "401", "Movie H"),
        None,
        Utc::now() - chrono::Duration::hours(5),
        30,
        ("direct play", "lan", "Android", "TV"),
    );
    gone.server = "emby-old".to_string();
    gone.server_kind = Some("emby".to_string());
    gone.tautulli_id = None;
    gone.session_id = Some("emby-session".to_string());
    gone.stopped_at = None;
    plays::absorb_all(&deps, vec![gone]).await.unwrap();
    plays::housekeeping(&deps).await.unwrap();
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM plays WHERE stopped_at IS NULL")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(open, 0);
    t.drop_db().await;
}

/// A session of the media server without an id of its own: Plex names it by its counter, `12`.
fn counted_session(account: i64, name: &str) -> String {
    let mut v: Value = serde_json::from_str(&session("playing", 60)).unwrap();
    let item = &mut v["MediaContainer"]["Metadata"][0];
    item.as_object_mut().unwrap().remove("Session");
    item["User"] = json!({"id": account.to_string(), "title": name});
    v.to_string()
}

/// The review's finding 12: a person is an account of one media server. Account 5 of two servers
/// is two people, and one key on two servers two titles. A Plex session without an id of its own
/// is followed by a counter Plex reuses: another person's session under the same counter is
/// another play.
#[tokio::test]
async fn people_are_accounts_of_one_server_and_a_reused_counter_is_another_play() {
    let Some(t) = TestDb::new("plays_people_servers").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let yesterday = Utc::now() - chrono::Duration::days(1);
    let how = ("direct play", "lan", "Android", "TV");
    let alice = sitting(
        7501,
        5,
        "alice",
        ("movie", "100", "Movie A"),
        None,
        yesterday,
        60,
        how,
    );
    let mut bob = sitting(
        7502,
        5,
        "bob",
        ("movie", "100", "Movie Z"),
        None,
        yesterday + chrono::Duration::hours(3),
        60,
        how,
    );
    bob.server = "jellyfin".to_string();
    bob.server_kind = Some("jellyfin".to_string());
    bob.tautulli_id = None;
    bob.session_id = Some("jellyfin-session".to_string());
    plays::absorb_all(&deps, vec![alice, bob]).await.unwrap();
    let app = app(&t.pool, &deps.journal, &recorded);
    let overview = owner_get(&app, "/api/v1/stats/overview?days=7").await;
    assert_eq!(
        (
            overview["totals"]["people"].clone(),
            overview["totals"]["titles"].clone()
        ),
        (json!(2), json!(2))
    );
    let people = owner_get(&app, "/api/v1/stats/people?days=7").await;
    let mut who: Vec<(String, String)> = people["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap_or_default().to_string(),
                p["server"]["id"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    who.sort();
    assert_eq!(
        who,
        vec![
            ("alice".to_string(), "plex".to_string()),
            ("bob".to_string(), "jellyfin".to_string())
        ],
        "{people}"
    );
    let bob = owner_get(&app, "/api/v1/stats/people/5?days=7&server=jellyfin").await;
    assert_eq!(
        (
            bob["person"]["name"].clone(),
            bob["person"]["plays"].clone()
        ),
        (json!("bob"), json!(1))
    );
    let options = owner_get(&app, "/api/v1/stats/options").await;
    assert_eq!(options["people"].as_array().unwrap().len(), 2, "{options}");

    // A Plex session named by its counter. Plex restarts and gives the counter to another
    // person's session of the same item.
    let sessions = format!("{PLEX}/status/sessions");
    let server = deps.engines.media_server().cloned().unwrap();
    let mut following = plays::Following::default();
    recorded.answer(Method::Get, &sessions, 200, &counted_session(1, "owner"));
    assert_eq!(following.read(&deps, &server).await.unwrap(), 1);
    recorded.answer(Method::Get, &sessions, 200, &counted_session(7, "person-7"));
    assert_eq!(following.read(&deps, &server).await.unwrap(), 1);
    let counted: Vec<(Option<i64>, bool)> = sqlx::query_as(
        "SELECT account_id, stopped_at IS NULL FROM plays WHERE session_id = 'key-12' ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(counted, vec![(Some(1), false), (Some(7), true)]);
    t.drop_db().await;
}

/// `n` hours after the moment the rows of the tests of 0071 count from.
fn at_hour(n: i64) -> DateTime<Utc> {
    "2026-11-20T20:00:00Z".parse::<DateTime<Utc>>().unwrap() + chrono::Duration::hours(n)
}

/// Store plays as a release before 0071 left them, one row each: (server, title, item, account,
/// history entry, Tautulli row, session, start, stop, marked played, in hours after
/// `at_hour(0)`; the sources' records). Each was last written ten minutes after its start.
async fn store_before_0071(pool: &PgPool, rows: &[&str]) {
    for row in rows {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO plays (server, kind, title, rating_key, account_id, history_id,
                                tautulli_id, session_id, started_at, stopped_at, viewed_at, raw,
                                updated_at)
             SELECT v.server, 'movie', v.title, v.item, v.account::bigint, v.history::bigint,
                    v.tautulli::bigint, v.session::text, $1 + v.start::int * interval '1 hour',
                    $1 + v.stop::int * interval '1 hour', $1 + v.marked::int * interval '1 hour',
                    v.raw::jsonb, $1 + v.start::int * interval '1 hour' + interval '10 minutes'
             FROM (VALUES {row}) AS v(server, title, item, account, history, tautulli, session,
                                      start, stop, marked, raw)"
        )))
        .bind(at_hour(0))
        .execute(pool)
        .await
        .unwrap();
    }
}

/// What the defects left, as [`store_before_0071`] stores it: on an empty table the play of row
/// n has the id n.
const REPAIRED: &[&str] = &[
    // 1, 2: an entry of the history stored twice, before a rename (with the stop the rename gave
    // it) and after.
    "('retired:plex:aaaa', 'Movie A', '10', 5, 100, NULL, NULL, 0, 1, 0, '{\"server\": {}}')",
    "('plex', 'Movie A', '10', 5, 100, NULL, NULL, 0, NULL, 0, '{\"server\": {}}')",
    // 3, 4: a Tautulli row stored twice, on the retired server and while no Plex server was
    // configured (the owner by Tautulli's id).
    "('retired:plex:aaaa', 'Movie C', '20', 1, NULL, 200, NULL, 2, 3, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    "('tautulli', 'Movie C', '20', 16289551, NULL, 200, NULL, 2, 3, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    // 5: the owner's play by Tautulli's id, once.
    "('tautulli', 'Movie E', '21', 16289551, NULL, 201, NULL, 4, 5, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    // 6: another person's play.
    "('plex', 'Movie F', '22', 30303244, NULL, 202, NULL, 6, 7, NULL,
      '{\"tautulli\": {\"user_id\": 30303244}}')",
    // 7, 8: an open play of the sessions, and a closed one.
    "('plex', 'Movie G', '23', 1, NULL, NULL, 'abc-123', 8, NULL, NULL, '{\"live\": {}}')",
    "('plex', 'Movie H', '24', 1, NULL, NULL, 'def-456', 9, 10, NULL, '{\"live\": {}}')",
    // 9: a play of the history alone on the retired server, with a stop a rename gave it.
    "('retired:plex:aaaa', 'Movie I', '25', 5, 300, NULL, NULL, 11, 12, 11,
      '{\"server\": {}}')",
    // 10, 11: one entry number, two plays.
    "('retired:plex:aaaa', 'Movie J', '26', 5, 400, NULL, NULL, 13, NULL, 13,
      '{\"server\": {}}')",
    "('plex', 'Movie K', '27', 5, 400, NULL, NULL, 14, NULL, 14, '{\"server\": {}}')",
    // 12, 13: a play its sessions followed, which the history marked played, before a rename;
    // the entry stored again after it, of the history alone. Their starts differ, the moment
    // marked played does not.
    "('retired:plex:aaaa', 'Movie L', '28', 5, 500, NULL, 'ghi-789', 15, 16, 16,
      '{\"server\": {}, \"live\": {}}')",
    "('plex', 'Movie L', '28', 5, 500, NULL, NULL, 16, NULL, 16, '{\"server\": {}}')",
    // 14 to 21: twins the guards keep, the newer holding a source the older lacks. Of one entry:
    // a session (14, 15), a Tautulli row (16, 17). Of one Tautulli row: a session (18, 19), an
    // entry of the history (20, 21).
    "('retired:plex:aaaa', 'Movie R', '33', 5, 800, NULL, NULL, 24, NULL, 24,
      '{\"server\": {}}')",
    "('plex', 'Movie R', '33', 5, 800, NULL, 'jkl-012', 24, 25, 24,
      '{\"server\": {}, \"live\": {}}')",
    "('retired:plex:aaaa', 'Movie S', '36', 5, 810, NULL, NULL, 26, NULL, 26,
      '{\"server\": {}}')",
    "('plex', 'Movie S', '36', 5, 810, 215, NULL, 26, 27, 26,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 5}}')",
    "('retired:plex:aaaa', 'Movie T', '34', 7, NULL, 208, NULL, 28, 29, NULL,
      '{\"tautulli\": {\"user_id\": 7}}')",
    "('plex', 'Movie T', '34', 7, NULL, 208, 'mno-345', 28, 29, NULL,
      '{\"tautulli\": {\"user_id\": 7}, \"live\": {}}')",
    "('tautulli', 'Movie U', '35', 7, NULL, 209, NULL, 30, 31, NULL,
      '{\"tautulli\": {\"user_id\": 7}}')",
    "('plex', 'Movie U', '35', 7, 820, 209, NULL, 30, 31, 31,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 7}}')",
    // 22 to 29: entries of one server that differ in one key each, two plays each: the item (22,
    // 23), the moment marked played (24, 25), the account (26, 27), the entry (28, 29).
    "('retired:plex:aaaa', 'Movie V', '37', 5, 830, NULL, NULL, 32, NULL, 32,
      '{\"server\": {}}')",
    "('plex', 'Movie V2', '38', 5, 830, NULL, NULL, 32, NULL, 32, '{\"server\": {}}')",
    "('retired:plex:aaaa', 'Movie W', '39', 5, 840, NULL, NULL, 33, NULL, 33,
      '{\"server\": {}}')",
    "('plex', 'Movie W', '39', 5, 840, NULL, NULL, 33, NULL, 34, '{\"server\": {}}')",
    "('retired:plex:aaaa', 'Movie X', '40', 5, 850, NULL, NULL, 35, NULL, 35,
      '{\"server\": {}}')",
    "('plex', 'Movie X', '40', 6, 850, NULL, NULL, 35, NULL, 35, '{\"server\": {}}')",
    "('retired:plex:aaaa', 'Movie Y', '41', 5, 860, NULL, NULL, 36, NULL, 36,
      '{\"server\": {}}')",
    "('plex', 'Movie Y', '41', 5, 861, NULL, NULL, 36, NULL, 36, '{\"server\": {}}')",
    // 30 to 35: Tautulli rows of one id that differ in one key each, two plays each: the start
    // (a reinstalled Tautulli; 30, 31), the user (32, 33), the item (34, 35).
    "('retired:plex:aaaa', 'Movie Z', '42', 7, NULL, 211, NULL, 37, 38, NULL,
      '{\"tautulli\": {\"user_id\": 7}}')",
    "('tautulli', 'Movie Z', '42', 7, NULL, 211, NULL, 39, 40, NULL,
      '{\"tautulli\": {\"user_id\": 7}}')",
    "('plex', 'Movie Z2', '43', 8, NULL, 212, NULL, 41, 42, NULL,
      '{\"tautulli\": {\"user_id\": 8}}')",
    "('tautulli', 'Movie Z2', '43', 9, NULL, 212, NULL, 41, 42, NULL,
      '{\"tautulli\": {\"user_id\": 9}}')",
    "('plex', 'Movie Z3', '44', 8, NULL, 213, NULL, 43, 44, NULL,
      '{\"tautulli\": {\"user_id\": 8}}')",
    "('tautulli', 'Movie Z4', '45', 8, NULL, 213, NULL, 43, 44, NULL,
      '{\"tautulli\": {\"user_id\": 8}}')",
    // 36: a play an earlier release merged across two people: the owner's entry of the history
    // (the owner account) onto another person's Tautulli row. It proves no owner, and it keeps
    // the stop Tautulli told.
    "('plex', 'Movie Q', '32', 1, 700, 207, NULL, 22, 23, 23,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 30303244}}')",
];

/// B1 of the review of #187: twins under the name in use and under a retired name. The server
/// moved to another address and back (A, B, then A again): the plays of A stand under its id, and
/// their twins of B under a retired name. Of one entry, of one Tautulli row, and of one entry three
/// times (retired, in use, retired again).
const IN_USE: &[&str] = &[
    "('plex', 'Movie M', '29', 5, 600, NULL, NULL, 17, NULL, 17, '{\"server\": {}}')",
    "('retired:plex:bbbb', 'Movie M', '29', 5, 600, NULL, NULL, 17, NULL, 17,
      '{\"server\": {}}')",
    "('plex', 'Movie N', '30', 1, NULL, 205, NULL, 18, 19, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    "('retired:plex:bbbb', 'Movie N', '30', 1, NULL, 205, NULL, 18, 19, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    "('retired:plex:aaaa', 'Movie O', '47', 5, 870, NULL, NULL, 19, NULL, 19,
      '{\"server\": {}}')",
    "('plex', 'Movie O', '47', 5, 870, NULL, NULL, 19, NULL, 19, '{\"server\": {}}')",
    "('retired:plex:cccc', 'Movie O', '47', 5, 870, NULL, NULL, 19, NULL, 19,
      '{\"server\": {}}')",
];

/// B2 of the review of #187: a play of the history and of Tautulli under a retired name of the
/// Plex server, and its Tautulli row stored again while no Plex server was configured.
const HISTORY_ENTRY: &[&str] = &[
    "('retired:plex:aaaa', 'Movie P', '31', 1, 610, 206, NULL, 20, 21, 21,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 16289551}}')",
    "('tautulli', 'Movie P', '31', 16289551, NULL, 206, NULL, 20, 21, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
];

/// The counts of the repair, as its marker keeps them.
async fn repair_counts(pool: &PgPool) -> Value {
    sqlx::query_scalar(
        "SELECT value - 'at' FROM markers WHERE scope = 'plays' AND name = 'repair.0071'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Every play as an object, by its id.
async fn plays_by_id(pool: &PgPool) -> BTreeMap<i64, Value> {
    sqlx::query_as::<_, (i64, Value)>("SELECT id, to_jsonb(p) FROM plays p")
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .collect()
}

/// The repair of 0071 alone (its `DO` block), as a second run of it by hand would run it.
fn repair_block() -> String {
    let path = format!(
        "{}/migrations/0071_plays_integrity.sql",
        env!("CARGO_MANIFEST_DIR")
    );
    let sql = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let start = sql.find("DO $repair$").expect("the repair's block");
    let end = sql
        .rfind("$repair$;")
        .expect("the end of the repair's block")
        + "$repair$;".len();
    sql[start..end].to_string()
}

/// What migration 0071 repairs in the rows the defects left, proven from the rows alone. Twins of
/// one entry of the history (by the moment it was marked played: a play its sessions followed
/// starts before it), and of one Tautulli row, are one play: the oldest is kept, and a twin goes
/// only where the kept row holds every source it holds (the others stay, counted). Rows that
/// differ in any one key of an entry or of a Tautulli row are two plays. A play of the history
/// alone loses the stop a rename gave it; a play Tautulli told of keeps its stop. The owner's
/// plays Tautulli told of without the owner account get it back, the owner proven by a play
/// Tautulli alone told of. An open play's last reading is its last write. Each play deleted or
/// changed is kept first as it was. A second run of the repair changes nothing, its counts
/// included.
#[tokio::test]
async fn migration_0071_repairs_what_the_stored_rows_prove() {
    let Some(t) = TestDb::bare("plays_repair").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(&t.pool, REPAIRED).await;
    let before = plays_by_id(&t.pool).await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    let h = at_hour;

    type Repaired = (
        String,
        String,
        Option<i64>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
    );
    let repaired: Vec<Repaired> = sqlx::query_as(
        "SELECT title, server, account_id, stopped_at, last_seen_at FROM plays ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    let row = |title: &str, server: &str, account: i64, stop: Option<DateTime<Utc>>| {
        (
            title.to_string(),
            server.to_string(),
            Some(account),
            stop,
            None,
        )
    };
    let open = (
        "Movie G".to_string(),
        "plex".to_string(),
        Some(1),
        None,
        Some(h(8) + chrono::Duration::minutes(10)),
    );
    let retired = "retired:plex:aaaa";
    assert_eq!(
        repaired,
        vec![
            row("Movie A", "plex", 5, None),
            row("Movie C", "tautulli", 1, Some(h(3))),
            row("Movie E", "tautulli", 1, Some(h(5))),
            row("Movie F", "plex", 30_303_244, Some(h(7))),
            open,
            row("Movie H", "plex", 1, Some(h(10))),
            row("Movie I", retired, 5, None),
            row("Movie J", retired, 5, None),
            row("Movie K", "plex", 5, None),
            row("Movie L", "plex", 5, Some(h(16))),
            row("Movie R", retired, 5, None),
            row("Movie R", "plex", 5, Some(h(25))),
            row("Movie S", retired, 5, None),
            row("Movie S", "plex", 5, Some(h(27))),
            row("Movie T", retired, 7, Some(h(29))),
            row("Movie T", "plex", 7, Some(h(29))),
            row("Movie U", "tautulli", 7, Some(h(31))),
            row("Movie U", "plex", 7, Some(h(31))),
            row("Movie V", retired, 5, None),
            row("Movie V2", "plex", 5, None),
            row("Movie W", retired, 5, None),
            row("Movie W", "plex", 5, None),
            row("Movie X", retired, 5, None),
            row("Movie X", "plex", 6, None),
            row("Movie Y", retired, 5, None),
            row("Movie Y", "plex", 5, None),
            row("Movie Z", retired, 7, Some(h(38))),
            row("Movie Z", "tautulli", 7, Some(h(40))),
            row("Movie Z2", "plex", 8, Some(h(42))),
            row("Movie Z2", "tautulli", 9, Some(h(42))),
            row("Movie Z3", "plex", 8, Some(h(44))),
            row("Movie Z4", "tautulli", 8, Some(h(44))),
            row("Movie Q", "plex", 1, Some(h(23))),
        ]
    );
    assert_eq!(
        repair_counts(&t.pool).await,
        json!({"duplicatesRemoved": 3, "keptMoved": 3, "heldByGuard": 4, "stopsCleared": 2,
               "ownerIds": 1, "ownerRows": 1, "openPlays": 1})
    );

    // Each play the repair deleted (with the play it was one with) or changed, as it was.
    let saved: Vec<(i64, Option<i64>, Value)> =
        sqlx::query_as("SELECT id, kept, play - 'last_seen_at' FROM plays_repair_0071 ORDER BY id")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    let ids: Vec<(i64, Option<i64>)> = saved.iter().map(|s| (s.0, s.1)).collect();
    assert_eq!(
        ids,
        vec![
            (1, None),
            (2, Some(1)),
            (3, None),
            (4, Some(3)),
            (5, None),
            (9, None),
            (12, None),
            (13, Some(12))
        ]
    );
    for (id, _, play) in &saved {
        assert_eq!(Some(play), before.get(id), "play {id} as it was");
    }

    // The repair run again by hand: nothing to repair, and the counts of the run that repaired
    // stay.
    let marker = || async {
        sqlx::query_scalar::<_, Value>(
            "SELECT value FROM markers WHERE scope = 'plays' AND name = 'repair.0071'",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap()
    };
    let (first, rows) = (marker().await, plays_by_id(&t.pool).await);
    sqlx::raw_sql(sqlx::AssertSqlSafe(repair_block()))
        .execute(&t.pool)
        .await
        .expect("the repair runs again");
    assert_eq!(marker().await, first);
    assert_eq!(plays_by_id(&t.pool).await, rows);
    t.drop_db().await;
}

/// B1 of the review of #187: where every twin goes, the kept row takes the name in use among them
/// (the newest), else the newest retired name. A server moved back to an address it had before
/// keeps its plays under its id: each stays one play there, also of three twins.
#[tokio::test]
async fn migration_0071_keeps_each_play_under_the_name_in_use() {
    let Some(t) = TestDb::bare("plays_repair_in_use").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(&t.pool, IN_USE).await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    let kept: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, title, server FROM plays ORDER BY id")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(
        kept,
        vec![
            (1, "Movie M".to_string(), "plex".to_string()),
            (3, "Movie N".to_string(), "plex".to_string()),
            (5, "Movie O".to_string(), "plex".to_string()),
        ]
    );
    let counts = repair_counts(&t.pool).await;
    assert_eq!(
        (
            counts["duplicatesRemoved"].clone(),
            counts["keptMoved"].clone()
        ),
        (json!(4), json!(1))
    );
    t.drop_db().await;
}

/// An entry of the Plex server's history as its pass makes it a record: entry `id` of item `key`,
/// marked played at `at` by the owner.
fn plex_entry(id: i64, key: &str, title: &str, at: DateTime<Utc>) -> PlayRecord {
    let mut v = history_entry(id, at);
    v["ratingKey"] = json!(key);
    v["title"] = json!(title);
    from_server_play(
        "plex",
        &singularr::engines::plex::server_play(&v).unwrap(),
        &HashMap::new(),
        &HashMap::new(),
    )
}

/// B2 of the review of #187: a kept play that holds an entry of a server's history keeps a name of
/// that server, where the history finds its entry. Its twin, the Tautulli row stored again while
/// no Plex server was configured, goes. The next read of the entry brings the play back to the
/// server: one play.
#[tokio::test]
async fn migration_0071_leaves_a_play_where_its_history_finds_it() {
    let Some(t) = TestDb::bare("plays_repair_history").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(&t.pool, HISTORY_ENTRY).await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    let of_item = || async {
        sqlx::query_as::<_, (String, Option<i64>, Option<i64>)>(
            "SELECT server, history_id, tautulli_id FROM plays WHERE rating_key = '31'
             ORDER BY id",
        )
        .fetch_all(&t.pool)
        .await
        .unwrap()
    };
    assert_eq!(
        of_item().await,
        vec![("retired:plex:aaaa".to_string(), Some(610), Some(206))]
    );
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    plays::absorb_all(&deps, vec![plex_entry(610, "31", "Movie P", at_hour(21))])
        .await
        .unwrap();
    assert_eq!(
        of_item().await,
        vec![("plex".to_string(), Some(610), Some(206))]
    );
    t.drop_db().await;
}

/// B3 of the review of #187: the owner's plays Tautulli told of without the owner account, the
/// owner proven by a play Tautulli alone told of (no entry of the history, no session) under the
/// owner account with another Tautulli user than 1 (T4: a play of Tautulli's user 1 under the
/// owner account proves nothing). A play an earlier release merged across two people proves
/// nothing either: the other person's plays stay theirs.
const OWNER_PROOF: &[&str] = &[
    "('tautulli', 'Movie C2', '50', 1, NULL, 300, NULL, 0, 1, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    "('tautulli', 'Movie E2', '51', 16289551, NULL, 301, NULL, 2, 3, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    "('plex', 'Movie Q', '32', 1, 700, 207, NULL, 22, 23, 23,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 30303244}}')",
    "('plex', 'Movie F2', '56', 30303244, NULL, 302, NULL, 6, 7, NULL,
      '{\"tautulli\": {\"user_id\": 30303244}}')",
    "('tautulli', 'Movie OA', '46', 1, NULL, 214, NULL, 45, 46, NULL,
      '{\"tautulli\": {\"user_id\": 1}}')",
];

/// The accounts of the plays, by title.
async fn accounts(pool: &PgPool) -> Vec<(String, Option<i64>)> {
    sqlx::query_as("SELECT title, account_id FROM plays ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// B3 and T4 of the review of #187: the owner's id in Tautulli is proven only by a play Tautulli
/// alone told of under the owner account, with another Tautulli user than 1.
#[tokio::test]
async fn migration_0071_proves_the_owner_only_by_plays_tautulli_alone_told_of() {
    let Some(t) = TestDb::bare("plays_repair_owner").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(&t.pool, OWNER_PROOF).await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    let of = |title: &str, account: i64| (title.to_string(), Some(account));
    assert_eq!(
        accounts(&t.pool).await,
        vec![
            of("Movie C2", 1),
            of("Movie E2", 1),
            of("Movie Q", 1),
            of("Movie F2", 30_303_244),
            of("Movie OA", 1),
        ]
    );
    let counts = repair_counts(&t.pool).await;
    assert_eq!(
        (counts["ownerIds"].clone(), counts["ownerRows"].clone()),
        (json!(1), json!(1))
    );
    t.drop_db().await;
}

/// B3 of the review of #187: where plays Tautulli alone told of prove two Tautulli users the owner,
/// no play is given the owner account, and the marker counts the two.
#[tokio::test]
async fn migration_0071_gives_no_play_to_the_owner_where_two_are_proven() {
    let Some(t) = TestDb::bare("plays_repair_owners").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('tautulli', 'Movie C3', '52', 1, NULL, 310, NULL, 0, 1, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
            "('tautulli', 'Movie D3', '53', 1, NULL, 311, NULL, 2, 3, NULL,
              '{\"tautulli\": {\"user_id\": 30303244}}')",
            "('tautulli', 'Movie E3', '54', 16289551, NULL, 312, NULL, 4, 5, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
            "('tautulli', 'Movie F3', '55', 30303244, NULL, 313, NULL, 6, 7, NULL,
              '{\"tautulli\": {\"user_id\": 30303244}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    let of = |title: &str, account: i64| (title.to_string(), Some(account));
    assert_eq!(
        accounts(&t.pool).await,
        vec![
            of("Movie C3", 1),
            of("Movie D3", 1),
            of("Movie E3", 16_289_551),
            of("Movie F3", 30_303_244),
        ]
    );
    let counts = repair_counts(&t.pool).await;
    assert_eq!(
        (counts["ownerIds"].clone(), counts["ownerRows"].clone()),
        (json!(2), json!(0))
    );
    t.drop_db().await;
}

/// The down script of 0071, read when the test runs.
fn down_0071() -> String {
    let path = format!(
        "{}/rollback/0071_plays_integrity.sql",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The upgrade to 0071 and no further: once a later migration is applied, the down script of
/// 0071 refuses, as it should, so its tests stop at 71 whatever migrations come after it.
async fn upgrade_to_0071(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    db::MIGRATOR.run_to(71, pool).await
}

/// Run the down script of 0071 as one string on one connection. A refusal leaves the script's own
/// transaction aborted: it is rolled back before the connection goes back to the pool.
async fn roll_back_0071(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let done = sqlx::raw_sql(sqlx::AssertSqlSafe(down_0071()))
        .execute(&mut *conn)
        .await
        .map(|_| ());
    if done.is_err() {
        sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await?;
    }
    done
}

/// The plays, their columns and indexes, the tables, the markers, the sources' cursors and the
/// migrations applied, as values that compare exactly.
async fn plays_state(pool: &PgPool) -> Vec<(&'static str, Value)> {
    let mut out = Vec::new();
    for (name, sql) in [
        (
            "plays",
            "SELECT coalesce(jsonb_agg(to_jsonb(p) ORDER BY p.id), '[]') FROM plays p",
        ),
        (
            "columns",
            "SELECT jsonb_agg(jsonb_build_array(column_name, data_type, is_nullable,
                    column_default) ORDER BY ordinal_position)
             FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = 'plays'",
        ),
        (
            "indexes",
            "SELECT jsonb_agg(jsonb_build_array(indexname, indexdef) ORDER BY indexname)
             FROM pg_indexes WHERE schemaname = 'public' AND tablename = 'plays'",
        ),
        (
            "tables",
            "SELECT jsonb_agg(tablename ORDER BY tablename) FROM pg_tables
             WHERE schemaname = 'public'",
        ),
        (
            "markers",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(scope, name, value)
                    ORDER BY scope, name), '[]')
             FROM markers",
        ),
        (
            "cursors",
            "SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.source), '[]') FROM play_sources s",
        ),
        (
            "migrations",
            "SELECT jsonb_agg(jsonb_build_array(version, description, success,
                    encode(checksum, 'hex')) ORDER BY version)
             FROM _sqlx_migrations",
        ),
    ] {
        let value: Value = sqlx::query_scalar(sql)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        out.push((name, value));
    }
    out
}

/// T6 of the re-review of #187: a play rule 1 moves and rule 2 then deletes. Of one entry, a row
/// under a retired name and its twin under a newer retired name (marked played an hour after the
/// row under the id, which rule 1 therefore leaves apart): rule 1 keeps the first and moves it to
/// the newer name. Of one Tautulli row, the row under the id and that first row: rule 2 keeps the
/// row under the id and deletes the first, whose saved copy is still the row as it was before
/// 0071.
const MOVED_THEN_GONE: &[&str] = &[
    "('plex', 'Movie D2', '60', 1, 950, 230, NULL, 70, 71, 71,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 16289551}}')",
    "('retired:plex:aaaa', 'Movie D2', '60', 1, 950, 230, NULL, 70, 71, 72,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 16289551}}')",
    "('retired:plex:bbbb', 'Movie D2', '60', 1, 950, NULL, NULL, 70, NULL, 72,
      '{\"server\": {}}')",
];

/// B4 of the review of #187: the way back from 0071. Its down script puts back every play the
/// repair deleted or changed, as it was, the unique indexes of 0016, the plays' columns, the
/// tables, the markers and the migrations as they were (the newest one below 71 here, 70 where
/// it is applied). 0071 then applies again, to the same counts. T6 of the re-review: a play moved
/// by rule 1 and deleted by rule 2 comes back as it was before 0071. Finding 4 of review 3: the
/// fold of B1, where two plays of one server share an entry until the script gives the kept row
/// its name back, so the script checks for such plays only after it gives back.
#[tokio::test]
async fn the_down_script_of_0071_gives_back_every_play_it_changed() {
    let Some(t) = TestDb::bare("plays_repair_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(70, p).await.unwrap();
    for rows in [REPAIRED, IN_USE, HISTORY_ENTRY, MOVED_THEN_GONE, FOLD] {
        store_before_0071(p, rows).await;
    }
    let before = plays_state(p).await;
    upgrade_to_0071(p).await.expect("the upgrade applies");
    let first = repair_counts(p).await;
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM plays_repair_0071")
        .fetch_one(p)
        .await
        .unwrap();
    assert!(saved > 0, "{first}");

    roll_back_0071(p).await.expect("the down script applies");
    let after = plays_state(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    let newest: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(p)
        .await
        .unwrap();
    assert!(newest < 71, "{newest}");

    upgrade_to_0071(p).await.expect("0071 applies again");
    assert_eq!(repair_counts(p).await, first);
    t.drop_db().await;
}

/// B4 of the review of #187: the down script of 0071 refuses, and changes nothing, while a
/// migration applied after 71 stands (a later version, or another branch's below it applied
/// after it), and where two plays of one server share a Tautulli row (a reinstalled Tautulli's:
/// the version before 0071 holds one per server).
#[tokio::test]
async fn the_down_script_of_0071_refuses_what_the_version_before_cannot_hold() {
    let Some(t) = TestDb::bare("plays_repair_refused").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(70, p).await.unwrap();
    store_before_0071(p, REPAIRED).await;
    upgrade_to_0071(p).await.expect("the upgrade applies");
    let migrated = plays_state(p).await;
    let below: i64 = sqlx::query_scalar::<_, Option<i64>>(
        "SELECT max(v)::bigint FROM generate_series(1, 70) v
         WHERE NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version = v)",
    )
    .fetch_one(p)
    .await
    .unwrap()
    .expect("a version below 71 that no migration uses");
    for (version, why) in [
        (72, "a later version"),
        (below, "another branch's, after 71"),
    ] {
        // Separate the two reasons. The higher number predates 71, and the
        // lower number can only be detected by when it was installed.
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum,
                                           execution_time, installed_on)
             SELECT $1, 'another branch', true, '\\x00'::bytea, 0,
                    installed_on + CASE WHEN $1 > 71 THEN interval '-1 minute'
                                        ELSE interval '1 minute' END
             FROM _sqlx_migrations WHERE version = 71",
        )
        .bind(version)
        .execute(p)
        .await
        .unwrap();
        let refused = roll_back_0071(p).await.expect_err(why);
        assert!(
            refused
                .to_string()
                .contains("a migration was applied after 71"),
            "{why}: {refused}"
        );
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
            .bind(version)
            .execute(p)
            .await
            .unwrap();
        assert_eq!(plays_state(p).await, migrated, "{why}");
    }

    // A reinstalled Tautulli's row 7801 names two plays of the Plex server.
    let recorded = Recorded::new();
    let deps = make_deps(p, &recorded);
    let how = ("direct play", "lan", "Android", "TV");
    let wrote = plays::absorb_all(
        &deps,
        vec![
            sitting(
                7801,
                5,
                "alice",
                ("movie", "60", "Movie 60"),
                None,
                at_hour(50),
                60,
                how,
            ),
            sitting(
                7801,
                6,
                "bob",
                ("movie", "61", "Movie 61"),
                None,
                at_hour(80),
                60,
                how,
            ),
        ],
    )
    .await
    .unwrap();
    assert_eq!(wrote.new, 2);
    let shared = plays_state(p).await;
    let refused = roll_back_0071(p)
        .await
        .expect_err("two plays of one server share a Tautulli row");
    assert!(
        refused
            .to_string()
            .contains("two plays of one server share an entry of its history or a Tautulli row"),
        "{refused}"
    );
    assert_eq!(plays_state(p).await, shared);
    t.drop_db().await;
}

/// S1 of the review of #187: a play Tautulli told of while no Plex server was configured stands
/// under Tautulli's id. Once the Plex server Tautulli reads is configured, its history's entry of
/// that play finds it (the same item and person at a near time): the play moves to the server and
/// is one play, read again by either. A play Tautulli told of from before the server's id stood
/// for the server it stands for now is another server's: an entry of the same key joins it not.
#[tokio::test]
async fn a_play_tautulli_told_of_without_plex_meets_its_entry_of_the_history() {
    let Some(t) = TestDb::new("plays_tautulli_meets").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let day = Utc::now() - chrono::Duration::days(1);
    let h = |n: i64| day + chrono::Duration::hours(n);
    let told = |id: i64, key: &str, start: DateTime<Utc>, server: &str| {
        let mut r = sitting(
            id,
            OWNER_IN_TAUTULLI,
            "owner",
            ("movie", key, "Movie"),
            None,
            start,
            120,
            ("direct play", "lan", "Android", "TV"),
        );
        r.server = server.to_string();
        r.account_id = Some(1);
        r
    };
    let of_item = |key: &'static str| {
        let pool = t.pool.clone();
        async move {
            sqlx::query_as::<_, (String, Option<i64>, Option<i64>, Option<i64>)>(
                "SELECT server, history_id, tautulli_id, account_id FROM plays
                 WHERE rating_key = $1 ORDER BY id",
            )
            .bind(key)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let alone = plays::absorb_all(&deps, vec![told(7601, "40", h(0), "tautulli")])
        .await
        .unwrap();
    assert_eq!(alone.new, 1);
    let entry = plays::absorb_all(&deps, vec![plex_entry(9100, "40", "Movie", h(2))])
        .await
        .unwrap();
    assert_eq!((entry.new, entry.changed), (0, 1));
    let one = vec![("plex".to_string(), Some(9100), Some(7601), Some(1))];
    assert_eq!(of_item("40").await, one);
    // Tautulli reads its row again, now with the Plex server configured.
    let again = plays::absorb_all(&deps, vec![told(7601, "40", h(0), "plex")])
        .await
        .unwrap();
    assert_eq!(again.new, 0);
    assert_eq!(of_item("40").await, one);

    // Another server took the id at h(10): a play Tautulli told of before is the other one's.
    sqlx::query("INSERT INTO markers (scope, name, value) VALUES ('plex', 'plays.machine', $1)")
        .bind(json!({"id": MACHINE, "since": h(10).to_rfc3339()}))
        .execute(&t.pool)
        .await
        .unwrap();
    plays::absorb_all(&deps, vec![told(7602, "41", h(8), "tautulli")])
        .await
        .unwrap();
    let entry = plays::absorb_all(&deps, vec![plex_entry(9101, "41", "Movie", h(11))])
        .await
        .unwrap();
    assert_eq!(entry.new, 1);
    assert_eq!(of_item("41").await.len(), 2);
    t.drop_db().await;
}

/// S2 of the review of #187: another Plex server answers at the address, and its sessions are read
/// before the next history pass. The sessions pass confirms the server first: the plays of the one
/// before are retired, and the play the new one's sessions tell of stays its own, open.
#[tokio::test]
async fn a_new_server_s_first_sessions_are_its_own() {
    let Some(t) = TestDb::new("plays_new_machine").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "40 entries, 40 new plays"
    );
    record_identity(&recorded, OTHER_MACHINE);
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions"),
        200,
        &session("playing", 60),
    );
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions/history/all"),
        200,
        &history_page(&[], 0),
    );
    let mut following = plays::Following::default();
    assert_eq!(following.read(&deps, &server).await.unwrap(), 1);
    plays::server_history_pass(&deps, &server).await.unwrap();
    let on: Vec<String> =
        sqlx::query_scalar("SELECT server FROM plays WHERE session_id IS NOT NULL")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(on, ["plex"]);
    assert_eq!(
        plays_by_server(&t.pool).await,
        vec![
            ("plex".to_string(), 1),
            ("retired:plex:0123456789abcdef".to_string(), 40)
        ]
    );
    assert!(session_plays(&t.pool).await[0].1, "the play goes on");
    t.drop_db().await;
}

/// S2 of the review of #187, from the other side: a pass of the history meets another Plex server
/// while a session of the one before is followed, between two confirmations of the sessions. The
/// next reading finds the machine changed and takes up the sessions from the table: the play of the
/// one before stays retired, ended at its last reading, and nothing is written again under the id.
#[tokio::test]
async fn a_session_of_the_server_before_is_not_written_again_under_the_id() {
    let Some(t) = TestDb::new("plays_machine_met_by_history").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let sessions = format!("{PLEX}/status/sessions");
    recorded.answer(Method::Get, &sessions, 200, &session("playing", 60));
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    assert_eq!(
        plays::server_history_pass(&deps, &server).await.unwrap(),
        "40 entries, 40 new plays"
    );
    let mut following = plays::Following::default();
    assert_eq!(following.read(&deps, &server).await.unwrap(), 1);

    record_identity(&recorded, OTHER_MACHINE);
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/status/sessions/history/all"),
        200,
        &history_page(&[], 0),
    );
    plays::server_history_pass(&deps, &server).await.unwrap();
    recorded.answer(
        Method::Get,
        &sessions,
        200,
        &fixture("plex_sessions_idle.json"),
    );
    assert_eq!(following.read(&deps, &server).await.unwrap(), 0);
    assert_eq!(
        plays_by_server(&t.pool).await,
        vec![("retired:plex:0123456789abcdef".to_string(), 41)]
    );
    t.drop_db().await;
}

/// N2 and T7 of the review of #187: a machine identifier is letters, digits and `-`, 64 at most.
/// Anything else (a NUL, ten thousand characters) is none: the history pass reads on, and no name
/// of a server or of its cursor grows past the bound.
#[tokio::test]
async fn a_machine_identifier_out_of_its_bounds_is_none() {
    let Some(t) = TestDb::new("plays_odd_machine").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    plays::server_history_pass(&deps, &server).await.unwrap();
    let long = "x".repeat(10_000);
    for machine in ["a\u{0}b", long.as_str(), MACHINE] {
        record_identity(&recorded, machine);
        let pass = plays::server_history_pass(&deps, &server).await;
        assert!(pass.is_ok(), "{} characters: {pass:?}", machine.len());
    }
    let (server_name, cursor): (i32, i32) = sqlx::query_as(
        "SELECT coalesce((SELECT max(length(server)) FROM plays), 0),
                coalesce((SELECT max(length(source)) FROM play_sources), 0)",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let bound = "retired:plex:".len() as i32 + 64;
    assert!(
        server_name <= bound && cursor <= bound + ":history".len() as i32,
        "{server_name}, {cursor}"
    );
    assert_eq!(
        plays_by_server(&t.pool).await,
        vec![("plex".to_string(), 40)]
    );
    t.drop_db().await;
}

/// N5 of the review of #187: a play is found by its Tautulli id however many plays share that id.
/// A Tautulli reinstalled again and again gave its row 7700 to twenty-five plays, each of another
/// item; Tautulli tells of the last of them again with the Plex server configured: one play.
#[tokio::test]
async fn a_play_is_found_by_its_tautulli_id_however_many_plays_share_it() {
    let Some(t) = TestDb::new("plays_many_generations").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let start = Utc::now() - chrono::Duration::days(40);
    let play = |n: i64, server: &str| {
        let key = (1000 + n).to_string();
        let title = format!("Movie {n}");
        let mut r = sitting(
            7700,
            5,
            "alice",
            ("movie", key.as_str(), title.as_str()),
            None,
            start + chrono::Duration::days(n),
            60,
            ("direct play", "lan", "Android", "TV"),
        );
        r.server = server.to_string();
        r
    };
    let generations: Vec<PlayRecord> = (0..25).map(|n| play(n, "tautulli")).collect();
    assert_eq!(plays::absorb_all(&deps, generations).await.unwrap().new, 25);
    let again = plays::absorb_all(&deps, vec![play(24, "plex")])
        .await
        .unwrap();
    assert_eq!(again.new, 0);
    assert_eq!(by_tautulli_all(&t.pool, 7700).await.len(), 25);
    t.drop_db().await;
}

/// The plays as (id, item, server), by id.
async fn items_and_servers(pool: &PgPool) -> Vec<(i64, String, String)> {
    sqlx::query_as("SELECT id, rating_key, server FROM plays ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Plays as `items_and_servers` reads them: (id, item, server).
fn on(rows: &[(i64, &str, &str)]) -> Vec<(i64, String, String)> {
    rows.iter()
        .map(|(id, item, server)| (*id, item.to_string(), server.to_string()))
        .collect()
}

/// The repair's counts of twins: removed, moved, kept by a guard.
async fn twin_counts(pool: &PgPool) -> (Value, Value, Value) {
    let c = repair_counts(pool).await;
    (
        c["duplicatesRemoved"].clone(),
        c["keptMoved"].clone(),
        c["heldByGuard"].clone(),
    )
}

/// B1 and T1 of the re-review of #187: a play folded into the name in use where another play
/// holds its entry there (Movie P2 beside Movie New), and twins left where one of them stays
/// (Movie P3). After 0071 two plays of the Plex id share entry 900 until the down script gives the
/// kept row its retired name back.
const FOLD: &[&str] = &[
    "('retired:plex:aaaa', 'Movie P2', '57', 1, 900, 220, NULL, 50, 51, 51,
      '{\"server\": {}, \"tautulli\": {\"user_id\": 16289551}}')",
    "('plex', 'Movie P2', '57', 1, NULL, 220, NULL, 50, 51, NULL,
      '{\"tautulli\": {\"user_id\": 16289551}}')",
    "('plex', 'Movie New', '90', 1, 900, NULL, NULL, 60, NULL, 60, '{\"server\": {}}')",
    "('retired:plex:aaaa', 'Movie P3', '58', 5, 910, NULL, NULL, 52, 53, 53,
      '{\"server\": {}}')",
    "('retired:plex:bbbb', 'Movie P3', '58', 5, 910, NULL, 'pqr-678', 52, 53, 53,
      '{\"server\": {}, \"live\": {}}')",
    "('plex', 'Movie P3', '58', 5, 910, NULL, NULL, 52, NULL, 53, '{\"server\": {}}')",
];

/// B1 and T1 of the re-review of #187: a play is folded into the name in use even where another
/// play holds its entry there. Main renamed Plex at a new address, the server's database was
/// rebuilt (its history numbered again from 1), and Tautulli's whole read stored each row again
/// under the id: Movie P2's twin under the id goes, and its kept row takes the id, beside Movie
/// New, which holds entry 900 of the rebuilt history. Where a twin stays (Movie P3's, held for a
/// session its kept row lacks), the kept row keeps its retired name, and its twin under the id
/// stays too: neither is deleted for a play that would then stand on a retired name only.
#[tokio::test]
async fn migration_0071_folds_a_play_into_the_name_in_use_where_another_holds_its_entry() {
    let Some(t) = TestDb::bare("plays_repair_fold").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(&t.pool, FOLD).await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    assert_eq!(
        items_and_servers(&t.pool).await,
        on(&[
            (1, "57", "plex"),
            (3, "90", "plex"),
            (4, "58", "retired:plex:aaaa"),
            (5, "58", "retired:plex:bbbb"),
            (6, "58", "plex"),
        ])
    );
    assert_eq!(twin_counts(&t.pool).await, (json!(1), json!(1), json!(2)));
    t.drop_db().await;
}

/// N4 of the re-review of #187: a play stored under the Plex id and again under Tautulli's id
/// (Plex removed for a while, then configured again) keeps the name in use it has: the oldest row
/// stays, under the Plex id, in its server's filter and with the owner's person there.
#[tokio::test]
async fn migration_0071_keeps_a_play_under_the_name_in_use_it_has() {
    let Some(t) = TestDb::bare("plays_repair_keeps_name").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('plex', 'Movie N', '30', 1, NULL, 205, NULL, 18, 19, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
            "('tautulli', 'Movie N', '30', 16289551, NULL, 205, NULL, 18, 19, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    assert_eq!(items_and_servers(&t.pool).await, on(&[(1, "30", "plex")]));
    assert_eq!(twin_counts(&t.pool).await, (json!(1), json!(0), json!(0)));
    t.drop_db().await;
}

/// N1 of the re-review of #187: a twin a guard keeps counts once, however many rules keep it. Row
/// 3 holds a Tautulli row its twin of one entry lacks (rule 1), and an entry its twin of one
/// Tautulli row lacks (rule 2).
#[tokio::test]
async fn migration_0071_counts_each_twin_a_guard_keeps_once() {
    let Some(t) = TestDb::bare("plays_repair_held_once").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('tautulli', 'Movie S2', '61', 5, NULL, 216, NULL, 26, 27, NULL,
              '{\"tautulli\": {\"user_id\": 5}}')",
            "('retired:plex:aaaa', 'Movie S2', '61', 5, 811, NULL, NULL, 26, NULL, 26,
              '{\"server\": {}}')",
            "('plex', 'Movie S2', '61', 5, 811, 216, NULL, 26, 27, 26,
              '{\"server\": {}, \"tautulli\": {\"user_id\": 5}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    assert_eq!(
        items_and_servers(&t.pool).await,
        on(&[
            (1, "61", "tautulli"),
            (2, "61", "retired:plex:aaaa"),
            (3, "61", "plex"),
        ])
    );
    assert_eq!(twin_counts(&t.pool).await, (json!(0), json!(0), json!(1)));
    t.drop_db().await;
}

/// Finding 6 of review 3: a twin a guard of rule 1 keeps and rule 2 then deletes is not counted
/// as kept. One entry of the history under three names of the server: rule 1 keeps the oldest
/// (entry alone) and holds both others, which hold a Tautulli row it lacks. Rule 2 finds those two
/// one Tautulli row, keeps the older (moved to the name in use) and deletes the newer.
#[tokio::test]
async fn migration_0071_counts_no_twin_a_later_rule_deleted() {
    let Some(t) = TestDb::bare("plays_repair_held_then_gone").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('retired:plex:aaaa', 'Movie S5', '74', 5, 812, NULL, NULL, 26, NULL, 26,
              '{\"server\": {}}')",
            "('retired:plex:bbbb', 'Movie S5', '74', 5, 812, 217, NULL, 26, 27, 26,
              '{\"server\": {}, \"tautulli\": {\"user_id\": 5}}')",
            "('plex', 'Movie S5', '74', 5, 812, 217, NULL, 26, 27, 26,
              '{\"server\": {}, \"tautulli\": {\"user_id\": 5}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    assert_eq!(
        items_and_servers(&t.pool).await,
        on(&[(1, "74", "retired:plex:aaaa"), (2, "74", "plex")])
    );
    assert_eq!(twin_counts(&t.pool).await, (json!(1), json!(1), json!(1)));
    t.drop_db().await;
}

/// Finding 2 of review 3: the owner's Tautulli id is proven before the twins go. Tautulli was
/// configured before Plex: its row was stored under Tautulli's id with Tautulli's user as the
/// account, and again under the Plex id with the owner account. Rule 2 keeps the first and
/// deletes the second, the only proof; the proof read before the twins still gives the kept play
/// the owner account.
#[tokio::test]
async fn migration_0071_proves_the_owner_by_a_twin_it_deletes() {
    let Some(t) = TestDb::bare("plays_repair_owner_twin").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('tautulli', 'Movie C6', '75', 16289551, NULL, 350, NULL, 0, 1, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
            "('plex', 'Movie C6', '75', 1, NULL, 350, NULL, 0, 1, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    assert_eq!(
        accounts(&t.pool).await,
        vec![("Movie C6".to_string(), Some(1))]
    );
    assert_eq!(
        items_and_servers(&t.pool).await,
        on(&[(1, "75", "tautulli")])
    );
    let counts = repair_counts(&t.pool).await;
    assert_eq!(
        (
            counts["duplicatesRemoved"].clone(),
            counts["ownerIds"].clone(),
            counts["ownerRows"].clone()
        ),
        (json!(1), json!(1), json!(1))
    );
    t.drop_db().await;
}

/// T2 of the re-review of #187: a kept row that holds an entry of the history takes the name in
/// use of its server before a newer retired name: the twins of its Tautulli row stand under the
/// Plex id and under a retired name newer than its own.
#[tokio::test]
async fn migration_0071_brings_a_play_with_an_entry_to_its_server_s_name_in_use() {
    let Some(t) = TestDb::bare("plays_repair_entry_in_use").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('retired:plex:aaaa', 'Movie P4', '62', 1, 920, 221, NULL, 54, 55, 55,
              '{\"server\": {}, \"tautulli\": {\"user_id\": 16289551}}')",
            "('plex', 'Movie P4', '62', 1, NULL, 221, NULL, 54, 55, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
            "('retired:plex:bbbb', 'Movie P4', '62', 1, NULL, 221, NULL, 54, 55, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    assert_eq!(items_and_servers(&t.pool).await, on(&[(1, "62", "plex")]));
    assert_eq!(twin_counts(&t.pool).await, (json!(2), json!(1), json!(0)));
    t.drop_db().await;
}

/// T3 of the re-review of #187: a play of the sessions proves no owner. Its account is the owner's
/// and its Tautulli row names another user (an earlier release merged the two): the other user's
/// plays keep their account.
#[tokio::test]
async fn migration_0071_proves_no_owner_by_a_play_of_the_sessions() {
    let Some(t) = TestDb::bare("plays_repair_owner_session").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('plex', 'Movie S3', '63', 1, NULL, 320, 'stu-901', 0, 1, NULL,
              '{\"tautulli\": {\"user_id\": 30303244}, \"live\": {}}')",
            "('tautulli', 'Movie F4', '64', 30303244, NULL, 321, NULL, 2, 3, NULL,
              '{\"tautulli\": {\"user_id\": 30303244}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    let of = |title: &str, account: i64| (title.to_string(), Some(account));
    assert_eq!(
        accounts(&t.pool).await,
        vec![of("Movie S3", 1), of("Movie F4", 30_303_244)]
    );
    let counts = repair_counts(&t.pool).await;
    assert_eq!(
        (counts["ownerIds"].clone(), counts["ownerRows"].clone()),
        (json!(0), json!(0))
    );
    t.drop_db().await;
}

/// T4 of the re-review of #187: with the owner's Tautulli id proven, only the plays whose account
/// and Tautulli user are both that id take the owner account. A play under that account whose
/// Tautulli row names another user, or none, keeps it.
#[tokio::test]
async fn migration_0071_gives_the_owner_only_the_plays_of_the_proven_user() {
    let Some(t) = TestDb::bare("plays_repair_owner_user").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('tautulli', 'Movie C5', '65', 1, NULL, 330, NULL, 0, 1, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
            "('tautulli', 'Movie G5', '66', 16289551, NULL, 331, NULL, 2, 3, NULL,
              '{\"tautulli\": {\"user_id\": 30303244}}')",
            "('plex', 'Movie H5', '67', 16289551, NULL, 332, NULL, 4, 5, NULL,
              '{\"tautulli\": {}}')",
            "('tautulli', 'Movie E5', '68', 16289551, NULL, 333, NULL, 6, 7, NULL,
              '{\"tautulli\": {\"user_id\": 16289551}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    let of = |title: &str, account: i64| (title.to_string(), Some(account));
    assert_eq!(
        accounts(&t.pool).await,
        vec![
            of("Movie C5", 1),
            of("Movie G5", 16_289_551),
            of("Movie H5", 16_289_551),
            of("Movie E5", 1),
        ]
    );
    let counts = repair_counts(&t.pool).await;
    assert_eq!(
        (counts["ownerIds"].clone(), counts["ownerRows"].clone()),
        (json!(1), json!(1))
    );
    t.drop_db().await;
}

/// T5 of the re-review of #187: rows of one Tautulli row whose user is missing, or written as a
/// string, prove no twin: they stay two plays each.
#[tokio::test]
async fn migration_0071_pairs_no_tautulli_rows_without_a_numeric_user() {
    let Some(t) = TestDb::bare("plays_repair_no_user").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(
        &t.pool,
        &[
            "('retired:plex:aaaa', 'Movie Z5', '69', 7, NULL, 340, NULL, 0, 1, NULL,
              '{\"tautulli\": {}}')",
            "('tautulli', 'Movie Z5', '69', 7, NULL, 340, NULL, 0, 1, NULL,
              '{\"tautulli\": {}}')",
            "('retired:plex:aaaa', 'Movie Z6', '70', 7, NULL, 341, NULL, 2, 3, NULL,
              '{\"tautulli\": {\"user_id\": \"7\"}}')",
            "('tautulli', 'Movie Z6', '70', 7, NULL, 341, NULL, 2, 3, NULL,
              '{\"tautulli\": {\"user_id\": \"7\"}}')",
        ],
    )
    .await;
    db::migrate(&t.pool).await.expect("the migrations apply");
    assert_eq!(
        items_and_servers(&t.pool).await,
        on(&[
            (1, "69", "retired:plex:aaaa"),
            (2, "69", "tautulli"),
            (3, "70", "retired:plex:aaaa"),
            (4, "70", "tautulli"),
        ])
    );
    assert_eq!(twin_counts(&t.pool).await, (json!(0), json!(0), json!(0)));
    t.drop_db().await;
}

/// S2 and T8 of the re-review of #187: the copies 0071 saved follow the owner's settings. With
/// addresses turned off, no copy keeps one (the play's own, Tautulli's in its record, nor the
/// three of a session's record: a Plex player's address and public address, and a Jellyfin or
/// Emby session's remote end, finding 5 of review 3); with a retention, the copies of plays that
/// started before it go with the plays.
#[tokio::test]
async fn the_saved_copies_of_0071_follow_the_address_and_retention_settings() {
    let Some(t) = TestDb::bare("plays_repair_copies").await else {
        return;
    };
    db::MIGRATOR.run_to(70, &t.pool).await.unwrap();
    store_before_0071(&t.pool, REPAIRED).await;
    sqlx::query(
        "UPDATE plays SET address = '10.0.0.7',
                raw = raw || '{\"tautulli\": {\"ip_address\": \"10.0.0.7\"},
                               \"live\": {\"Player\": {\"address\": \"10.0.0.7\",
                                                       \"remotePublicAddress\": \"203.0.113.7\"},
                                          \"RemoteEndPoint\": \"10.0.0.8\"}}'
         WHERE id = 2",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    // One session address per repair copy. No top-level or Tautulli address
    // can make these rows match if the query misses one of the three paths.
    sqlx::query(
        r#"UPDATE plays SET raw = raw || CASE id
             WHEN 3 THEN '{"live": {"Player": {"address": "192.0.2.3"}}}'::jsonb
             WHEN 4 THEN '{"live": {"Player": {"remotePublicAddress": "192.0.2.4"}}}'::jsonb
             WHEN 5 THEN '{"live": {"RemoteEndPoint": "192.0.2.5"}}'::jsonb
           END WHERE id IN (3, 4, 5)"#,
    )
    .execute(&t.pool)
    .await
    .unwrap();
    db::migrate(&t.pool).await.expect("the migrations apply");
    // Each copy that holds an address, with the places it holds one in.
    let addressed = || async {
        sqlx::query_as::<_, (i64, Vec<String>)>(
            "SELECT id, array_remove(ARRAY[
                        CASE WHEN play ->> 'address' IS NOT NULL THEN 'address' END,
                        CASE WHEN play #> '{raw,tautulli,ip_address}' IS NOT NULL
                             THEN 'tautulli.ip_address' END,
                        CASE WHEN play #> '{raw,live,Player,address}' IS NOT NULL
                             THEN 'live.Player.address' END,
                        CASE WHEN play #> '{raw,live,Player,remotePublicAddress}' IS NOT NULL
                             THEN 'live.Player.remotePublicAddress' END,
                        CASE WHEN play #> '{raw,live,RemoteEndPoint}' IS NOT NULL
                             THEN 'live.RemoteEndPoint' END], NULL) AS places
             FROM plays_repair_0071 ORDER BY id",
        )
        .fetch_all(&t.pool)
        .await
        .unwrap()
        .into_iter()
        .filter(|(_, places)| !places.is_empty())
        .collect::<Vec<_>>()
    };
    let all = [
        "address",
        "tautulli.ip_address",
        "live.Player.address",
        "live.Player.remotePublicAddress",
        "live.RemoteEndPoint",
    ];
    assert_eq!(
        addressed().await,
        vec![
            (2, all.map(String::from).to_vec()),
            (3, vec!["live.Player.address".to_string()]),
            (4, vec!["live.Player.remotePublicAddress".to_string()]),
            (5, vec!["live.RemoteEndPoint".to_string()]),
        ],
        "each session address is also the only address in a separate copy"
    );

    singularr::plays::store::forget_addresses(&t.pool)
        .await
        .unwrap();
    assert_eq!(addressed().await, Vec::<(i64, Vec<String>)>::new());

    // Copies 3 and 4 started at the cutoff. Only earlier copies may go.
    singularr::plays::store::forget_before(&t.pool, at_hour(2))
        .await
        .unwrap();
    let copies: Vec<i64> = sqlx::query_scalar("SELECT id FROM plays_repair_0071 ORDER BY id")
        .fetch_all(&t.pool)
        .await
        .unwrap();
    assert_eq!(copies, [3, 4, 5, 9, 12, 13]);
    t.drop_db().await;
}

/// A history entry is dated near the end of a viewing. In the first
/// order the second start is closer than the first start to the first entry.
#[tokio::test]
async fn consecutive_viewings_of_an_episode_keep_their_own_history_entries() {
    let Some(t) = TestDb::new("plays_consecutive").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let day = Utc::now() - chrono::Duration::days(1);
    let at = |minutes: i64| day + chrono::Duration::minutes(minutes);
    for (key, offset, order) in [("41", 0, [0, 1]), ("42", 2, [1, 0])] {
        let told = |n| {
            let mut r = sitting(
                7601 + offset + n,
                OWNER_IN_TAUTULLI,
                "owner",
                ("episode", key, "Episode"),
                Some(("Series", "11", 1, 2)),
                at(n * 21),
                20,
                ("direct play", "lan", "Desktop", "TV"),
            );
            r.server = "tautulli".to_string();
            r.account_id = Some(1);
            r
        };
        let alone = plays::absorb_all(&deps, vec![told(0), told(1)])
            .await
            .unwrap();
        assert_eq!(alone.new, 2);
        for n in order {
            let mut entry = plex_entry(9100 + offset + n, key, "Episode", at(n * 21 + 19));
            entry.kind = "episode".to_string();
            let batch = plays::absorb_all(&deps, vec![entry]).await.unwrap();
            assert_eq!((batch.new, batch.changed), (0, 1));
        }
        let links: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT history_id, tautulli_id FROM plays WHERE rating_key = $1 ORDER BY history_id",
        )
        .bind(key)
        .fetch_all(&t.pool)
        .await
        .unwrap();
        assert_eq!(
            links,
            vec![
                (9100 + offset, 7601 + offset),
                (9101 + offset, 7602 + offset)
            ]
        );
    }
    t.drop_db().await;
}

/// The twelve-hour limit is measured from the same time as the
/// ordering. Without a stop, the start is still the available time.
#[tokio::test]
async fn the_history_uses_the_stop_window_and_keeps_a_play_without_a_stop() {
    let Some(t) = TestDb::new("plays_stop_window").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let day = Utc::now() - chrono::Duration::days(1);
    for (key, n, minutes) in [("41", 0, 800), ("42", 1, 0)] {
        let mut r = sitting(
            7601 + n,
            OWNER_IN_TAUTULLI,
            "owner",
            ("movie", key, "Movie"),
            None,
            day,
            20,
            ("direct play", "lan", "Desktop", "TV"),
        );
        r.server = "tautulli".to_string();
        r.account_id = Some(1);
        let mark = day + chrono::Duration::minutes(minutes);
        r.stopped_at = (minutes != 0).then_some(mark);
        let alone = plays::absorb_all(&deps, vec![r]).await.unwrap();
        assert_eq!(alone.new, 1);
        let entry = plex_entry(9100 + n, key, "Movie", mark);
        let batch = plays::absorb_all(&deps, vec![entry]).await.unwrap();
        assert_eq!((batch.new, batch.changed), (0, 1));
    }
    t.drop_db().await;
}

/// N2 of the re-review of #187: an entry of the history joins the play Tautulli alone told of
/// that is nearest in time. The owner watched one movie twice in a day, ten hours apart, while no
/// Plex server was configured; the entry of the second viewing joins the second play.
#[tokio::test]
async fn an_entry_of_the_history_joins_the_nearest_play_tautulli_alone_told_of() {
    let Some(t) = TestDb::new("plays_tautulli_nearest").await else {
        return;
    };
    let recorded = Recorded::new();
    let deps = make_deps(&t.pool, &recorded);
    let day = Utc::now() - chrono::Duration::days(1);
    let h = |n: i64| day + chrono::Duration::hours(n);
    let told = |id: i64, start: DateTime<Utc>| {
        let mut r = sitting(
            id,
            OWNER_IN_TAUTULLI,
            "owner",
            ("movie", "42", "Movie"),
            None,
            start,
            120,
            ("direct play", "lan", "Android", "TV"),
        );
        r.server = "tautulli".to_string();
        r.account_id = Some(1);
        r
    };
    let alone = plays::absorb_all(&deps, vec![told(7611, h(0)), told(7612, h(10))])
        .await
        .unwrap();
    assert_eq!(alone.new, 2);
    let entry = plays::absorb_all(&deps, vec![plex_entry(9110, "42", "Movie", h(10))])
        .await
        .unwrap();
    assert_eq!((entry.new, entry.changed), (0, 1));
    let plays: Vec<(String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT server, history_id, tautulli_id FROM plays WHERE rating_key = '42' ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        plays,
        vec![
            ("tautulli".to_string(), None, Some(7611)),
            ("plex".to_string(), Some(9110), Some(7612)),
        ]
    );
    t.drop_db().await;
}

/// S1 and T7 of the re-review of #187: two confirmations of the machine at once (a pass of the
/// history and a reading of the sessions) rename the server once. The id stood for M2, then for
/// M1; now M2 answers again. Both read the marker (M1) before either renames: the first brings M2's
/// plays and cursor back to the id and retires M1's; the second, once it may write, finds the
/// marker naming M2 and changes nothing.
#[tokio::test]
async fn two_confirmations_at_once_rename_the_server_once() {
    let Some(t) = TestDb::new("plays_two_confirmations").await else {
        return;
    };
    let recorded = Recorded::new();
    record_server(&recorded);
    record_identity(&recorded, OTHER_MACHINE);
    let deps = make_deps(&t.pool, &recorded);
    let server = deps.engines.media_server().cloned().unwrap();
    let m2 = format!("retired:plex:{OTHER_MACHINE}");
    store_before_0071(
        &t.pool,
        &[
            "('plex', 'Movie M1', '71', 5, 1, NULL, NULL, 0, NULL, 0, '{\"server\": {}}')",
            &format!(
                "('{m2}', 'Movie M2', '72', 5, 1, NULL, NULL, 1, NULL, 1, '{{\"server\": {{}}}}')"
            ),
        ],
    )
    .await;
    sqlx::query("INSERT INTO play_sources (source, newest) VALUES ('plex:history', 11), ($1, 22)")
        .bind(format!("{m2}:history"))
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO markers (scope, name, value) VALUES ('plex', 'plays.machine', $1)")
        .bind(json!({"id": MACHINE, "since": at_hour(0).to_rfc3339()}))
        .execute(&t.pool)
        .await
        .unwrap();

    // The markers are held until both confirmations wait to read them: both read M1.
    let mut gate = t.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE markers IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let release = async {
        let mut waiting = 0;
        for _ in 0..10_000 {
            waiting = sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation
                 WHERE c.relname = 'markers' AND NOT l.granted
                   AND l.database = (SELECT oid FROM pg_database
                                     WHERE datname = current_database())",
            )
            .fetch_one(&t.pool)
            .await
            .unwrap();
            if waiting >= 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        gate.commit().await.unwrap();
        waiting
    };
    let (first, second, waited) = tokio::join!(
        plays::confirm_server(&deps, &server),
        plays::confirm_server(&deps, &server),
        release
    );
    assert_eq!(waited, 2, "both confirmations wait to read the marker");
    first.unwrap();
    second.unwrap();

    let held: Vec<(String, String)> = sqlx::query_as("SELECT title, server FROM plays ORDER BY id")
        .fetch_all(&t.pool)
        .await
        .unwrap();
    let m1 = format!("retired:plex:{MACHINE}");
    assert_eq!(
        held,
        vec![
            ("Movie M1".to_string(), m1.clone()),
            ("Movie M2".to_string(), "plex".to_string()),
        ]
    );
    let cursors: Vec<(String, Option<i64>)> =
        sqlx::query_as("SELECT source, newest FROM play_sources ORDER BY source")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(
        cursors,
        vec![
            ("plex:history".to_string(), Some(22)),
            (format!("{m1}:history"), Some(11)),
        ]
    );
    t.drop_db().await;
}
