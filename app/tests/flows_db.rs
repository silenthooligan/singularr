//! Database-backed tests of the processing controller's flows: the folder that pins them, the
//! versions a start records, the routes that read them (list, one flow, versions, export, the
//! flow in Tdarr, the parity), and the owner's save and import with the checks at save.
//!
//! Like `db.rs`, they run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may
//! create databases on, and say so and pass otherwise. Each test makes a database of its own
//! and drops it afterwards, and a flows folder of its own in the system's temporary folder. No
//! test talks to a real integration.
#![cfg(feature = "ssr")]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::core::auth::{self, Caller};
use singularr::core::config::Config;
use singularr::core::journal::Journal;
use singularr::core::model::{EventQuery, NewApiKey, Paging};
use singularr::core::outbound::recorded::Recorded;
use singularr::core::outbound::{Allowlist, Outbound};
use singularr::core::{db, store as core_store};
use singularr::engines::service::EngineSet;
use singularr::homemovies::service::HomeMovies;
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::policy::{ActivePolicy, PolicyCell};
use singularr::processing::flows;
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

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

const OWNER: (&str, &str) = ("x-auth-request-email", "owner@example.com");

/// The application state over a test database, with these variables beside the minimum.
fn state(pool: &PgPool, journal: Journal, extra: &[(&'static str, &'static str)]) -> AppState {
    let mut env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
    ]);
    env.extend(extra.iter().copied());
    let config = Config::from(&env).unwrap();
    let out = Outbound::with_transport(Allowlist::with_metadata_providers(), Recorded::new());
    let settings = Arc::new(Settings::new(&config, &env, None));
    AppState::new(Inner {
        engines: Arc::new(EngineSet::from_config(&config, &out)),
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
        journal,
        policy: PolicyCell::handle(ActivePolicy::builtin()),
    })
}

/// A request's status, its body's text and its body as JSON (null when it is none).
async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut req = Request::builder().method(method).uri(path);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, text, json)
}

/// The contract's HEVC conversion, with a ceiling by height for episodes.
const CONVERT: &str = r#"
[flow]
key = "convert-hevc"
name = "Convert to HEVC"
applies = { file = { video_codec = ["H264"] } }

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }
cap = { of_source = 0.90 }
dolby_vision = "copy"
by_kind.episode.by_height = { "1080p" = { cap = { of_source = 0.90, max_kbps = 6000 } } }

[[step]]
kind = "audio"
default = "original"
codec = "opus"
pass_target = true

[[step]]
kind = "verify"
health = "quick"
video_coverage = 0.90

[output]
group = ["GRP", "source", "ALT"]
to = "manager"
"#;

/// A flow that serves one of the two queue roots.
const SHRINK: &str = r#"
[flow]
key = "shrink"
name = "Shrink"
roots = ["media"]

[[step]]
kind = "check"
when = { file = { max_size_gb = 0.048828125 } }
then = "skip"
reason = "At most 50 MiB"

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 28 }
cap = { max_kbps = 3500 }

[[step]]
kind = "audio"
codec = "opus"

[output]
group = ["LOW"]
to = "manager"
"#;

/// A flow the checks at save refuse: its copied video is scaled.
const BAD: &str = r#"
[flow]
key = "bad"
name = "Bad"

[[step]]
kind = "video"
codec = "copy"
scale = "1080p"

[output]
to = "in_place"
"#;

