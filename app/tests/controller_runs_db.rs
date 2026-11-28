//! Database-backed tests of the processing controller's runs (part P4): a plan, a run started
//! from Process, staged into its run folder (run.json schema 2, the link), handed to a fake Tdarr
//! that keeps its records, followed through Tdarr's record, the worker on it and the evidence the
//! test plays into the run folder in the toolkit's shapes (contract 2, T1), to its hand-back; a
//! failure in Tdarr, its retry, a cancel that closes and removes the run folder, a run lost by
//! Tdarr; a source an open run holds; `enqueue` read-only stopping a run at staged.
//!
//! Like `controller_db.rs`, they run only when `SINGULARR_TEST_DATABASE_URL` names a server the
//! tests may create databases on, and need ffmpeg and ffprobe at /usr/local/bin (the check stage
//! has them); otherwise they say so and pass. Each test makes a database of its own and a folder
//! of its own in the system's temporary folder. No test talks to a real integration.
#![cfg(feature = "ssr")]

use axum::body::Body as HttpBody;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::core::config::Config;
use singularr::core::journal::Journal;
use singularr::core::outbound::{
    Access, Allowlist, Body, Method, OutRequest, OutResponse, Outbound, Transport,
};
use singularr::core::{db, outbox, runtime};
use singularr::engines::service::EngineSet;
use singularr::homemovies::service::HomeMovies;
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::policy::{ActivePolicy, PolicyCell};
use singularr::processing::runs::{self, RunsDeps};
use singularr::processing::{flows, store};
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

