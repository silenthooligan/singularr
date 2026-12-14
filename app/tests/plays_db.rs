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
        db::migrate(&pool).await.expect("the migrations apply");
        Some(TestDb { pool, admin, name })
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

fn record_server(recorded: &Recorded) {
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
    let env = env(&[("SINGULARR_TMDB_TOKEN", "tmdb-token")]);
    let config = Config::from(&env).unwrap();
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
    assert_eq!(options["people"][0], json!({"id": 2, "name": "friend"}));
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
/// them, the location database's aside: `kinds` picks them. No first run waits.
fn plays_schedules(deps: &PlaysDeps, kinds: &[&str]) -> Vec<Schedule> {
    runtime_jobs::schedules(deps.settings.config(), &deps.settings, Some(&deps.engines))
        .into_iter()
        .filter(|s| kinds.contains(&s.kind.as_str()))
        .map(|mut s| {
            s.jitter = Duration::ZERO;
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

/// A play of the sessions: its session, whether it is open, its watched seconds, when it was last
/// written.
type SessionPlay = (Option<String>, bool, Option<i32>, DateTime<Utc>);

/// The plays the sessions told of, oldest first. The histories' plays are left out.
async fn session_plays(pool: &PgPool) -> Vec<SessionPlay> {
    sqlx::query_as(
        "SELECT session_id, stopped_at IS NULL, watched_secs, updated_at FROM plays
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
/// ends at the next reading that is written, as of the last reading that saw it.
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
    failed(&t.pool, "plex:sessions").await;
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
    // The one reading that saw it.
    assert_eq!(stopped, Some(started));
    assert!(started < seen);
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
        sqlx::query_scalar("SELECT updated_at FROM plays WHERE rating_key = '5003'")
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