/// A flows folder of its own: the two flows, one the checks refuse, a controller file and its
/// library template.
fn flows_folder(test: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("singularr-flows-{test}-{nanos:x}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("convert-hevc.toml"), CONVERT).unwrap();
    std::fs::write(dir.join("shrink.toml"), SHRINK).unwrap();
    std::fs::write(dir.join("bad.toml"), BAD).unwrap();
    std::fs::write(
        dir.join("_controller.toml"),
        r#"
launcher = "/toolkit/run"
library_template = "_library.json"

[[root]]
id = "media"
path = "/srv/media/queue"
cache = "/srv/media/cache"

[[root]]
id = "lib"
path = "/srv/lib/queue"
cache = "/srv/lib/cache"
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("_library.json"),
        json!({"containerFilter": "mkv,mp4", "decisionMaker": {"settingsFlows": true}, "priority": 3})
            .to_string(),
    )
    .unwrap();
    dir
}

async fn saved_events(pool: &PgPool) -> Vec<singularr::core::model::Event> {
    core_store::list_events(
        pool,
        &EventQuery {
            kind: Some(flows::SAVED.into()),
            ..EventQuery::default()
        },
        Paging::new(None, None),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn pinned_flows_are_recorded_read_only_and_imported_to_edit() {
    let Some(t) = TestDb::new("flows_pinned").await else {
        return;
    };
    let dir = flows_folder("pinned");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let state = state(&t.pool, journal.clone(), &[("SINGULARR_FLOWS", path)]);
    assert_eq!(flows::origin(&state.settings), flows::Origin::File);

    // A start records each pinned flow once, and only a file that changed again. A file the
    // checks at save refuse is no flow in force: a problem of the folder.
    let folder = flows::read_folder(path);
    assert_eq!(folder.flows.len(), 2);
    assert_eq!(folder.problems.len(), 1, "{:?}", folder.problems);
    assert_eq!(
        (
            folder.problems[0].file.as_str(),
            folder.problems[0].what.as_str()
        ),
        ("bad.toml", "Refused")
    );
    assert_eq!(
        flows::record_pinned(&t.pool, &journal, &folder)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        flows::record_pinned(&t.pool, &journal, &folder)
            .await
            .unwrap(),
        0
    );
    let events = saved_events(&t.pool).await;
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.subject_type == "flow"));
    assert!(events.iter().any(|e| e.actor == "file:convert-hevc.toml"));

    let app = routes::router(state.clone());
    let (status, _, list) = call(&app, "GET", "/api/v1/processing/flows", &[OWNER], None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["source"]["kind"], "file");
    // The problem names the file, and its detail is the owner's.
    let problem = &list["source"]["problems"][0];
    assert_eq!(problem["file"], "bad.toml");
    assert!(
        problem["detail"]
            .as_str()
            .is_some_and(|d| d.contains("copies the video")),
        "{problem}"
    );
    assert_eq!(list["controller"]["launcher"], "/toolkit/run");
    assert_eq!(list["controller"]["runner"], true);
    assert_eq!(list["controller"]["roots"].as_array().unwrap().len(), 2);
    let all = list["flows"].as_array().unwrap();
    assert_eq!(all.len(), 2);
    let hevc = &all[0];
    assert_eq!(
        (
            &hevc["key"],
            &hevc["version"],
            &hevc["source"],
            &hevc["file"]
        ),
        (
            &json!("convert-hevc"),
            &json!(1),
            &json!("file"),
            &json!("convert-hevc.toml")
        )
    );
    assert_eq!(hevc["applies"], "video h264");
    assert_eq!(
        hevc["condition"],
        json!({"file": {"video_codec": ["H264"]}})
    );
    assert_eq!(hevc["workerFlow"], "singularr-convert-hevc");
    assert_eq!(hevc["steps"], json!(["Video", "Audio", "Verify"]));
    assert_eq!(
        hevc["runs"],
        json!({"runs": 0, "savedBytes": 0, "failed": 0})
    );

    // The form of every flow, made from the model.
    let (status, _, form) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/schema",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{form}");
    let kinds: Vec<&str> = form["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "check",
            "video",
            "choose_by_probe",
            "quality_search",
            "audio",
            "subtitles",
            "container",
            "verify"
        ]
    );
    assert_eq!(form["columns"].as_array().unwrap().len(), 8);
    assert_eq!(
        form["steps"][1]["groups"][0]["fields"][0],
        json!({"key": "codec", "label": "Codec", "type": "choice", "required": true,
               "choices": [{"value": "hevc", "label": "HEVC"}, {"value": "av1", "label": "AV1"},
                           {"value": "h264", "label": "H.264"}, {"value": "copy", "label": "Copy"}]})
    );
    assert_eq!(hevc["roots"], json!(["media", "lib"]));
    assert_eq!(hevc["tdarr"], "missing");
    assert_eq!(all[1]["roots"], json!(["media"]));

    // One flow: its steps as cards with their settings, the settings some files take apart.
    let (status, _, one) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{one}");
    assert_eq!(one["editable"], false);
    let video = &one["cards"][0];
    assert_eq!(
        (&video["label"], &video["smart"]),
        (&json!("Video"), &json!(true))
    );
    assert!(
        video["settings"]
            .as_array()
            .unwrap()
            .contains(&json!({"key": "quality", "value": "cq 23"}))
    );
    assert_eq!(
        video["variants"],
        json!([{"when": "episode, 1080p", "settings": [{"key": "cap", "value": "0.90 of source, 6000 kbps"}]}])
    );
    assert!(
        one["output"]
            .as_array()
            .unwrap()
            .contains(&json!({"key": "group", "value": "GRP, source, ALT"}))
    );
    let (status, _, _) = call(&app, "GET", "/api/v1/processing/flows/nope", &[OWNER], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Read-only while the folder is the source.
    let body = one["flow"].clone();
    let (status, _, refused) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "singularr.flows_folder");

    // Its versions, its file form, the flow in Tdarr and its parity.
    let (status, _, versions) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc/versions",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(versions["versions"][0]["author"], "file:convert-hevc.toml");
    let (status, text, _) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc/export",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let exported = singularr_core::flow::Flow::from_toml(&text).unwrap();
    assert_eq!(serde_json::to_value(&exported).unwrap(), body);
    let (status, _, tdarr) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc/tdarr",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tdarr}");
    // Never applied, and no Tdarr to write to.
    assert_eq!(tdarr["state"], "missing");
    assert_eq!(
        (&tdarr["apply"]["enabled"], &tdarr["apply"]["reason"]),
        (&json!(false), &json!("Needs a Tdarr integration"))
    );
    assert_eq!(tdarr["apply"]["needed"], true);
    assert_eq!(tdarr["restore"]["enabled"], false);
    assert_eq!(tdarr["open"], Value::Null);
    assert_eq!(tdarr["written"]["flow"]["_id"], "singularr-convert-hevc");
    assert_eq!(
        tdarr["written"]["libraries"][1]["library"]["folder"],
        "/srv/lib/queue/convert-hevc"
    );
    assert_eq!(tdarr["live"]["flow"], Value::Null);
    assert_eq!(
        tdarr["live"]["libraries"][0]["id"],
        "singularr-convert-hevc-media"
    );
    assert_eq!(tdarr["read"], false);
    let (status, _, parity) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc/parity",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&parity["read"], &parity["differences"]),
        (&json!(false), &json!(0))
    );
    assert_eq!(parity["compared"], json!(flows::READS_WORKER_FLOWS));

    // Import: every file of the folder as its next version, and the saved flows the source.
    let (status, _, imported) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        &[OWNER],
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(
        imported["saved"],
        json!([{"key": "convert-hevc", "version": 2}, {"key": "shrink", "version": 2}])
    );
    assert_eq!(imported["source"]["kind"], "saved");
    assert_eq!(flows::origin(&state.settings), flows::Origin::Saved);

    // Now the owner saves: a new version.
    let mut edited = body.clone();
    edited["steps"][0]["quality"] = json!({"cq": 24});
    let (status, _, saved) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        Some(edited.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        (&saved["version"], &saved["source"]),
        (&json!(3), &json!("saved"))
    );
    assert_eq!(saved["editable"], true);
    // The same steps: the same hash, so the same graph in Tdarr.
    assert_eq!(saved["stepsHash"], hevc["stepsHash"]);

    // The checks at save: the address's key, the fields, the refusals.
    let mut other_key = edited.clone();
    other_key["key"] = json!("another");
    let (status, _, _) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        Some(other_key),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let mut scaled = edited.clone();
    scaled["steps"][0] = json!({"kind": "video", "codec": "copy", "scale": "1080p"});
    let (status, _, problem) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        Some(scaled),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    assert_eq!(problem["code"], "singularr.flow_refused");
    // Where it lies: the step and its field.
    assert_eq!(problem["spot"], json!({"step": 1, "field": "scale"}));
    // A field out of its range, in the column of the files it is for.
    let mut out_of_range = edited.clone();
    out_of_range["steps"][0]["by_kind"]["episode"]["by_height"]["1080p"]["quality"] =
        json!({"cq": 70});
    let (status, _, problem) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        Some(out_of_range),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert_eq!(problem["code"], "singularr.invalid_request");
    assert_eq!(
        problem["spot"],
        json!({"step": 1, "over": "episode 1080p", "field": "quality"})
    );
    assert!(
        problem["detail"]
            .as_str()
            .is_some_and(|d| d.contains("`cq` is 0 to 63")),
        "{problem}"
    );
    let mut unknown_root = edited.clone();
    unknown_root["roots"] = json!(["elsewhere"]);
    let (status, _, problem) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        Some(unknown_root),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert_eq!(problem["spot"], json!({"field": "roots"}));
    // A condition nested deeper than a flow's may is refused before the flow is read.
    let mut deep = edited.clone();
    let mut condition = json!({"group": ["GRP"]});
    for _ in 0..=singularr_core::flow::DEEPEST_CONDITION {
        condition = json!({ "not": condition });
    }
    deep["applies"] = json!({ "file": condition });
    let (status, _, problem) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        Some(deep),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");

    // Someone else than the owner changes nothing.
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let key = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "reader".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", key.secret);
    let (status, _, _) = call(
        &app,
        "PUT",
        "/api/v1/processing/flows/convert-hevc",
        &[("authorization", bearer.as_str())],
        Some(edited.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, read) = call(
        &app,
        "GET",
        "/api/v1/processing/flows",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // The parser's and the checks' text are the owner's alone.
    assert_eq!(read["source"]["problems"][0]["file"], "bad.toml");
    assert_eq!(read["source"]["problems"][0]["detail"], Value::Null);
    // The form is anyone's who reads.
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/schema",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A flow file imported: a flow of its own, at version 1.
    let strip = r#"
[flow]
key = "strip"
name = "Strip image subtitles"

[[step]]
kind = "subtitles"
drop_bitmap = true

[output]
to = "in_place"
"#;
    let (status, _, imported) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        &[OWNER],
        Some(json!({ "file": strip })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(imported["saved"], json!([{"key": "strip", "version": 1}]));
    // A key that names a route below the flows is no flow's.
    let (status, _, problem) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        &[OWNER],
        Some(json!({ "file": strip.replace("key = \"strip\"", "key = \"schema\"") })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert_eq!(problem["spot"], json!({"field": "key"}));
    // The controller's runs of the last 30 days, by flow: an import that saved 400 bytes and a
    // failure count; a run of 40 days ago and a bridge's run do not.
    for (id, state, days, controller) in [
        ("tdarr:r1", "imported", 1, true),
        ("tdarr:r2", "failed", 2, true),
        ("tdarr:r3", "imported", 40, true),
        ("hush:r4", "imported", 1, false),
    ] {
        sqlx::query(
            "INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, raw,
                                          source_size, output_size, controller, flow_key,
                                          flow_version, class)
             VALUES ($1, 'tdarr', $1, 'singularr-convert-hevc', $2,
                     now() - make_interval(days => $3), '{}', 1000, 600, $4,
                     CASE WHEN $4 THEN 'convert-hevc' END, CASE WHEN $4 THEN 1 END,
                     CASE WHEN $4 THEN 'hand' END)",
        )
        .bind(id)
        .bind(state)
        .bind(days)
        .bind(controller)
        .execute(&t.pool)
        .await
        .unwrap();
    }
    let (_, _, list) = call(&app, "GET", "/api/v1/processing/flows", &[OWNER], None).await;
    assert_eq!(list["flows"].as_array().unwrap().len(), 3);
    let hevc = list["flows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "convert-hevc")
        .cloned()
        .unwrap();
    assert_eq!(
        hevc["runs"],
        json!({"runs": 2, "savedBytes": 400, "failed": 1})
    );
    let (_, _, one) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(one["runs"], hevc["runs"]);
    let (_, _, versions) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc/versions",
        &[OWNER],
        None,
    )
    .await;
    let numbers: Vec<i64> = versions["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["version"].as_i64().unwrap())
        .collect();
    assert_eq!(numbers, vec![3, 2, 1]);
    // Two recorded at the start, two imported, one saved, one imported from a file.
    assert_eq!(saved_events(&t.pool).await.len(), 6);

    // The flows folder made the source again: each of its flows whose file differs from its
    // newest version is recorded at once. Shrink's file changed; Convert to HEVC's newest
    // version is the one saved here.
    std::fs::write(
        dir.join("shrink.toml"),
        SHRINK.replace("cq = 28", "cq = 29"),
    )
    .unwrap();
    let (status, _, switched) = call(
        &app,
        "PATCH",
        "/api/v1/settings",
        &[OWNER],
        Some(json!({"values": {"system.flowsSource": "file"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(flows::origin(&state.settings), flows::Origin::File);
    let (_, _, versions) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/shrink/versions",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(versions["versions"][0]["version"], 3);
    assert_eq!(versions["versions"][0]["author"], "file:shrink.toml");
    let (_, _, list) = call(&app, "GET", "/api/v1/processing/flows", &[OWNER], None).await;
    let shrink = list["flows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "shrink")
        .cloned()
        .unwrap();
    assert_eq!(shrink["version"], 3);
    assert_eq!(saved_events(&t.pool).await.len(), 8);

    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}

/// A folder can be registered after a flow was written. Use its current
/// kind for the worker preview, a whole folder import and edits to a saved flow.
#[tokio::test]
async fn folder_libraries_cannot_hand_outputs_to_a_manager() {
    let Some(t) = TestDb::new("flow_folder_output").await else {
        return;
    };
    let dir = flows_folder("folder-output");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let state = state(&t.pool, Journal::new(), &[("SINGULARR_FLOWS", path)]);
    let app = routes::router(state.clone());
    let targeted = CONVERT.replace(
        "applies = { file",
        "applies = { libraries = [\"recordings\"], file",
    );
    std::fs::write(dir.join("convert-hevc.toml"), &targeted).unwrap();
    let folder = flows::read_folder(path);
    assert_eq!(folder.flows.len(), 2);
    flows::record_pinned(&t.pool, &state.journal, &folder)
        .await
        .unwrap();
    let flow_url = "/api/v1/processing/flows/convert-hevc";
    let preview = format!("{flow_url}/tdarr");
    let import = "/api/v1/processing/flows/import";
    let (status, _, before) = call(&app, "GET", &preview, &[OWNER], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!before["written"].is_null(), "{before}");
    let definition = json!({
        "kind":"video","choices":{"displayName":"Recordings","mode":"catalog","visible":true},
        "destinations":[{"root":"/media/videos","relative":"Recordings"}]
    });
    sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('recordings','recordings',$1)")
        .bind(&definition).execute(&t.pool).await.unwrap();
    let (status, _, after) = call(&app, "GET", &preview, &[OWNER], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        after["written"].is_null(),
        "A folder still has a manager handoff"
    );
    assert!(
        after["writtenError"]
            .as_str()
            .unwrap()
            .contains("folder library")
    );
    let refused = |status, problem: &Value| {
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "singularr.flow_refused");
        assert_eq!(problem["spot"], json!({"field":"output.to"}));
    };
    let (status, _, problem) = call(&app, "POST", import, &[OWNER], Some(json!({}))).await;
    refused(status, &problem);
    assert_eq!(flows::origin(&state.settings), flows::Origin::File);
    assert_eq!(saved_events(&t.pool).await.len(), 2);
    std::fs::write(dir.join("convert-hevc.toml"), CONVERT).unwrap();
    let (status, _, ok) = call(&app, "POST", import, &[OWNER], Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{ok}");
    let (status, _, problem) = call(
        &app,
        "POST",
        import,
        &[OWNER],
        Some(json!({"file":targeted})),
    )
    .await;
    refused(status, &problem);
    let mut body =
        serde_json::to_value(singularr_core::flow::Flow::from_toml(&targeted).unwrap()).unwrap();
    let (status, _, problem) = call(&app, "PUT", flow_url, &[OWNER], Some(body.clone())).await;
    refused(status, &problem);
    assert_eq!(saved_events(&t.pool).await.len(), 4);
    // Runtime selection ignores ASCII case. A different spelling cannot
    // turn a plain folder into a managed destination.
    body["applies"]["libraries"] = json!(["RECORDINGS"]);
    let (status, _, problem) = call(&app, "PUT", flow_url, &[OWNER], Some(body.clone())).await;
    refused(status, &problem);
    assert_eq!(saved_events(&t.pool).await.len(), 4);
    body["output"]["to"] = json!("in_place");
    let (status, _, saved) = call(&app, "PUT", flow_url, &[OWNER], Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["version"], 3);
    std::fs::remove_dir_all(&dir).unwrap();
    t.drop_db().await;
}

/// A version saved in the probe's words of an earlier release (`clean`, `grainy`,
/// `grainy_when`) is answered in today's (`under`, `over`, `over_when`): two versions of the
/// same settings compare as the same. A version the model does not read is answered as stored.
#[tokio::test]
async fn each_version_is_answered_in_the_words_of_the_model() {
    let Some(t) = TestDb::new("flows_versions").await else {
        return;
    };
    let journal = Journal::new();
    let state = state(&t.pool, journal.clone(), &[]);
    let author = "user:owner@example.com";
    let old = json!({"key": "master", "name": "Master",
        "steps": [{"kind": "choose_by_probe", "probe": {"codec": "hevc", "quality": {"cq": 20}},
                   "threshold_kbps": 10000, "grainy_when": {"file": {"name": "grain"}},
                   "clean": {"codec": "hevc", "quality": {"qp": 20}},
                   "grainy": {"codec": "hevc", "quality": {"qp": 22}}},
                  {"kind": "verify", "health": "quick"}],
        "output": {"group": ["GRP"], "to": "manager"}});
    let flow = singularr_core::flow::Flow::from_json(old.clone()).expect("the old words read");
    let unread = json!({"key": "master", "name": "Master", "steps": [{"kind": "unknown"}]});
    // Version 1 as an earlier release stored it, version 2 the same settings saved today,
    // version 3 a body no release reads.
    let mut conn = t.pool.acquire().await.unwrap();
    singularr::processing::store::save_flow(
        &mut conn,
        "master",
        "Master",
        &old,
        &flow.steps_hash(),
        "saved",
        author,
    )
    .await
    .unwrap();
    drop(conn);
    flows::save(&t.pool, &journal, &flow, "saved", author)
        .await
        .unwrap();
    let mut conn = t.pool.acquire().await.unwrap();
    singularr::processing::store::save_flow(
        &mut conn, "master", "Master", &unread, "00000000", "saved", author,
    )
    .await
    .unwrap();
    drop(conn);

    let app = routes::router(state);
    let (status, _, versions) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/master/versions",
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{versions}");
    let all = versions["versions"].as_array().unwrap();
    let numbers: Vec<i64> = all.iter().map(|v| v["version"].as_i64().unwrap()).collect();
    assert_eq!(numbers, [3, 2, 1]);
    // Versions 1 and 2 hold the same settings: the same answer, in today's words.
    assert_eq!(all[2]["flow"], all[1]["flow"], "{versions}");
    let probe = &all[2]["flow"]["steps"][0];
    for word in ["under", "over", "over_when"] {
        assert!(probe.get(word).is_some(), "{word}: {probe}");
    }
    for word in ["clean", "grainy", "grainy_when"] {
        assert!(probe.get(word).is_none(), "{word}: {probe}");
    }
    // The body the model does not read, as stored.
    assert_eq!(all[0]["flow"], unread);
    t.drop_db().await;
}