struct TestDb {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDb {
    async fn new(test: &str) -> Option<TestDb> {
        let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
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
const ACTOR: &str = "user:owner@example.com";
const TDARR: &str = "http://10.0.0.60:8266";
const FILES: &str = "FileJSONDB";
const FFMPEG: &str = "/usr/local/bin/ffmpeg";
const FFPROBE: &str = "/usr/local/bin/ffprobe";
const NAME: &str = "Film (2001) [Bluray-1080p][DTS 5.1][x264]-GRP.mkv";

/// A Tdarr that keeps what it is sent (cruddb's documents, scan-files' records) and answers the
/// nodes and the reports the test sets.
#[derive(Default)]
struct FakeTdarr {
    docs: Mutex<BTreeMap<(String, String), Value>>,
    calls: Mutex<Vec<(String, Value)>>,
    nodes: Mutex<Value>,
    reports: Mutex<Value>,
}

fn ok(body: impl Into<String>) -> Result<OutResponse, String> {
    Ok(OutResponse {
        status: 200,
        headers: Vec::new(),
        body: body.into().into_bytes(),
    })
}

impl FakeTdarr {
    /// Tdarr's record of a file: its words and its footprint.
    fn record(&self, path: &str, library: &str, words: &str, footprint: Option<&str>) {
        self.docs.lock().unwrap().insert(
            (FILES.to_string(), path.to_string()),
            json!({"_id": path, "DB": library, "TranscodeDecisionMaker": words, "footprintId": footprint}),
        );
    }

    fn forget(&self, path: &str) {
        self.docs
            .lock()
            .unwrap()
            .remove(&(FILES.to_string(), path.to_string()));
    }

    fn has_record(&self, path: &str) -> bool {
        self.docs
            .lock()
            .unwrap()
            .contains_key(&(FILES.to_string(), path.to_string()))
    }

    /// A node with one worker on a file, or none.
    fn worker(&self, on: Option<(&str, &str)>) {
        let workers = match on {
            Some((file, footprint)) => json!({"w1": {"_id": "w1", "file": file,
                "workerType": "transcodegpu", "percentage": 40, "job": {"footprintId": footprint}}}),
            None => json!({}),
        };
        *self.nodes.lock().unwrap() = json!({"n1": {"_id": "n1", "nodeName": "Node-1",
            "workerLimits": {"transcodegpu": 1}, "workers": workers}});
    }

    fn paths(&self, mode: &str) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(path, body)| {
                let data = &body["data"];
                if path.ends_with("/scan-files") && mode == "scan" {
                    return data["scanConfig"]["arrayOrPath"][0]
                        .as_str()
                        .map(str::to_string);
                }
                (data["mode"].as_str() == Some(mode) && data["collection"] == FILES)
                    .then(|| data["docID"].as_str().unwrap_or_default().to_string())
            })
            .collect()
    }
}

#[async_trait::async_trait]
impl Transport for FakeTdarr {
    async fn send(&self, url: reqwest::Url, req: &OutRequest) -> Result<OutResponse, String> {
        let path = url.path().to_string();
        if req.method == Method::Get {
            return match path.as_str() {
                "/api/v2/status" => ok(json!({"status": "good", "version": "3.10.00"}).to_string()),
                "/api/v2/get-nodes" => ok(self.nodes.lock().unwrap().to_string()),
                _ => Err(format!("no answer for GET {path}")),
            };
        }
        let body: Value = match &req.body {
            Body::Json(text) => serde_json::from_str(text).map_err(|e| e.to_string())?,
            _ => Value::Null,
        };
        self.calls
            .lock()
            .unwrap()
            .push((path.clone(), body.clone()));
        let data = &body["data"];
        match path.as_str() {
            "/api/v2/cruddb" => {
                let collection = data["collection"].as_str().unwrap_or_default().to_string();
                let id = data["docID"].as_str().unwrap_or_default().to_string();
                let mut docs = self.docs.lock().unwrap();
                match data["mode"].as_str().unwrap_or_default() {
                    "getAll" if collection == "StatisticsJSONDB" => {
                        ok(json!([{"totalFileCount": 0}]).to_string())
                    }
                    "getAll" => ok(Value::Array(
                        docs.iter()
                            .filter(|((c, _), _)| *c == collection)
                            .map(|(_, d)| d.clone())
                            .collect(),
                    )
                    .to_string()),
                    "getById" => ok(docs
                        .get(&(collection, id))
                        .map(Value::to_string)
                        .unwrap_or_default()),
                    "insert" => {
                        docs.insert((collection, id), data["obj"].clone());
                        ok("\"OK\"")
                    }
                    "update" => {
                        if let (Some(doc), Some(obj)) =
                            (docs.get_mut(&(collection, id)), data["obj"].as_object())
                        {
                            for (k, v) in obj {
                                doc[k.as_str()] = v.clone();
                            }
                        }
                        ok("\"OK\"")
                    }
                    "removeOne" => {
                        docs.remove(&(collection, id));
                        ok("\"OK\"")
                    }
                    other => Err(format!("no answer for cruddb {other}")),
                }
            }
            "/api/v2/scan-files" => {
                let config = &data["scanConfig"];
                let library = config["dbID"].as_str().unwrap_or_default().to_string();
                for p in config["arrayOrPath"].as_array().into_iter().flatten() {
                    self.record(p.as_str().unwrap_or_default(), &library, "Queued", None);
                }
                ok("\"OK\"")
            }
            "/api/v2/list-footprintId-reports" => ok(self.reports.lock().unwrap().to_string()),
            "/api/v2/cancel-worker-item" => ok("\"OK\""),
            "/api/v2/client/status-tables" => ok(json!({"array": [], "totalCount": 0}).to_string()),
            _ => Err(format!("no answer for POST {path}")),
        }
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// The test's own folders: the library with the movie's folder, the queue root, the flows folder.
struct Place {
    top: PathBuf,
}

impl Place {
    fn new(test: &str) -> Place {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let top = std::env::temp_dir().join(format!("singularr-runs-{test}-{nanos:x}"));
        for d in ["media/movies/Film (2001)", "media/hush/queue", "flows"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        Place { top }
    }

    fn at(&self, rel: &str) -> String {
        self.top.join(rel).to_string_lossy().into_owned()
    }

    fn movie_folder(&self) -> String {
        self.at("media/movies/Film (2001)")
    }

    fn source(&self) -> String {
        format!("{}/{NAME}", self.movie_folder())
    }

    fn queue(&self) -> String {
        self.at("media/hush/queue")
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// A second of picture and sound under the library's name, made with ffmpeg's test sources.
fn make_movie(path: &str) -> bool {
    if !Path::new(FFMPEG).is_file() || !Path::new(FFPROBE).is_file() {
        assert!(
            std::env::var("SINGULARR_TEST_MEDIA").as_deref() != Ok("required"),
            "{FFMPEG} and {FFPROBE} must be there (SINGULARR_TEST_MEDIA=required)"
        );
        eprintln!("skipped: no {FFMPEG} or {FFPROBE}");
        return false;
    }
    let made = std::process::Command::new(FFMPEG)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=25:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=48000:duration=1",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "ffv1",
            "-c:a",
            "flac",
            "-metadata:s:a:0",
            "language=eng",
            "-t",
            "1",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg runs");
    assert!(made.success(), "ffmpeg made the test file");
    true
}

const FLOW: &str = r#"
[flow]
key = "convert-hevc"
name = "Convert to HEVC"
applies = { file = { not = { video_codec = ["H265"] } } }

[[step]]
kind = "check"
when = { dolby_vision_profile = [5] }
then = "stop"
reason = "Dolby Vision profile 5"

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }

[[step]]
kind = "audio"
codec = "opus"

[[step]]
kind = "verify"
health = "quick"

[output]
to = "manager"
import_mode = "copy"
"#;

fn write_flows(place: &Place) {
    let dir = place.top.join("flows");
    std::fs::write(dir.join("convert-hevc.toml"), FLOW).unwrap();
    std::fs::write(
        dir.join("_controller.toml"),
        format!(
            "launcher = \"/toolkit/run\"\nlibrary_template = \"_library.json\"\n\n[[root]]\nid = \"plex\"\npath = \"{}\"\ncache = \"{}\"\n",
            place.queue(),
            place.at("media/transcode")
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("_library.json"),
        json!({"containerFilter": "mkv,mp4", "decisionMaker": {"settingsFlows": true}, "priority": 3})
            .to_string(),
    )
    .unwrap();
}

fn state(pool: &PgPool, journal: Journal, fake: &Arc<FakeTdarr>, flows: &str) -> AppState {
    let flows: &'static str = Box::leak(flows.to_string().into_boxed_str());
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
        ("TDARR_URL", TDARR),
        ("RADARR_URL", "http://10.0.0.61:7878"),
        ("RADARR_API_KEY", "k"),
        ("SINGULARR_FLOWS", flows),
    ]);
    let config = Config::from(&env).unwrap();
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration("tdarr", TDARR, singularr::engines::tdarr::calls())
        .unwrap();
    let out = Outbound::with_transport(allow, fake.clone());
    let settings = Arc::new(Settings::new(&config, &env, None));
    AppState::new(Inner {
        engines: Arc::new(EngineSet::from_config(&config, &out)),
        metadata: Arc::new(ProviderSet::from_config(&config, &out).with_locale(settings.locale())),
        owners: singularr::core::identity::Allowlist::parse(&config.bootstrap.owner_emails),
        requests: Arc::new(Requests::new(&config.request_rules)),
        music: Arc::new(MusicLibrary::new(&config.music.root)),
        home_movies: Arc::new(HomeMovies::new(&config.home_movies.root)),
        settings,
        pages: Default::default(),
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

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(OWNER.0, OWNER.1);
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            HttpBody::from(b.to_string())
        }
        None => HttpBody::empty(),
    };
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn acts_runtime(st: &AppState) -> runtime::Running {
    let own = PgPoolOptions::new()
        .max_connections(8)
        .connect_lazy_with(st.pool.connect_options().as_ref().clone());
    let acts = Arc::new(st.outbox());
    runtime::Runtime::new(
        own,
        runtime::Timing {
            tick: Duration::from_millis(100),
            poll: Duration::from_millis(200),
            reap: Duration::from_millis(200),
            lease: Duration::from_secs(5),
            grace: Duration::from_secs(1),
        },
    )
    .handle(outbox::SEND_KIND, Arc::new(outbox::SendJob(acts.clone())))
    .handle(outbox::CONFIRM_KIND, Arc::new(outbox::ConfirmJob(acts)))
    .workers(outbox::QUEUE, outbox::WORKERS)
    .workers(outbox::READ_QUEUE, outbox::READ_WORKERS)
    .per_integration(outbox::QUEUE, outbox::PER_INTEGRATION)
    .per_integration(outbox::READ_QUEUE, outbox::PER_INTEGRATION)
    .start()
}

/// The movie in the catalog: its library, its title, Radarr's record of it and its file.
async fn catalog(pool: &PgPool, place: &Place) {
    sqlx::query(
        "INSERT INTO libraries (id, name) VALUES ('radarr', 'Movies') ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year, original_language)
         VALUES ('movie:603', 'movie', 603, 'Film', 'film', 2001, 'English') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, path)
         VALUES ('radarr', 123, $1, 'radarr', $2)",
    )
    .bind(title)
    .bind(place.movie_folder())
    .execute(pool)
    .await
    .unwrap();
    let held = serde_json::to_value(singularr_core::release::parse(NAME)).unwrap();
    let size = std::fs::metadata(place.source()).unwrap().len() as i64;
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held, size_bytes)
         VALUES ($1, 'radarr', 'radarr', 123, 456, $2, $2, 'file', $3, $3, $4)",
    )
    .bind(title)
    .bind(NAME)
    .bind(&held)
    .bind(size)
    .execute(pool)
    .await
    .unwrap();
}

async fn wait_for(pool: &PgPool, id: &str, state: &str) -> singularr::processing::model::Run {
    for _ in 0..150 {
        let run = store::one(pool, id).await.unwrap().unwrap();
        if run.state == state {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let run = store::one(pool, id).await.unwrap().unwrap();
    panic!("{id} is {} ({:?}), not {state}", run.state, run.detail);
}

/// Evidence of one step in the toolkit's shape.
fn evidence(folder: &str, index: usize, kind: &str, ok: bool) {
    let dir = Path::new(folder).join("steps");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{index}-{kind}.json")),
        json!({"index": index, "kind": kind, "started": "2026-11-28T12:00:00Z",
               "ended": "2026-11-28T12:01:00Z", "ok": ok, "skipped": false, "settings": {},
               "measured": {"product": {"kind": kind}}, "notes": [], "inputs": [], "outputs": [],
               "reason": if ok { Value::Null } else { json!("the encode failed") },
               "toolkit": "2026.11.28-376470c", "node": "Tdarr-Node-5090"})
        .to_string(),
    )
    .unwrap();
}

fn result(folder: &str, ok: bool, step: Option<usize>) {
    let output = format!("{folder}/work/Film (2001).mkv");
    std::fs::write(
        Path::new(folder).join("result.json"),
        if ok {
            json!({"ok": true, "not_needed": false, "reason": null,
                   "output": {"path": output, "size": 1234, "streams": []},
                   "toolkit": "2026.11.28-376470c", "node": "Tdarr-Node-5090", "ended": "2026-11-28T12:05:00Z"})
        } else {
            json!({"ok": false, "not_needed": false, "reason": "step 1 (video): the encode failed",
                   "output": null, "step": step, "toolkit": "2026.11.28-376470c",
                   "node": "Tdarr-Node-5090", "ended": "2026-11-28T12:05:00Z"})
        }
        .to_string(),
    )
    .unwrap();
}

/// A Convert to HEVC run from Process to its hand-back, every step's evidence on its page; a
/// failure in Tdarr and its retry; a cancel that closes the run and removes its folder.
#[tokio::test]
async fn a_run_goes_from_process_to_its_hand_back_with_every_step_s_evidence() {
    let Some(t) = TestDb::new("controller_runs").await else {
        return;
    };
    let place = Place::new("process");
    if !make_movie(&place.source()) {
        t.drop_db().await;
        return;
    }
    write_flows(&place);
    catalog(&t.pool, &place).await;
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
    // The pinned flow recorded, as a start records it.
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(&place.at("flows")))
        .await
        .unwrap();
    let app = routes::router(st.clone());
    st.engines
        .access
        .set(&st.pool, &st.journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
    let acts = acts_runtime(&st);

    // Before Apply: the plan says so, and nothing starts.
    let ask = json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc"});
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (plan["canRun"].clone(), plan["why"].clone()),
        (json!(false), json!("Needs Apply"))
    );
    let (status, applied) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");

    // The plan: the probe's facts, the check's verdict with the file's value, the steps resolved.
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["canRun"], json!(true), "{plan}");
    assert!(plan["probed"].as_bool().unwrap());
    assert_eq!(
        (
            plan["facts"]["width"].clone(),
            plan["facts"]["height"].clone()
        ),
        (json!(320), json!(240))
    );
    assert_eq!(plan["root"], json!("plex"));
    assert_eq!(plan["library"], json!("singularr-convert-hevc-plex"));
    let steps = plan["plan"]["steps"].as_array().unwrap();
    let kinds: Vec<&str> = steps.iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["check", "video", "audio", "join", "verify", "result"]
    );
    assert_eq!(
        steps[0]["verdict"],
        json!({"outcome": "pass", "value": "no Dolby Vision"})
    );
    assert_eq!(plan["title"]["manager"]["movie"], json!(123));

    // Process: the run is queued in the hand class.
    let mut start = ask.clone();
    start["service"] = json!("tdarr");
    let (status, started) =
        call(&app, "POST", "/api/v1/processing/runs", Some(start.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    assert_eq!(started["run"]["state"], json!("queued"));
    assert_eq!(started["run"]["class"], json!("hand"));
    // A source an open run holds is refused.
    let (status, again) = call(&app, "POST", "/api/v1/processing/runs", Some(start.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(again["code"], json!("singularr.already_staged"));

    // The pass stages it: run.json first, then the link, then the enqueue act.
    let deps = RunsDeps {
        pool: st.pool.clone(),
        journal: st.journal.clone(),
        engines: st.engines.clone(),
        settings: st.settings.clone(),
        flows: Some(place.at("flows")),
        sync: true,
    };
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    let done = runs::pass(&deps, &tdarr).await.unwrap();
    assert_eq!((done.staged, done.handed), (1, 1));
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    let folder = run.run_folder.clone().unwrap();
    let queue_path = run.queue_path.clone().unwrap();
    assert!(folder.starts_with(&format!("{}/convert-hevc/", place.queue())));
    assert_eq!(queue_path, format!("{folder}/{NAME}"));
    let link = std::fs::read_link(&queue_path).unwrap();
    assert_eq!(link.to_string_lossy(), place.source());
    let doc: Value =
        serde_json::from_slice(&std::fs::read(format!("{folder}/run.json")).unwrap()).unwrap();
    assert_eq!(doc["schema"], json!(2));
    assert_eq!(doc["writer"], json!("singularr"));
    assert_eq!(doc["run"], json!(run.job_id));
    assert_eq!(doc["file"], json!(NAME));
    assert_eq!(doc["trigger"], json!("hand"));
    // The frame the plan built: the class's role, the source as a read of it found it, the title's
    // original language in ISO 639-2.
    assert_eq!(doc["requested_by"], json!("owner"));
    assert_eq!(
        doc["source"]["size"],
        json!(std::fs::metadata(place.source()).unwrap().len())
    );
    assert_eq!(doc["title"], json!({"original_language": "eng"}));
    assert_eq!(doc["flow"]["key"], json!("convert-hevc"));
    assert_eq!(doc["source"]["path"], json!(place.source()));
    assert_eq!(doc["source"]["root"], json!("plex"));
    assert!(
        doc["source"]["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(
        doc["manager"],
        json!({"integration": "radarr", "type": "radarr", "movie": 123, "file": 456})
    );
    assert_eq!(doc["steps"].as_array().unwrap().len(), 6);
    assert_eq!(doc["output"]["to"], json!("manager"));
    assert_eq!(doc["output"]["import_mode"], json!("copy"));

    // The enqueue act hands it over: Tdarr's record of the queue path confirms it.
    let run = wait_for(&st.pool, &id, "waiting").await;
    assert!(run.handed_at.is_some());
    assert_eq!(fake.paths("scan"), std::slice::from_ref(&queue_path));

    // A worker on it: working, and the step after the newest evidence is working.
    fake.record(
        &queue_path,
        "singularr-convert-hevc-plex",
        "Queued",
        Some("F1"),
    );
    fake.worker(Some(("/cache/work-1/Film.mkv", "F1")));
    *fake.reports.lock().unwrap() = json!(["F1()2.58.02()transcode()JOB1()1700000000000.txt"]);
    evidence(&folder, 0, "check", true);
    runs::pass(&deps, &tdarr).await.unwrap();
    assert_eq!(
        store::one(&st.pool, &id).await.unwrap().unwrap().state,
        "working"
    );
    let steps = store::steps_of(&st.pool, &id).await.unwrap();
    assert_eq!(
        (steps[0].state.as_str(), steps[1].state.as_str()),
        ("done", "working")
    );
    assert_eq!(steps[0].tdarr_job.as_deref(), Some("JOB1"));

    // Every step's evidence and an ok result, Tdarr reads it not required: handing back.
    for (i, kind) in ["video", "audio", "join", "verify", "result"]
        .iter()
        .enumerate()
    {
        evidence(&folder, i + 1, kind, true);
    }
    result(&folder, true, None);
    fake.record(
        &queue_path,
        "singularr-convert-hevc-plex",
        "Not required",
        Some("F1"),
    );
    fake.worker(None);
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "handing_back");
    assert_eq!(run.output_size, Some(1234));
    let (status, detail) = call(&app, "GET", &format!("/api/v1/processing/runs/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let shown = detail["controller"]["steps"].as_array().unwrap();
    assert_eq!(shown.len(), 6);
    assert!(
        shown
            .iter()
            .all(|s| s["state"] == "done" && s["evidence"]["ok"] == json!(true)),
        "{detail}"
    );
    assert_eq!(
        detail["controller"]["plan"]["steps"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert!(detail["controller"]["plan"].get("frame").is_none());
    assert_eq!(detail["controller"]["result"]["ok"], json!(true));
    assert_eq!(detail["controller"]["canCancel"], json!(true));

    // Until part P5 hands it back, a run handing back can be canceled: its folder and Tdarr's
    // record go with its close.
    let (status, canceled) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{canceled}");
    assert_eq!(canceled["state"], json!("cancelled"));
    assert!(!Path::new(&folder).exists(), "the run folder is removed");
    for _ in 0..100 {
        if !fake.has_record(&queue_path) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!fake.has_record(&queue_path), "Tdarr's record is removed");
    let (_, closed) = call(&app, "GET", &format!("/api/v1/processing/runs/{id}"), None).await;
    assert_eq!(closed["controller"]["run"]["folderRemoved"], json!(true));

    acts.stop().await;
    t.drop_db().await;
}

/// A failure in Tdarr fails the run with its step and keeps its folder; Retry removes Tdarr's
/// record and hands it over again; Cancel closes a run with no worker and removes its folder; a
/// run Tdarr lost fails as lost; with `enqueue` read-only a run stops at staged with why.
#[tokio::test]
async fn a_failed_run_is_retried_a_cancelled_one_leaves_and_a_lost_one_fails() {
    let Some(t) = TestDb::new("controller_retry").await else {
        return;
    };
    let place = Place::new("retry");
    if !make_movie(&place.source()) {
        t.drop_db().await;
        return;
    }
    write_flows(&place);
    catalog(&t.pool, &place).await;
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
    // The pinned flow recorded, as a start records it.
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(&place.at("flows")))
        .await
        .unwrap();
    let app = routes::router(st.clone());
    st.engines
        .access
        .set(&st.pool, &st.journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
    let acts = acts_runtime(&st);
    let (status, applied) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    let start =
        json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc", "service": "tdarr"});
    let deps = RunsDeps {
        pool: st.pool.clone(),
        journal: st.journal.clone(),
        engines: st.engines.clone(),
        settings: st.settings.clone(),
        flows: Some(place.at("flows")),
        sync: true,
    };
    let tdarr = st.engines.processor("tdarr").unwrap().clone();

    // With enqueue read-only the run stops at staged, with why.
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "tdarr",
            &[("enqueue".to_string(), Access::Read)],
        )
        .await
        .unwrap();
    let (status, started) =
        call(&app, "POST", "/api/v1/processing/runs", Some(start.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.detail.as_deref()),
        ("staged", Some(runs::NEEDS_ENQUEUE))
    );
    assert!(fake.paths("scan").is_empty(), "nothing went to Tdarr");
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "tdarr",
            &[("enqueue".to_string(), Access::Act)],
        )
        .await
        .unwrap();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = wait_for(&st.pool, &id, "waiting").await;
    assert_eq!(run.detail, None);
    let folder = run.run_folder.clone().unwrap();
    let queue_path = run.queue_path.clone().unwrap();

    // Tdarr's error with the toolkit's failure: failed at its step, the folder kept.
    evidence(&folder, 0, "check", true);
    evidence(&folder, 1, "video", false);
    result(&folder, false, Some(1));
    fake.record(
        &queue_path,
        "singularr-convert-hevc-plex",
        "Transcode error",
        None,
    );
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.failed_step, run.failure.as_deref()),
        ("failed", Some(1), Some("step"))
    );
    assert_eq!(
        run.detail.as_deref(),
        Some("step 1 (video): the encode failed")
    );
    assert!(
        Path::new(&folder).join("run.json").is_file(),
        "kept for a retry"
    );

    // Retry: the record goes, then the run is handed over again; the steps done stay done.
    let (status, retried) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/retry"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    // It waits in the queue for its class, like any run; once admitted its record goes first.
    assert_eq!(retried["state"], json!("queued"));
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = wait_for(&st.pool, &id, "waiting").await;
    assert!(
        fake.paths("removeOne").contains(&queue_path),
        "the record was removed first"
    );
    assert_eq!(fake.paths("scan").len(), 2);
    assert_eq!(run.failure, None);
    let steps = store::steps_of(&st.pool, &id).await.unwrap();
    assert_eq!(steps[0].state, "done");

    // Cancel with no worker on it: cancelled, its folder gone, Tdarr's record removed.
    let (status, cancelled) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["state"], json!("cancelled"));
    assert!(!Path::new(&folder).exists(), "the run folder is removed");
    for _ in 0..100 {
        if !fake.has_record(&queue_path) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!fake.has_record(&queue_path), "Tdarr's record is removed");
    assert!(
        Path::new(&place.source()).is_file(),
        "the library file stays"
    );
    let (status, _) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A new run of the same file, lost by Tdarr: no record and no worker past the stuck setting.
    let (status, started) =
        call(&app, "POST", "/api/v1/processing/runs", Some(start.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let lost = started["run"]["id"].as_str().unwrap().to_string();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = wait_for(&st.pool, &lost, "waiting").await;
    fake.forget(run.queue_path.as_deref().unwrap());
    sqlx::query(
        "UPDATE processing_runs SET seen_in_tdarr_at = now() - interval '7 hours',
                handed_at = now() - interval '7 hours' WHERE id = $1",
    )
    .bind(&lost)
    .execute(&st.pool)
    .await
    .unwrap();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &lost).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.failure.as_deref()),
        ("failed", Some("lost"))
    );
    // Its retry no longer offered, the sweep closes it; a place it left half done keeps the
    // folder, for a person to look at.
    let lost_folder = run.run_folder.clone().unwrap();
    std::fs::write(
        Path::new(&lost_folder).join("place.moves.json"),
        json!({"to": "in_place"}).to_string(),
    )
    .unwrap();
    sqlx::query(
        "UPDATE processing_runs SET finished_at = now() - interval '8 days',
                updated_at = now() - interval '1 day' WHERE id = $1",
    )
    .bind(&lost)
    .execute(&st.pool)
    .await
    .unwrap();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &lost).await.unwrap().unwrap();
    assert_eq!(
        (run.failure.as_deref(), run.detail.as_deref()),
        (Some("place"), Some("Place not finished"))
    );
    assert!(
        Path::new(&lost_folder).join("run.json").is_file(),
        "the folder is kept"
    );

    // A source the bridge holds open is refused too.
    sqlx::query(
        "INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, source_path, raw)
         VALUES ('hush:j1', 'hush', 'j1', 'hevc', 'staged', now(), $1, '{}')",
    )
    .bind(place.source())
    .execute(&st.pool)
    .await
    .unwrap();
    let (status, held) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{held}");
    assert_eq!(held["run"], json!("hush:j1"));

    // The queue: by class, with its limits.
    let (status, queue) = call(&app, "GET", "/api/v1/processing/queue", None).await;
    assert_eq!(status, StatusCode::OK, "{queue}");
    assert_eq!(queue["classes"][0]["class"], json!("hand"));
    assert_eq!(queue["classes"][0]["limit"], json!(2));
    let (status, paused) = call(
        &app,
        "PATCH",
        "/api/v1/processing/queue",
        Some(json!({"paused": {"hand": true}, "limits": {"rule": 4}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["classes"][0]["paused"], json!(true));
    assert_eq!(paused["classes"][1]["limit"], json!(4));

    acts.stop().await;
    t.drop_db().await;
}
