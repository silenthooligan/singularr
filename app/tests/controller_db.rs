//! Database-backed tests of the processing controller in Tdarr (part P3): the controller's acts
//! against a fake Tdarr that keeps what it is sent (`cruddb` getAll, getById, insert, update and
//! removeOne, `scan-files`), their refusals (an id not Singularr's, a path outside a library's
//! folder as Tdarr holds it or as it was written, a file Tdarr holds a record of, a removal while
//! a run is open, a flow a library still runs), Apply with its read back and its row, Degraded
//! after a change in Tdarr, Restore and the replace that follows an update Tdarr merges, a failed
//! apply on the card and in the setup pass, a flow deleted, and the worker's own acts held off
//! Singularr's libraries and flows.
//!
//! Like `db.rs`, they run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may
//! create databases on, and say so and pass otherwise. Each test makes a database of its own and
//! drops it afterwards, and a flows folder of its own in the system's temporary folder. No test
//! talks to a real integration.
#![cfg(feature = "ssr")]

use axum::body::Body as HttpBody;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::core::config::Config;
use singularr::core::journal::Journal;
use singularr::core::model::{EventQuery, Paging};
use singularr::core::outbound::{
    Access, Allowlist, Body, Method, OutRequest, OutResponse, Outbound, Transport,
};
use singularr::core::outbox::{self, NewAct};
use singularr::core::{db, runtime, store as core_store};
use singularr::engines::service::EngineSet;
use singularr::homemovies::service::HomeMovies;
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::policy::{ActivePolicy, PolicyCell};
use singularr::processing::controller_acts::{self as acts, new};
use singularr::processing::{controller, flows, store};
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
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
const ACTOR: &str = "user:owner@example.com";
/// Where the fake Tdarr answers: its server port.
const TDARR: &str = "http://10.0.0.60:8266";
const FLOWS: &str = "FlowsJSONDB";
const LIBRARIES: &str = "LibrarySettingsJSONDB";
const FILES: &str = "FileJSONDB";

/// A Tdarr that keeps the documents it is sent, as its record store does: `insert` adds one,
/// `update` sets the members it is given and keeps the others (an id it holds nothing of stays
/// nothing), `removeOne` takes one away, `getById` answers one or an empty body. `scan-files` in
/// `scanFolderWatcher` mode records each file in the library it names.
#[derive(Default)]
struct FakeTdarr {
    docs: Mutex<BTreeMap<(String, String), Value>>,
    /// Every call that is not a GET: its path and its body.
    calls: Mutex<Vec<(String, Value)>>,
    /// While set, an insert is answered 200 and nothing is kept.
    forget: AtomicBool,
    /// While set, a flow written is refused (400, in Tdarr's words).
    refuse_flows: AtomicBool,
    missing_health: AtomicBool,
    /// While set, a library written is refused (400, in Tdarr's words).
    refuse_libraries: AtomicBool,
    /// While set, an update merges as a store that sets each leaf would: a list item by item,
    /// the items it holds beyond the ones sent kept.
    merge_lists: AtomicBool,
    /// While set, every call but a GET fails as a connection would.
    down: AtomicBool,
    /// The version of the step runner a person installed.
    step_runner: Mutex<Option<String>>,
}

/// A value merged into another as a store that sets each leaf: an object member by member, a
/// list item by item, the items beyond the ones sent kept.
fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, v) in b.iter().enumerate() {
                match a.get_mut(i) {
                    Some(item) => merge(item, v),
                    None => a.push(v.clone()),
                }
            }
        }
        (into, from) => *into = from.clone(),
    }
}

fn ok(body: impl Into<String>) -> Result<OutResponse, String> {
    Ok(OutResponse {
        status: 200,
        headers: Vec::new(),
        body: body.into().into_bytes(),
    })
}

impl FakeTdarr {
    fn doc(&self, collection: &str, id: &str) -> Option<Value> {
        self.docs
            .lock()
            .unwrap()
            .get(&(collection.to_string(), id.to_string()))
            .cloned()
    }

    fn put(&self, collection: &str, doc: Value) {
        let id = doc["_id"].as_str().unwrap().to_string();
        self.docs
            .lock()
            .unwrap()
            .insert((collection.to_string(), id), doc);
    }

    /// The calls that changed something, as (mode or path, collection, id).
    fn writes(&self) -> Vec<(String, String, String)> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(path, body)| {
                let data = &body["data"];
                if path.ends_with("/scan-files") {
                    let config = &data["scanConfig"];
                    return Some((
                        config["mode"].as_str()?.to_string(),
                        config["dbID"].as_str()?.to_string(),
                        config["arrayOrPath"][0].as_str()?.to_string(),
                    ));
                }
                let mode = data["mode"].as_str()?;
                (!matches!(mode, "getAll" | "getById")).then(|| {
                    (
                        mode.to_string(),
                        data["collection"].as_str().unwrap_or_default().to_string(),
                        data["docID"].as_str().unwrap_or_default().to_string(),
                    )
                })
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
                "/api/v2/get-nodes" => ok("{}"),
                _ => Err(format!("no answer for GET {path}")),
            };
        }
        if self.down.load(Ordering::SeqCst) {
            return Err("connection refused".to_string());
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
            "/api/v2/search-flow-plugins" => {
                let plugins: Value =
                    serde_json::from_str(include_str!("fixtures/stock_tdarr_plugins.json"))
                        .unwrap();
                let name = data["string"].as_str().unwrap_or_default();
                if name == "singularrStep" {
                    let held: Vec<Value> = self
                        .step_runner
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|v| {
                            json!({"pluginName": name, "sourceRepo": "Local", "version": v,
                                   "requiresVersion": "2.11.01", "inputs": []})
                        })
                        .collect();
                    return ok(json!([held, "Local"]).to_string());
                }
                if name == "runHealthCheck" && self.missing_health.load(Ordering::SeqCst) {
                    ok(json!([[], "Community"]).to_string())
                } else {
                    ok(plugins[name].to_string())
                }
            }
            "/api/v2/sync-plugins" => ok(r#""OK""#.to_string()),
            "/api/v2/cruddb" => {
                let collection = data["collection"].as_str().unwrap_or_default().to_string();
                let id = data["docID"].as_str().unwrap_or_default().to_string();
                let mode = data["mode"].as_str().unwrap_or_default();
                if collection == FLOWS
                    && matches!(mode, "insert" | "update")
                    && self.refuse_flows.load(Ordering::SeqCst)
                {
                    return Ok(OutResponse {
                        status: 400,
                        headers: Vec::new(),
                        body: b"\"Flow refused\"".to_vec(),
                    });
                }
                if collection == LIBRARIES
                    && matches!(mode, "insert" | "update")
                    && self.refuse_libraries.load(Ordering::SeqCst)
                {
                    return Ok(OutResponse {
                        status: 400,
                        headers: Vec::new(),
                        body: b"\"Library refused\"".to_vec(),
                    });
                }
                let mut docs = self.docs.lock().unwrap();
                match mode {
                    "getAll" if collection == "StatisticsJSONDB" => {
                        ok(json!([{"totalFileCount": 0}]).to_string())
                    }
                    "getAll" => {
                        let all: Vec<Value> = docs
                            .iter()
                            .filter(|((c, _), _)| *c == collection)
                            .map(|(_, d)| d.clone())
                            .collect();
                        ok(Value::Array(all).to_string())
                    }
                    "getById" => ok(docs
                        .get(&(collection, id))
                        .map(Value::to_string)
                        .unwrap_or_default()),
                    "insert" => {
                        if !self.forget.load(Ordering::SeqCst) {
                            docs.insert((collection, id), data["obj"].clone());
                        }
                        ok("\"OK\"")
                    }
                    "update" => {
                        if let (Some(doc), Some(obj)) =
                            (docs.get_mut(&(collection, id)), data["obj"].as_object())
                        {
                            for (k, v) in obj {
                                if self.merge_lists.load(Ordering::SeqCst) {
                                    merge(&mut doc[k.as_str()], v);
                                } else {
                                    doc[k.as_str()] = v.clone();
                                }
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
                let mut docs = self.docs.lock().unwrap();
                for p in config["arrayOrPath"].as_array().into_iter().flatten() {
                    let file = p.as_str().unwrap_or_default().to_string();
                    docs.insert(
                        (FILES.to_string(), file.clone()),
                        json!({"_id": file, "DB": library, "TranscodeDecisionMaker": "Queued"}),
                    );
                }
                ok("\"OK\"")
            }
            "/api/v2/client/status-tables" => ok(json!({"array": [], "totalCount": 0}).to_string()),
            _ => Err(format!("no answer for POST {path}")),
        }
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// The contract's HEVC conversion, for two queue roots.
const CONVERT: &str = r#"
[flow]
key = "convert-hevc"
name = "Convert to HEVC"
applies = { file = { video_codec = ["H264"] } }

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
video_coverage = 0.90

[output]
group = ["GRP", "source", "ALT"]
to = "manager"
"#;

/// A flows folder of its own: the flow, a controller file with two queue roots and its library
/// template.
fn flows_folder(test: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("singularr-controller-{test}-{nanos:x}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("convert-hevc.toml"), CONVERT).unwrap();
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
        json!({"containerFilter": "mkv,mp4", "decisionMaker": {"settingsFlows": true}, "priority": 3,
               "navItemSelected": "navSourceFolder"})
        .to_string(),
    )
    .unwrap();
    dir
}

/// The application state over a test database and the fake Tdarr, with the flows folder at
/// `flows`. Tdarr's actions are read until a test allows them.
fn state(pool: &PgPool, journal: Journal, fake: &Arc<FakeTdarr>, flows: &'static str) -> AppState {
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
        ("TDARR_URL", TDARR),
        ("TDARR_WEB_URL", "http://10.0.0.60:8265"),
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

/// A request's status and its body as JSON (null when it is none).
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

/// A runtime of the acts queues alone over the state's outbox, as the owner process runs it. Its
/// waits are short enough for a test.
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

async fn events(pool: &PgPool, kind: &str) -> Vec<singularr::core::model::Event> {
    core_store::list_events(
        pool,
        &EventQuery {
            kind: Some(kind.into()),
            ..EventQuery::default()
        },
        Paging::new(None, None),
    )
    .await
    .unwrap()
    .0
}

/// Enqueue one act and send it once, as a worker of the acts queue would: the act after.
async fn sent(st: &AppState, act: NewAct) -> outbox::Act {
    let mut tx = st.journal.begin(&st.pool).await.unwrap();
    let act = st.outbox().enqueue(&mut tx, act).await.unwrap().into_act();
    tx.commit().await.unwrap();
    st.outbox().send(act.id).await.unwrap();
    outbox::act(&st.pool, act.id).await.unwrap().unwrap()
}

/// Neither a new parent nor a retired literal can claim the other's documents.
#[tokio::test]
async fn a_legacy_literal_and_a_variant_cannot_remove_each_other() {
    let Some(t) = TestDb::new("legacy_variant").await else {
        return;
    };
    let dir = flows_folder("legacy_variant");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, journal.clone(), &fake, path);
    allow_every_action(&st).await;
    let worker = st.engines.processor("tdarr").unwrap().clone();
    let parent = "convert-hevc";
    let legacy = "convert-hevc-v0123abcd";
    let id = "singularr-convert-hevc-v0123abcd";
    let library = "singularr-convert-hevc-v0123abcd-lib";
    std::fs::write(
        dir.join(format!("{legacy}.toml")),
        CONVERT.replace(parent, legacy),
    )
    .unwrap();
    let folder = flows::read_folder(path);
    assert!(
        folder
            .problems
            .iter()
            .any(|p| p.what.contains("Copy the file")),
        "{:?}",
        folder.problems
    );
    flows::record_pinned(&t.pool, &journal, &folder)
        .await
        .unwrap();
    let flow = json!({"_id":id,"name":"Old flow"});
    let lib =
        json!({"_id":library,"flowId":id,"processLibrary":true,"folder":"/srv/lib/queue/old"});
    fake.put(FLOWS, flow.clone());
    fake.put(LIBRARIES, lib.clone());
    let mut conn = t.pool.acquire().await.unwrap();
    store::save_flow(
        &mut conn,
        legacy,
        "Old flow",
        &json!({}),
        "h",
        "saved",
        ACTOR,
    )
    .await
    .unwrap();
    let record = |key: &'static str| {
        sqlx::query(
            "INSERT INTO processing_flow_applies
        (key,version,integration,flow,libraries,hash,applied_by,kind,state)
        VALUES ($1,1,'tdarr',$2,$3,'h',$4,'apply','applied')",
        )
        .bind(key)
        .bind(&flow)
        .bind(json!([{"root":"lib","id":library,"document":lib}]))
        .bind(ACTOR)
    };
    record(legacy).execute(&mut *conn).await.unwrap();
    assert!(
        store::overlapping_flow(&mut conn, parent, "tdarr")
            .await
            .unwrap()
    );
    assert!(
        !store::overlapping_flow(&mut conn, "replacement", "tdarr")
            .await
            .unwrap()
    );
    assert!(
        !store::overlapping_flow(&mut conn, parent, "other-worker")
            .await
            .unwrap()
    );
    drop(conn);
    let app = routes::router(st.clone());
    let (status, why) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{why}");
    assert!(
        why["detail"]
            .as_str()
            .unwrap()
            .contains("shares a worker ID"),
        "{why}"
    );
    let act = sent(
        &st,
        new::library_remove("tdarr", None, parent, library, ACTOR),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::IN_USE), "{act:?}");
    assert!(fake.writes().is_empty());

    let mut conn = t.pool.acquire().await.unwrap();
    assert!(store::remove_flow(&mut conn, legacy, ACTOR).await.unwrap());
    assert!(
        !store::overlapping_flow(&mut conn, parent, "tdarr")
            .await
            .unwrap()
    );
    record(parent).execute(&mut *conn).await.unwrap();
    drop(conn);
    for _ in 0..2 {
        assert_eq!(
            controller::carry_removals(&t.pool, &journal, &st.engines, &worker)
                .await
                .unwrap(),
            0
        );
    }
    let act = sent(&st, new::flow_remove("tdarr", None, legacy, id, ACTOR)).await;
    assert_eq!(act.error_class.as_deref(), Some(acts::IN_USE), "{act:?}");
    assert_eq!(fake.doc(FLOWS, id).unwrap(), flow);
    assert_eq!(fake.doc(LIBRARIES, library).unwrap(), lib);
    assert!(fake.writes().is_empty());
    // A removal that was already queued when the key was restored is stale.
    let mut stale = new::library_remove("tdarr", None, parent, library, ACTOR);
    stale.request["retiring"] = json!(true);
    let act = sent(&st, stale).await;
    assert_eq!(act.error_class.as_deref(), Some(acts::IN_USE), "{act:?}");
    assert!(fake.writes().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

/// An open run of the worker waiting at `path`.
async fn open_run(pool: &PgPool, id: &str, path: &str) {
    sqlx::query(
        "INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, queue_path, raw)
         VALUES ($1, 'tdarr', $1, 'singularr-convert-hevc', 'staged', now(), $2, '{}')",
    )
    .bind(id)
    .bind(path)
    .execute(pool)
    .await
    .unwrap();
}

/// A run closed.
async fn close_run(pool: &PgPool, id: &str) {
    sqlx::query("UPDATE processing_runs SET state = 'imported' WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

/// Every one of Tdarr's actions with write access.
async fn allow_every_action(st: &AppState) {
    st.engines
        .access
        .set(&st.pool, &st.journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
}

/// Apply writes what the compiler writes, reads it back and keeps its row; the flow is Available.
/// An edit in Tdarr shows as Degraded, with its difference, and the setup pass journals it;
/// Restore writes the last applied documents again. While Tdarr's actions are read, Apply is
/// disabled and refused; a second change of a document on its way is busy; a hash shown before
/// a change writes nothing.
#[tokio::test]
async fn apply_reads_back_shows_degraded_and_restore_reverts() {
    let Some(t) = TestDb::new("controller_apply").await else {
        return;
    };
    let dir = flows_folder("apply");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, journal.clone(), &fake, path);
    let folder = flows::read_folder(path);
    assert_eq!(folder.flows.len(), 1, "{:?}", folder.problems);
    flows::record_pinned(&t.pool, &journal, &folder)
        .await
        .unwrap();
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/convert-hevc";

    // Never applied: Missing, Apply needed and disabled while Tdarr's actions are read.
    let (status, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["state"], "missing");
    assert_eq!(card["read"], true);
    assert_eq!(
        card["apply"]["reason"], "Needs write access to Tdarr",
        "{card}"
    );
    assert_eq!(card["apply"]["enabled"], false);
    assert_eq!(card["apply"]["needed"], true);
    assert_eq!(card["open"], "http://10.0.0.60:8265");
    // What Apply writes: the flow and a library per root, none in Tdarr.
    let to_write = card["apply"]["difference"].as_array().unwrap();
    assert_eq!(to_write.len(), 3);
    assert!(
        to_write
            .iter()
            .all(|d| d["inTdarr"] == false && d["written"] == true)
    );
    assert_eq!(card["restore"]["reason"], "Never applied");
    let (status, refused) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "singularr.not_allowed");
    assert!(fake.writes().is_empty(), "nothing written under read");

    // With write access: Apply writes the three documents, a read confirms each, and Tdarr is
    // read back as written.
    allow_every_action(&st).await;
    let running = acts_runtime(&st);
    let hash = card["apply"]["hash"].as_str().unwrap().to_string();
    let (status, applied) = call(
        &app,
        "POST",
        &format!("{at}/apply"),
        Some(json!({ "hash": hash })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["state"], "available");
    assert_eq!(applied["apply"]["state"], "applied");
    assert_eq!(applied["apply"]["kind"], "apply");
    assert_eq!(applied["apply"]["hash"], hash.as_str());
    assert_eq!(applied["apply"]["acts"].as_array().unwrap().len(), 3);
    let read_back = applied["readBack"].as_array().unwrap();
    assert_eq!(read_back.len(), 3);
    assert!(
        read_back
            .iter()
            .all(|d| d["counted"] == 0 && d["inTdarr"] == true),
        "{applied}"
    );
    assert_eq!(
        fake.writes(),
        vec![
            (
                "insert".to_string(),
                FLOWS.to_string(),
                "singularr-convert-hevc".to_string()
            ),
            (
                "insert".to_string(),
                LIBRARIES.to_string(),
                "singularr-convert-hevc-media".to_string()
            ),
            (
                "insert".to_string(),
                LIBRARIES.to_string(),
                "singularr-convert-hevc-lib".to_string()
            ),
        ]
    );
    let flow = fake.doc(FLOWS, "singularr-convert-hevc").unwrap();
    assert_eq!(flow["name"], "Convert to HEVC (Singularr)");
    let library = fake.doc(LIBRARIES, "singularr-convert-hevc-lib").unwrap();
    assert_eq!(library["folder"], "/srv/lib/queue/convert-hevc");
    assert_eq!(library["flowId"], "singularr-convert-hevc");
    // The apply's row: what was written, its hash, its acts, all confirmed.
    let row = store::last_apply(&t.pool, "convert-hevc")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.version, row.state.as_str(), row.kind.as_str()),
        (1, "applied", "apply")
    );
    assert_eq!(row.hash, hash);
    assert_eq!(row.flow, flow);
    assert_eq!(row.acts.len(), 3);
    assert_eq!(row.act_id, Some(row.acts[0]));
    let mut confirmed = row.confirmed.clone();
    confirmed.sort_unstable();
    let mut all = row.acts.clone();
    all.sort_unstable();
    assert_eq!(confirmed, all);
    assert_eq!(row.applied_by, ACTOR);
    assert_eq!(events(&t.pool, acts::APPLIED).await.len(), 1);
    // The libraries' writes were enqueued once the flow's was confirmed, and not before.
    let after: Vec<bool> = sqlx::query_scalar(
        "SELECT a.created_at >= f.settled_at FROM acts a, acts f
         WHERE f.id = $1 AND a.id = ANY($2) AND a.id <> f.id ORDER BY a.id",
    )
    .bind(row.acts[0])
    .bind(&row.acts)
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(after, vec![true, true]);

    // As applied: Available, nothing to restore, no Apply needed. Tdarr's own counters change
    // nothing written.
    let mut counted = library.clone();
    counted["totalTranscodeCount"] = json!(3.0);
    fake.put(LIBRARIES, counted);
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["state"], "available", "{card}");
    assert!(card["failed"].is_null(), "{card}");
    // The libraries of the roots the flow serves.
    let listed: Vec<&str> = card["live"]["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["root"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec!["media", "lib"]);
    assert_eq!(card["apply"]["needed"], false);
    assert_eq!(card["apply"]["enabled"], true);
    assert_eq!(card["restore"]["reason"], "Nothing to restore");
    assert_eq!(card["appliedVersion"], 1);
    assert_eq!(card["applied"]["hash"], hash.as_str());
    // The Flows table says it too, from the setup as last read.
    let worker = st.engines.processor("tdarr").unwrap().clone();
    worker.read_setup().await.unwrap();
    let (_, list) = call(&app, "GET", "/api/v1/processing/flows", None).await;
    assert_eq!(list["flows"][0]["tdarr"], "available", "{list}");
    // The setup pass's first look records what it sees, and says nothing.
    let settings = st.settings.clone();
    assert_eq!(
        controller::look(&t.pool, &journal, &settings, Some(path), &worker)
            .await
            .unwrap(),
        0
    );

    // An edit in Tdarr: a node's arguments and the library's folder. Degraded, at their places.
    let mut edited = flow.clone();
    edited["flowPlugins"][1]["inputsDB"]["cliArguments"] = json!("step 0 --file x");
    fake.put(FLOWS, edited);
    let mut moved = fake.doc(LIBRARIES, "singularr-convert-hevc-lib").unwrap();
    moved["folder"] = json!("/elsewhere");
    fake.put(LIBRARIES, moved);
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["state"], "degraded", "{card}");
    let changed: Vec<(&str, &str)> = card["difference"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|d| {
            d["changes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["counts"] == true)
                .map(move |c| (d["id"].as_str().unwrap(), c["at"].as_str().unwrap()))
        })
        .collect();
    assert_eq!(
        changed,
        vec![
            (
                "singularr-convert-hevc",
                "/flowPlugins/1/inputsDB/cliArguments"
            ),
            ("singularr-convert-hevc-lib", "/folder")
        ]
    );
    assert_eq!(card["restore"]["enabled"], true, "{card}");
    // The setup pass finds it changed: one event of the flow.
    worker.read_setup().await.unwrap();
    assert_eq!(
        controller::look(&t.pool, &journal, &settings, Some(path), &worker)
            .await
            .unwrap(),
        1
    );
    let seen = events(&t.pool, controller::IN_TDARR).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (&seen[0].body["from"], &seen[0].body["to"]),
        (&json!("available"), &json!("degraded"))
    );
    assert_eq!(seen[0].subject_id, "convert-hevc");
    assert!(seen[0].body.get("apply").is_none(), "no apply failed");
    // On the attention list since the pass found it so; no push goes out for it.
    let listed = singularr::api::processing_flows::attention(&st)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(
        (
            listed[0].id.as_str(),
            listed[0].kind.as_str(),
            listed[0].tone.as_str()
        ),
        ("flow-convert-hevc", "flow", "warn")
    );
    // While Tdarr cannot be read, the card says so, not what the pass read before.
    fake.down.store(true, Ordering::SeqCst);
    let (status, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    fake.down.store(false, Ordering::SeqCst);
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(
        (&card["state"], &card["read"]),
        (&json!("unknown"), &json!(false))
    );

    // Restore needs the removals as well as the writes: an update Tdarr does not take as written
    // falls back to a replace. With one of them read it is disabled, its reason the access it
    // needs, and refused; Apply needs the writes alone.
    st.engines
        .access
        .set_actions(
            &t.pool,
            &journal,
            ACTOR,
            "tdarr",
            &[("library-remove".to_string(), Access::Read)],
        )
        .await
        .unwrap();
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(
        (&card["restore"]["enabled"], &card["restore"]["reason"]),
        (&json!(false), &json!("Needs write access to Tdarr")),
        "{card}"
    );
    assert_eq!(card["apply"]["enabled"], true, "{card}");
    let before = fake.writes().len();
    let (status, refused) = call(&app, "POST", &format!("{at}/restore"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "singularr.not_allowed");
    assert_eq!(fake.writes().len(), before, "nothing written");
    allow_every_action(&st).await;

    // Restore: the last applied documents written again, as updates. Available after.
    let before = fake.writes().len();
    let (status, restored) = call(&app, "POST", &format!("{at}/restore"), None).await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["state"], "available", "{restored}");
    assert_eq!(restored["apply"]["kind"], "restore");
    let rewritten = fake.writes()[before..].to_vec();
    assert_eq!(rewritten.len(), 3, "{rewritten:?}");
    assert!(rewritten.iter().all(|(mode, ..)| mode == "update"));
    assert_eq!(
        fake.doc(LIBRARIES, "singularr-convert-hevc-lib").unwrap()["folder"],
        "/srv/lib/queue/convert-hevc"
    );
    assert_eq!(
        fake.doc(FLOWS, "singularr-convert-hevc").unwrap()["flowPlugins"][1]["inputsDB"]["cliArguments"],
        flow["flowPlugins"][1]["inputsDB"]["cliArguments"]
    );
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["state"], "available", "{card}");
    assert_eq!(card["applied"]["kind"], "restore");
    assert_eq!(events(&t.pool, acts::APPLIED).await.len(), 2);

    // A hash shown before the flow changed writes nothing.
    let before = fake.writes().len();
    let (status, stale) = call(
        &app,
        "POST",
        &format!("{at}/apply"),
        Some(json!({"hash": "0000"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    assert_eq!(fake.writes().len(), before);
    running.stop().await;

    // A change of one of its documents on its way: Apply is busy and writes nothing.
    let held = {
        let mut tx = journal.begin(&t.pool).await.unwrap();
        let act = st
            .outbox()
            .enqueue(
                &mut tx,
                new::library_remove(
                    "tdarr",
                    None,
                    "convert-hevc",
                    "singularr-convert-hevc-lib",
                    ACTOR,
                ),
            )
            .await
            .unwrap()
            .into_act();
        tx.commit().await.unwrap();
        act
    };
    let (status, busy) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert_eq!(busy["code"], "singularr.busy");
    assert_eq!(busy["act"], held.id);
    assert!(
        store::open_apply(&t.pool, "convert-hevc")
            .await
            .unwrap()
            .is_none()
    );

    // The worker's own folder watching, flow, scan and requeue are refused on a library of a
    // flow's, and a flow of Singularr's on another library.
    fake.put(
        LIBRARIES,
        json!({"_id": "worker_library", "name": "Movies", "folder": "/srv/movies", "flowId": "worker_flow"}),
    );
    fake.put(
        FLOWS,
        json!({"_id": "worker_flow", "name": "Worker flow", "flowPlugins": []}),
    );
    worker.read_setup().await.unwrap();
    let before = fake.writes().len();
    for (path, body) in [
        (
            "/api/v1/processing/workers/tdarr/libraries/singularr-convert-hevc-media/watch",
            Some(json!({"on": true})),
        ),
        (
            "/api/v1/processing/workers/tdarr/libraries/singularr-convert-hevc-media/flow",
            Some(json!({"flow": "worker_flow"})),
        ),
        (
            "/api/v1/processing/workers/tdarr/libraries/singularr-convert-hevc-media/scan",
            None,
        ),
        (
            "/api/v1/processing/workers/tdarr/requeue",
            Some(json!({"path": "/srv/media/queue/convert-hevc/r1/a.mkv"})),
        ),
        (
            "/api/v1/processing/workers/tdarr/libraries/worker_library/flow",
            Some(json!({"flow": "singularr-convert-hevc"})),
        ),
    ] {
        let (status, refused) = call(&app, "POST", path, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {refused}");
    }
    assert_eq!(fake.writes().len(), before, "nothing sent");

    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}

/// Each act of the controller against the fake Tdarr: a write confirmed by a read, an insert
/// Tdarr answers and does not keep sent again, a file handed to a library and its record
/// removed, a library and a flow removed. And what each refuses before anything goes out: an id
/// that is not Singularr's, a path outside the library's folder, a library with a run open in
/// its folder, a flow a library still runs.
#[tokio::test]
async fn each_act_does_its_one_thing_and_refuses_what_is_not_its() {
    let Some(t) = TestDb::new("controller_acts").await else {
        return;
    };
    let dir = flows_folder("acts");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, journal.clone(), &fake, path);
    allow_every_action(&st).await;
    let flow = json!({"_id": "singularr-convert-hevc", "name": "Convert to HEVC (Singularr)",
                      "flowPlugins": [{"id": "input"}], "flowEdges": []});
    let library = json!({"_id": "singularr-convert-hevc-media", "name": "Convert to HEVC (Singularr)",
                         "folder": "/srv/media/queue/convert-hevc", "flowId": "singularr-convert-hevc"});
    let writes = || fake.writes().len();
    // The apply that went through: the folder its library was written with.
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(path))
        .await
        .unwrap();
    let applied: i64 = sqlx::query_scalar(
        "INSERT INTO processing_flow_applies
             (key, version, integration, flow, libraries, hash, applied_by, kind, state)
         VALUES ('convert-hevc', 1, 'tdarr', $1, $2, 'h', $3, 'apply', 'applied') RETURNING id",
    )
    .bind(&flow)
    .bind(json!([{"root": "media", "id": "singularr-convert-hevc-media", "document": library}]))
    .bind(ACTOR)
    .fetch_one(&t.pool)
    .await
    .unwrap();

    // A flow written: sent, then a read finds it as written.
    let act = sent(
        &st,
        new::flow_write("tdarr", applied, "convert-hevc", &flow, ACTOR),
    )
    .await;
    assert_eq!(act.state, "sent", "{act:?}");
    assert_eq!(
        st.outbox().confirm(act.id, 1, 1).await.unwrap(),
        "Confirmed"
    );
    assert_eq!(fake.doc(FLOWS, "singularr-convert-hevc").unwrap(), flow);

    // An insert Tdarr answers and does not keep: the last read finds nothing, and it is sent
    // again; the second send keeps it.
    fake.forget.store(true, Ordering::SeqCst);
    let act = sent(
        &st,
        new::library_write("tdarr", None, "convert-hevc", "media", &library, ACTOR),
    )
    .await;
    assert_eq!(act.state, "sent");
    assert!(
        fake.doc(LIBRARIES, "singularr-convert-hevc-media")
            .is_none()
    );
    st.outbox().confirm(act.id, 1, outbox::READS).await.unwrap();
    let again = outbox::act(&t.pool, act.id).await.unwrap().unwrap();
    assert_eq!(again.state, "pending", "{again:?}");
    fake.forget.store(false, Ordering::SeqCst);
    st.outbox().send(act.id).await.unwrap();
    assert_eq!(
        st.outbox().confirm(act.id, 2, 1).await.unwrap(),
        "Confirmed"
    );
    assert_eq!(
        fake.doc(LIBRARIES, "singularr-convert-hevc-media").unwrap(),
        library
    );

    // Refused before anything goes out: a document whose id is not Singularr's, a library that
    // runs a flow that is not.
    let before = writes();
    let mut other = library.clone();
    other["_id"] = json!("worker_library");
    let mut not_owned = new::library_write("tdarr", None, "convert-hevc", "media", &other, ACTOR);
    not_owned.request["id"] = json!("worker_library");
    let act = sent(&st, not_owned).await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(acts::NOT_OWNED))
    );
    let mut foreign_flow = library.clone();
    foreign_flow["flowId"] = json!("worker_flow");
    let act = sent(
        &st,
        new::library_write("tdarr", None, "convert-hevc", "media", &foreign_flow, ACTOR),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::NOT_OWNED));
    assert_eq!(writes(), before, "nothing written");

    // A file handed to the library: in its folder, recorded in the library at once.
    let queued = "/srv/media/queue/convert-hevc/20261127T193000Z-1a2b3c4d/a.mkv";
    // A named run must have a stored plan. A missing run cannot fall back to a direct send.
    let before = writes();
    let act = sent(
        &st,
        new::enqueue(
            "tdarr",
            "singularr-convert-hevc-media",
            queued,
            Some("r1"),
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.state, "failed");
    assert_eq!(writes(), before);
    let act = sent(
        &st,
        new::enqueue("tdarr", "singularr-convert-hevc-media", queued, None, ACTOR),
    )
    .await;
    assert_eq!(act.state, "sent", "{act:?}");
    assert_eq!(
        st.outbox().confirm(act.id, 1, 1).await.unwrap(),
        "Confirmed"
    );
    assert_eq!(
        fake.doc(FILES, queued).unwrap()["DB"],
        "singularr-convert-hevc-media"
    );
    // Handed over again while Tdarr holds its record: refused, the record answers for it.
    let before = writes();
    let act = sent(
        &st,
        new::enqueue("tdarr", "singularr-convert-hevc-media", queued, None, ACTOR),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::RECORDED), "{act:?}");
    assert_eq!(writes(), before, "nothing sent");
    // The library's folder moved in Tdarr: a file of the new folder is outside the folder it was
    // written with, and a library no apply wrote takes no file.
    let mut moved = library.clone();
    moved["folder"] = json!("/srv/elsewhere");
    fake.put(LIBRARIES, moved);
    let act = sent(
        &st,
        new::enqueue(
            "tdarr",
            "singularr-convert-hevc-media",
            "/srv/elsewhere/a.mkv",
            None,
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::OUTSIDE), "{act:?}");
    fake.put(LIBRARIES, library.clone());
    let mut unwritten = library.clone();
    unwritten["_id"] = json!("singularr-convert-hevc-lib");
    unwritten["folder"] = json!("/srv/lib/queue/convert-hevc");
    fake.put(LIBRARIES, unwritten);
    let act = sent(
        &st,
        new::enqueue(
            "tdarr",
            "singularr-convert-hevc-lib",
            "/srv/lib/queue/convert-hevc/a.mkv",
            None,
            ACTOR,
        ),
    )
    .await;
    assert_eq!(
        act.error_class.as_deref(),
        Some(acts::NO_LIBRARY),
        "{act:?}"
    );
    assert_eq!(writes(), before, "nothing sent");
    // A path outside the library's folder, and a library that is not Singularr's, are refused.
    let before = writes();
    for (library, file) in [
        (
            "singularr-convert-hevc-media",
            "/srv/media/queue/other/a.mkv",
        ),
        (
            "singularr-convert-hevc-media",
            "/srv/media/queue/convert-hevc/../other/a.mkv",
        ),
        (
            "singularr-convert-hevc-media",
            "/srv/media/queue/convert-hevc",
        ),
    ] {
        let act = sent(&st, new::enqueue("tdarr", library, file, None, ACTOR)).await;
        assert_eq!(
            act.error_class.as_deref(),
            Some(acts::OUTSIDE),
            "{file}: {act:?}"
        );
    }
    let act = sent(
        &st,
        new::enqueue("tdarr", "MoviesHevc1080", queued, None, ACTOR),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::NOT_OWNED));
    let act = sent(
        &st,
        new::record_remove(
            "tdarr",
            "singularr-convert-hevc-media",
            "/srv/media/queue/a.mkv",
            None,
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::OUTSIDE));
    assert_eq!(writes(), before, "nothing written");

    // The file's record removed: a read finds it gone.
    let act = sent(
        &st,
        new::record_remove(
            "tdarr",
            "singularr-convert-hevc-media",
            queued,
            Some("r1"),
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.state, "sent", "{act:?}");
    assert_eq!(
        st.outbox().confirm(act.id, 1, 1).await.unwrap(),
        "Confirmed"
    );
    assert!(fake.doc(FILES, queued).is_none());

    // A library is not removed while a run is open in its folder, as Tdarr holds it or as it was
    // written, nor a flow while a library runs it.
    open_run(&t.pool, "tdarr:r1", queued).await;
    let before = writes();
    let mut moved = library.clone();
    moved["folder"] = json!("/srv/elsewhere");
    fake.put(LIBRARIES, moved);
    let act = sent(
        &st,
        new::library_remove(
            "tdarr",
            None,
            "convert-hevc",
            "singularr-convert-hevc-media",
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::OPEN_RUN), "{act:?}");
    fake.put(LIBRARIES, library.clone());
    let act = sent(
        &st,
        new::library_remove(
            "tdarr",
            None,
            "convert-hevc",
            "singularr-convert-hevc-media",
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::OPEN_RUN), "{act:?}");
    let act = sent(
        &st,
        new::flow_remove(
            "tdarr",
            None,
            "convert-hevc",
            "singularr-convert-hevc",
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.error_class.as_deref(), Some(acts::IN_USE), "{act:?}");
    assert_eq!(writes(), before, "nothing removed");
    // A variant without a current library still uses the last apply's
    // folders. The parent key contains a hyphen and must be kept intact.
    let variant = "singularr-convert-hevc-v0123abcd";
    let mut doc = flow.clone();
    doc["_id"] = json!(variant);
    fake.put(FLOWS, doc);
    let remove = || new::flow_remove("tdarr", None, "convert-hevc", variant, ACTOR);
    // A later apply on a different worker does not replace this worker's folders.
    sqlx::query(
        "INSERT INTO processing_flow_applies
        (key,version,integration,flow,libraries,hash,applied_by,kind,state)
        SELECT key,version,'other-worker',flow,'[]',hash,applied_by,kind,state
        FROM processing_flow_applies WHERE id=$1",
    )
    .bind(applied)
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE processing_runs SET flow='older-name' WHERE id='tdarr:r1'")
        .execute(&t.pool)
        .await
        .unwrap();
    let act = sent(&st, remove()).await;
    assert_eq!(act.error_class.as_deref(), Some(acts::OPEN_RUN), "{act:?}");
    assert!(fake.doc(FLOWS, variant).is_some());
    assert_eq!(writes(), before);
    // A run on the variant at a previous root still holds the graph.
    sqlx::query("UPDATE processing_runs SET flow=$1, queue_path='/previous/root/movie.mkv' WHERE id='tdarr:r1'")
        .bind(variant).execute(&t.pool).await.unwrap();
    let act = sent(&st, remove()).await;
    assert_eq!(act.error_class.as_deref(), Some(acts::OPEN_RUN), "{act:?}");
    assert_eq!(writes(), before);
    close_run(&t.pool, "tdarr:r1").await;
    let act = sent(&st, remove()).await;
    assert_eq!(act.state, "sent", "{act:?}");
    assert_eq!(
        st.outbox().confirm(act.id, 1, 1).await.unwrap(),
        "Confirmed"
    );
    assert!(fake.doc(FLOWS, variant).is_none());
    // With the run closed the library can go, then the main flow.
    let before = writes();
    fake.docs.lock().unwrap().remove(&(
        LIBRARIES.to_string(),
        "singularr-convert-hevc-lib".to_string(),
    ));
    let act = sent(
        &st,
        new::library_remove(
            "tdarr",
            None,
            "convert-hevc",
            "singularr-convert-hevc-media",
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.state, "sent", "{act:?}");
    assert_eq!(
        st.outbox().confirm(act.id, 1, 1).await.unwrap(),
        "Confirmed"
    );
    assert!(
        fake.doc(LIBRARIES, "singularr-convert-hevc-media")
            .is_none()
    );
    let act = sent(
        &st,
        new::flow_remove(
            "tdarr",
            None,
            "convert-hevc",
            "singularr-convert-hevc",
            ACTOR,
        ),
    )
    .await;
    assert_eq!(act.state, "sent", "{act:?}");
    assert_eq!(
        st.outbox().confirm(act.id, 1, 1).await.unwrap(),
        "Confirmed"
    );
    assert!(fake.doc(FLOWS, "singularr-convert-hevc").is_none());
    assert_eq!(
        fake.writes()[before..].to_vec(),
        vec![
            (
                "removeOne".to_string(),
                LIBRARIES.to_string(),
                "singularr-convert-hevc-media".to_string()
            ),
            (
                "removeOne".to_string(),
                FLOWS.to_string(),
                "singularr-convert-hevc".to_string()
            ),
        ]
    );

    // With an action read, its act fails before anything goes out.
    st.engines
        .access
        .set_actions(
            &t.pool,
            &journal,
            ACTOR,
            "tdarr",
            &[("flow-write".to_string(), Access::Read)],
        )
        .await
        .unwrap();
    let before = writes();
    let act = sent(
        &st,
        new::flow_write("tdarr", 3, "convert-hevc", &flow, ACTOR),
    )
    .await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(outbox::ACCESS))
    );
    assert_eq!(writes(), before);

    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}

#[tokio::test]
async fn adopt_rechecks_the_selected_folder_before_reading_the_edit() {
    let Some(t) = TestDb::new("folder_adopt").await else {
        return;
    };
    let dir = flows_folder("folder-adopt");
    let targeted = CONVERT.replace(
        "applies = { file",
        "applies = { libraries = [\"recordings\"], file",
    );
    std::fs::write(dir.join("convert-hevc.toml"), targeted).unwrap();
    let path = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, Journal::new(), &fake, path);
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/convert-hevc";
    let (status, imported) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    let running = acts_runtime(&st);
    let (_, applied) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(applied["state"], "available", "{applied}");
    let last = store::last_apply(&t.pool, "convert-hevc")
        .await
        .unwrap()
        .unwrap();
    let confirm = json!({"applied":last.id, "hash":applied["apply"]["hash"]});
    let before = fake.writes();
    let definition = json!({
        "kind":"homevideo","choices":{"displayName":"Recordings","mode":"catalog","visible":true},
        "destinations":[{"root":"/media/homemovies","relative":"Recordings"}]
    });
    sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('recordings','recordings',$1)")
        .bind(&definition).execute(&t.pool).await.unwrap();
    let (status, problem) = call(&app, "POST", &format!("{at}/adopt"), Some(confirm)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    assert_eq!(problem["code"], "singularr.flow_refused");
    assert_eq!(problem["spot"], json!({"field":"output.to"}));
    assert_eq!(fake.writes(), before);
    assert_eq!(
        store::flow_versions(&t.pool, "convert-hevc")
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store::last_apply(&t.pool, "convert-hevc")
            .await
            .unwrap()
            .unwrap()
            .id,
        last.id
    );
    running.stop().await;
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

#[tokio::test]
async fn adopt_reads_the_reviewed_edit_once_or_refuses_the_first_unreadable_node() {
    let Some(t) = TestDb::new("controller_adopt").await else {
        return;
    };
    let dir = flows_folder("adopt");
    std::fs::remove_file(dir.join("convert-hevc.toml")).unwrap();
    let controller = dir.join("_controller.toml");
    let config = std::fs::read_to_string(&controller)
        .unwrap()
        .replace("launcher = \"/toolkit/run\"", "");
    std::fs::write(controller, config).unwrap();
    let path = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, Journal::new(), &fake, path);
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/check-health";
    let (status, body) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let original = json!({"key":"check-health","name":"Check health","steps":[{"kind":"verify","health":"quick"}],"output":{"to":"check_only"}});
    let (status, _) = call(&app, "PUT", at, Some(original.clone())).await;
    assert!(status.is_success());
    let running = acts_runtime(&st);
    let (_, applied) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(applied["state"], "available", "{applied}");
    let previous = fake.doc(FLOWS, "singularr-check-health").unwrap();
    let mut edited = previous.clone();
    edited["flowPlugins"][1]["inputsDB"]["type"] = json!("thorough");
    fake.put(FLOWS, edited.clone());
    let before = fake.writes();
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    let confirm = card["adopt"].clone();
    assert!(confirm["hash"].is_string(), "{card}");
    let path = format!("{at}/adopt");
    // The confirmation expires if a run starts while the dialog is open.
    open_run(
        &t.pool,
        "tdarr:adopt",
        "/srv/media/queue/check-health/a.mkv",
    )
    .await;
    sqlx::query(
        "UPDATE processing_runs SET controller=true, flow_key='check-health', flow_version=1,
         flow='singularr-check-health', class='hand' WHERE id='tdarr:adopt'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (status, _) = call(&app, "POST", &path, Some(confirm.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fake.writes(), before);
    close_run(&t.pool, "tdarr:adopt").await;
    let mut unsupported = edited.clone();
    unsupported["flowPlugins"][1]["pluginName"] = json!("unsupportedPlugin");
    fake.put(FLOWS, unsupported);
    let (_, no) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert!(no["adopt"].is_null());
    assert!(
        no["adoptReason"]
            .as_str()
            .unwrap()
            .contains("Node 2 (unsupportedPlugin)"),
        "{no}"
    );
    let (status, _) = call(&app, "POST", &path, Some(confirm.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let mut extra = edited.clone();
    extra["flowPlugins"][1]["inputsDB"]["unsupported"] = json!(true);
    fake.put(FLOWS, extra);
    let (status, _) = call(&app, "POST", &path, Some(confirm.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    fake.put(FLOWS, previous);
    let (status, _) = call(&app, "POST", &path, Some(confirm.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fake.writes(), before);
    assert_eq!(
        store::flow_versions(&t.pool, "check-health")
            .await
            .unwrap()
            .len(),
        1
    );
    fake.put(FLOWS, edited);
    let (status, adopted) = call(&app, "POST", &path, Some(confirm.clone())).await;
    assert_eq!(status, StatusCode::OK, "{adopted}");
    assert_eq!(adopted["state"], "available");
    assert_eq!(adopted["apply"]["version"], 2);
    let writes = fake.writes();
    let (status, _) = call(&app, "POST", &path, Some(confirm)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fake.writes(), writes);
    let versions = store::flow_versions(&t.pool, "check-health").await.unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].body["steps"][0]["health"], "thorough");
    assert_eq!(versions[1].body["steps"][0]["health"], "quick");
    assert_ne!(versions[0].steps_hash, versions[1].steps_hash);
    running.stop().await;
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

#[tokio::test]
async fn stock_health_save_preview_and_apply_confirm_installed_contracts() {
    let Some(t) = TestDb::new("controller_stock").await else {
        return;
    };
    let dir = flows_folder("stock");
    std::fs::remove_file(dir.join("convert-hevc.toml")).unwrap();
    let controller = dir.join("_controller.toml");
    let config = std::fs::read_to_string(&controller)
        .unwrap()
        .replace("launcher = \"/toolkit/run\"", "");
    std::fs::write(controller, config).unwrap();
    let path = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, Journal::new(), &fake, path);
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/check-health";
    let (status, body) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let mut flow = json!({"key":"check-health","name":"Check health","steps":[{"kind":"verify","health":"quick"}],"output":{"to":"check_only"}});
    let (status, saved) = call(&app, "PUT", at, Some(flow.clone())).await;
    assert!(status.is_success(), "{saved}");
    let stock_flow: singularr_core::flow::Flow = serde_json::from_value(flow.clone()).unwrap();
    let stock_plan =
        singularr_core::flow::run::plan(&stock_flow, &Default::default(), &Default::default())
            .unwrap();
    flow["steps"][0]["video_coverage"] = json!(0.8);
    let (status, refused) = call(&app, "PUT", at, Some(flow.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        refused["detail"]
            .as_str()
            .unwrap()
            .contains("Health setting")
    );
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(
        card["written"]["flow"]["flowPlugins"][1]["inputsDB"]["type"], "quick",
        "{card}"
    );
    fake.missing_health.store(true, Ordering::SeqCst);
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["apply"]["enabled"], false);
    assert!(
        card["writtenError"]
            .as_str()
            .unwrap()
            .contains("runHealthCheck")
    );
    let (status, refused) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(fake.writes().is_empty());
    fake.missing_health.store(false, Ordering::SeqCst);
    let running = acts_runtime(&st);
    let (status, applied) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["state"], "available");
    assert_eq!(
        fake.doc(FLOWS, "singularr-check-health").unwrap()["flowPlugins"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let worker = st.engines.processor("tdarr").unwrap();
    let last = store::last_apply(&t.pool, "check-health")
        .await
        .unwrap()
        .unwrap();
    let hash = saved["stepsHash"].as_str().unwrap();
    controller::check_stock_documents(worker, "check-health", "media", hash, &last)
        .await
        .unwrap();
    let library = "singularr-check-health-media";
    let mut drift = fake.doc(LIBRARIES, library).unwrap();
    drift["folderToFolderConversionDeleteSource"] = json!(true);
    fake.put(LIBRARIES, drift);
    assert!(
        controller::check_stock_documents(worker, "check-health", "media", hash, &last)
            .await
            .is_err()
    );
    // A schedule or name change leaves the applied graph usable by a newer plan.
    let mut renamed = serde_json::to_value(&stock_flow).unwrap();
    renamed["name"] = json!("Renamed health check");
    let (status, saved_again) = call(&app, "PUT", at, Some(renamed)).await;
    assert_eq!(status, StatusCode::OK, "{saved_again}");
    assert_eq!(saved_again["version"], 2);
    let queue_path = "/srv/media/queue/check-health/run/native.mkv";
    open_run(&t.pool, "tdarr:stock", queue_path).await;
    sqlx::query(
        "UPDATE processing_runs SET controller=true, flow_key='check-health', flow_version=2,
        flow='singularr-check-health', library='singularr-check-health-media',
        class='hand', root='media', plan=$1 WHERE id='tdarr:stock'",
    )
    .bind(json!({"output":{"to":"check_only"},"frame":{"steps_hash":hash}}))
    .execute(&t.pool)
    .await
    .unwrap();
    let before = fake.writes();
    let (status, blocked) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{blocked}");
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["apply"]["enabled"], false);
    let act = sent(
        &st,
        new::enqueue("tdarr", library, queue_path, Some("tdarr:stock"), ACTOR),
    )
    .await;
    assert_eq!(act.state, "failed");
    assert!(
        act.error.as_deref().unwrap().contains("start a new plan"),
        "{:?}",
        act.error
    );
    assert_eq!(
        fake.writes(),
        before,
        "a partial legacy plan cannot enqueue"
    );

    assert_eq!(stock_flow.steps_hash(), hash);
    let mut stored_plan = serde_json::to_value(stock_plan).unwrap();
    stored_plan[singularr::processing::runs::FRAME] = json!({"steps_hash": hash});
    sqlx::query("UPDATE processing_runs SET plan=$1 WHERE id='tdarr:stock'")
        .bind(stored_plan)
        .execute(&t.pool)
        .await
        .unwrap();
    let drifted = sent(
        &st,
        new::enqueue("tdarr", library, queue_path, Some("tdarr:stock"), ACTOR),
    )
    .await;
    assert_eq!(drifted.state, "failed");
    assert!(
        drifted.error.as_deref().unwrap().contains("changed"),
        "{:?}",
        drifted.error
    );
    assert_eq!(
        fake.writes(),
        before,
        "a changed stock library cannot enqueue"
    );

    // A staged health check must not prevent the owner from restoring its own pinned graph.
    // Keep the current library intact and change just the health mode on the worker.
    fake.put(LIBRARIES, last.libraries[0]["document"].clone());
    let mut changed = last.flow.clone();
    changed["flowPlugins"][1]["inputsDB"]["type"] = json!("thorough");
    fake.put(FLOWS, changed);
    sqlx::query("UPDATE processing_runs SET run_json=$1 WHERE id='tdarr:stock'")
        .bind(json!({"schema":1}))
        .execute(&t.pool)
        .await
        .unwrap();
    let deps = singularr::processing::runs::RunsDeps {
        pool: st.pool.clone(),
        journal: st.journal.clone(),
        engines: st.engines.clone(),
        settings: st.settings.clone(),
        flows: Some(path.to_string()),
        sync: true,
    };
    let get = || store::one(&t.pool, "tdarr:stock");
    let staged = get().await.unwrap().unwrap();
    assert!(
        !singularr::processing::runs::hand_over(&deps, &staged)
            .await
            .unwrap()
    );
    // An earlier unavailable read can become a confirmed worker edit on a later pass.
    sqlx::query("UPDATE processing_runs SET detail='Could not check the flow in Tdarr' WHERE id='tdarr:stock'")
        .execute(&t.pool).await.unwrap();
    singularr::processing::runs::pass(&deps, worker)
        .await
        .unwrap();
    let held = get().await.unwrap().unwrap();
    assert_eq!(held.detail.as_deref(), Some("Changed in Tdarr"));
    let (_, queue) = call(&app, "GET", "/api/v1/processing/queue", None).await;
    let hand = queue["classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["class"] == "hand")
        .unwrap();
    assert_eq!(hand["inTdarr"], 0);
    assert_eq!(hand["queued"][0]["id"], "tdarr:stock");
    assert!(held.act_id.is_none());
    let in_attention = || async {
        worker.read_setup().await.unwrap();
        controller::look(&t.pool, &st.journal, &st.settings, Some(path), worker)
            .await
            .unwrap();
        singularr::api::processing_flows::attention(&st)
            .await
            .unwrap()
            .iter()
            .any(|a| a.id == "flow-check-health")
    };
    assert!(in_attention().await);
    // A stale target or a check handed to the worker previously still blocks Restore.
    let stale = store::stock_use(
        &mut t.pool.acquire().await.unwrap(),
        "check-health",
        "tdarr",
        Some((last.version, "obsolete")),
    )
    .await
    .unwrap();
    assert!(stale.open && stale.blocks_restore);
    sqlx::query("UPDATE processing_runs SET handed_at=now() WHERE id='tdarr:stock'")
        .execute(&t.pool)
        .await
        .unwrap();
    let (status, _) = call(&app, "POST", &format!("{at}/restore"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    sqlx::query("UPDATE processing_runs SET handed_at=NULL WHERE id='tdarr:stock'")
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["apply"]["enabled"], false);
    assert_eq!(card["restore"]["enabled"], true, "{}", card["restore"]);
    let (status, _) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fake.writes(), before);

    let runtime = acts_runtime(&st);
    let (status, restored) = call(&app, "POST", &format!("{at}/restore"), None).await;
    runtime.stop().await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["state"], "available");
    assert!(!in_attention().await);
    assert!(
        singularr::processing::runs::hand_over(&deps, &held)
            .await
            .unwrap()
    );
    let ready = get().await.unwrap().unwrap();
    assert!(ready.detail.is_none());
    let (status, _) = call(&app, "POST", &format!("{at}/restore"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "an enqueue is in flight");
    st.outbox().send(ready.act_id.unwrap()).await.unwrap();
    let scans = fake
        .writes()
        .into_iter()
        .filter(|(_, _, id)| id == queue_path)
        .count();
    assert_eq!(scans, 1);

    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

/// Where no node runs the step runner, a flow with a step of it, its own or the compiler's join,
/// saves as a draft: the card and Apply refuse it with "Needs the step runner", and nothing is
/// written to Tdarr. `asr` is refused at save, at its field: no integration offers speech
/// recognition.
#[tokio::test]
async fn a_flow_with_a_runner_step_saves_as_a_draft_that_apply_refuses() {
    let Some(t) = TestDb::new("controller_draft").await else {
        return;
    };
    let dir = flows_folder("draft");
    let controller = dir.join("_controller.toml");
    let config = std::fs::read_to_string(&controller)
        .unwrap()
        .replace("launcher = \"/toolkit/run\"", "");
    std::fs::write(controller, config).unwrap();
    let path = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, Journal::new(), &fake, path);
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    // The folder's flow encodes its audio as Opus, in the step runner: it reads, as a draft.
    let (status, list) = call(&app, "GET", "/api/v1/processing/flows", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["controller"]["runner"], false, "{list}");
    assert_eq!(list["flows"][0]["key"], "convert-hevc", "{list}");
    assert_eq!(list["flows"][0]["draft"], true, "{list}");
    let (status, body) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let at = "/api/v1/processing/flows/convert-hevc";
    let (_, one) = call(&app, "GET", at, None).await;
    assert_eq!(one["cards"][0]["runs"], "tdarr", "{one}");
    assert_eq!(one["cards"][1]["runs"], "runner", "{one}");
    let mut flow = one["flow"].clone();
    let (status, saved) = call(&app, "PUT", at, Some(flow.clone())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["draft"], true);
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["apply"]["enabled"], false, "{card}");
    assert_eq!(card["apply"]["reason"], "Needs the step runner", "{card}");
    let (status, refused) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["detail"]
            .as_str()
            .unwrap()
            .contains("Needs the step runner"),
        "{refused}"
    );
    assert!(fake.writes().is_empty());
    // A step runner of another first number reads another run file: named, and not written for.
    let worker = st.engines.processor("tdarr").unwrap().clone();
    let install = async |version: &str| {
        *fake.step_runner.lock().unwrap() = Some(version.to_string());
        worker.read_setup().await.unwrap();
    };
    install("2.0.0").await;
    let (_, list) = call(&app, "GET", "/api/v1/processing/flows", None).await;
    assert_eq!(list["controller"]["runner"], false, "{list}");
    assert_eq!(list["controller"]["stepRunner"]["installed"], "2.0.0");
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(
        card["apply"]["reason"], "Tdarr has the step runner 2.0.0, and the flow needs 1.0.0",
        "{card}"
    );
    // The one this build offers: no draft, and Apply writes each step as its node.
    install("1.0.0").await;
    let (_, list) = call(&app, "GET", "/api/v1/processing/flows", None).await;
    assert_eq!(list["controller"]["runner"], true, "{list}");
    assert_eq!(list["flows"][0]["draft"], false, "{list}");
    let (status, applied) = {
        let runtime = acts_runtime(&st);
        let answer = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
        runtime.stop().await;
        answer
    };
    assert!(status.is_success(), "{applied}");
    // The nodes copied the plugins before the flow that needs one was written.
    let sent: Vec<String> = fake
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, body)| path.ends_with("sync-plugins") || body["data"]["mode"] == "insert")
        .map(|(path, _)| path.clone())
        .collect();
    assert_eq!(
        sent.iter().position(|p| p.ends_with("sync-plugins")),
        Some(0),
        "{sent:?}"
    );
    assert!(sent.len() > 1, "{sent:?}");
    let written = fake.doc(FLOWS, "singularr-convert-hevc").expect("the flow");
    let own: Vec<&Value> = written["flowPlugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["pluginName"] == "singularrStep")
        .collect();
    assert!(own.len() > 2, "{written}");
    for (i, node) in own.iter().enumerate() {
        assert_eq!(node["sourceRepo"], "Local");
        assert_eq!(node["version"], "1.0.0");
        assert_eq!(node["inputsDB"], json!({"step": i.to_string()}));
    }
    // It is gone from Tdarr: the flow is a draft again.
    *fake.step_runner.lock().unwrap() = None;
    worker.read_setup().await.unwrap();
    let (_, one) = call(&app, "GET", at, None).await;
    assert_eq!(one["draft"], true, "{one}");
    let before = fake.writes().len();
    // Language by speech is refused at its field.
    flow["steps"][1]["asr"] = json!(true);
    let (status, refused) = call(&app, "PUT", at, Some(flow.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["spot"],
        json!({"step": 2, "field": "asr"}),
        "{refused}"
    );
    // Audio Tdarr's own plugins make: the step runs on Tdarr, and without a launcher the native
    // form makes video and audio in one ffmpeg command, so no join is needed (S3 of #254): no
    // draft. Apply asks Tdarr's plugin catalog, which this worker does not offer; it is never
    // refused for the step runner.
    flow["steps"][1] = json!({"kind": "audio", "codec": "copy"});
    let (status, saved) = call(&app, "PUT", at, Some(flow.clone())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["draft"], false, "{saved}");
    assert_eq!(saved["cards"][1]["runs"], "tdarr", "{saved}");
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_ne!(card["apply"]["reason"], "Needs the step runner", "{card}");
    // Without the audio step nothing is joined: no draft.
    flow["steps"].as_array_mut().unwrap().remove(1);
    let (status, saved) = call(&app, "PUT", at, Some(flow)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["draft"], false, "{saved}");
    assert_eq!(fake.writes().len(), before);
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

/// An apply whose flow Tdarr refuses fails in Tdarr's words, and its libraries are never written:
/// no library runs a flow Tdarr did not take.
#[tokio::test]
async fn an_apply_whose_flow_tdarr_refuses_writes_no_library() {
    let Some(t) = TestDb::new("controller_refused").await else {
        return;
    };
    let dir = flows_folder("refused");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, journal.clone(), &fake, path);
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(path))
        .await
        .unwrap();
    allow_every_action(&st).await;
    fake.refuse_flows.store(true, Ordering::SeqCst);
    let app = routes::router(st.clone());
    let running = acts_runtime(&st);
    let (status, refused) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["code"], "singularr.refused");
    assert!(
        refused["detail"]
            .as_str()
            .is_some_and(|d| d.contains("Flow refused")),
        "{refused}"
    );
    // The flow's write went out once and was refused; no library was written.
    assert_eq!(
        fake.writes(),
        vec![(
            "insert".to_string(),
            FLOWS.to_string(),
            "singularr-convert-hevc".to_string()
        )]
    );
    assert!(
        fake.doc(LIBRARIES, "singularr-convert-hevc-media")
            .is_none()
    );
    // The libraries' acts were never enqueued: they go only once the flow is confirmed.
    let classes: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT action, error_class FROM acts ORDER BY id")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(
        classes,
        vec![("flow-write".to_string(), Some("refused".to_string()))]
    );
    // The card shows the apply that failed: the act, what it did and why.
    let (_, card) = call(
        &app,
        "GET",
        "/api/v1/processing/flows/convert-hevc/tdarr",
        None,
    )
    .await;
    assert_eq!(
        card["failed"]["label"], "Write of singularr-convert-hevc",
        "{card}"
    );
    assert_eq!(card["failed"]["reason"], "Flow refused");
    assert_eq!(card["failed"]["kind"], "apply");
    assert!(card["failed"]["act"].is_i64(), "{card}");
    let state: String = sqlx::query_scalar("SELECT state FROM processing_flow_applies")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(state, "failed");
    assert_eq!(events(&t.pool, acts::APPLY_FAILED).await.len(), 1);
    assert!(
        store::last_apply(&t.pool, "convert-hevc")
            .await
            .unwrap()
            .is_none()
    );

    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}

/// A flow applied, then an apply whose flow Tdarr keeps and whose library it refuses: the apply
/// fails, the card shows it with its act and reason, and the setup pass names that apply as what
/// changed the flow in Tdarr rather than put it down to Tdarr.
#[tokio::test]
async fn a_failed_apply_is_on_the_card_and_named_by_the_setup_pass() {
    let Some(t) = TestDb::new("controller_failed").await else {
        return;
    };
    let dir = flows_folder("failed");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, journal.clone(), &fake, path);
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(path))
        .await
        .unwrap();
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/convert-hevc";
    let running = acts_runtime(&st);
    let (status, applied) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let worker = st.engines.processor("tdarr").unwrap().clone();
    worker.read_setup().await.unwrap();
    let settings = st.settings.clone();
    controller::look(&t.pool, &journal, &settings, Some(path), &worker)
        .await
        .unwrap();

    // A new version under another name: its flow written, its libraries refused.
    std::fs::write(
        dir.join("convert-hevc.toml"),
        CONVERT.replace(
            "name = \"Convert to HEVC\"",
            "name = \"Convert to HEVC, second\"",
        ),
    )
    .unwrap();
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(path))
        .await
        .unwrap();
    fake.refuse_libraries.store(true, Ordering::SeqCst);
    let (status, refused) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    fake.refuse_libraries.store(false, Ordering::SeqCst);
    running.stop().await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let failed = store::last_failed_apply(&t.pool, "convert-hevc", "tdarr", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed.version, 2);
    let failure = failed.failure.clone().unwrap();
    assert_eq!(failure["reason"], "Library refused", "{failure}");
    assert!(
        failure["label"]
            .as_str()
            .is_some_and(|l| l.starts_with("Write of singularr-convert-hevc-")),
        "{failure}"
    );
    // The card: Degraded against the version applied before, the failed apply shown.
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["state"], "degraded", "{card}");
    assert_eq!(card["appliedVersion"], 1);
    assert_eq!(card["failed"]["id"], failed.id);
    assert_eq!(card["failed"]["act"], failure["act"]);
    assert_eq!(card["failed"]["reason"], "Library refused");
    // The setup pass: the change is the failed apply's, and the event names it.
    worker.read_setup().await.unwrap();
    assert_eq!(
        controller::look(&t.pool, &journal, &settings, Some(path), &worker)
            .await
            .unwrap(),
        1
    );
    let seen = events(&t.pool, controller::IN_TDARR).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body["apply"], failed.id);
    assert_eq!(seen[0].body["failure"]["reason"], "Library refused");

    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}

/// A Tdarr whose update merges lists item by item: a node added in Tdarr survives the update, so
/// Restore replaces the flow (removed, then inserted whole), and not while a run is open in its
/// libraries. A node removed in Tdarr comes back with the update alone.
#[tokio::test]
async fn restore_replaces_a_document_an_update_leaves_otherwise() {
    let Some(t) = TestDb::new("controller_replace").await else {
        return;
    };
    let dir = flows_folder("replace");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let fake = Arc::new(FakeTdarr::default());
    fake.merge_lists.store(true, Ordering::SeqCst);
    let st = state(&t.pool, journal.clone(), &fake, path);
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(path))
        .await
        .unwrap();
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/convert-hevc";
    let running = acts_runtime(&st);
    let (status, applied) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["state"], "available", "{applied}");
    let flow = fake.doc(FLOWS, "singularr-convert-hevc").unwrap();
    let nodes = flow["flowPlugins"].as_array().unwrap().len();

    // A node added in Tdarr: Degraded.
    let mut added = flow.clone();
    added["flowPlugins"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "added", "name": "Added in Tdarr", "pluginName": "checkFileSize"}));
    fake.put(FLOWS, added);
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(card["state"], "degraded", "{card}");

    // Even after a root move, Restore cannot remove the graph of an open run.
    open_run(
        &t.pool,
        "tdarr:r1",
        "/previous/root/convert-hevc/20261128T090000Z-1a2b3c4d/a.mkv",
    )
    .await;
    let before = fake.writes().len();
    let (status, refused) = call(&app, "POST", &format!("{at}/restore"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["detail"]
            .as_str()
            .is_some_and(|d| d.contains("Run open")),
        "{refused}"
    );
    let sent = fake.writes()[before..].to_vec();
    assert!(sent.iter().all(|(mode, ..)| mode == "update"), "{sent:?}");
    assert_eq!(
        fake.doc(FLOWS, "singularr-convert-hevc").unwrap()["flowPlugins"]
            .as_array()
            .unwrap()
            .len(),
        nodes + 1
    );

    // The run closed: Restore updates the flow, finds the node still there, and replaces it.
    close_run(&t.pool, "tdarr:r1").await;
    let before = fake.writes().len();
    let (status, restored) = call(&app, "POST", &format!("{at}/restore"), None).await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["state"], "available", "{restored}");
    let sent = fake.writes()[before..].to_vec();
    let flow_calls: Vec<&str> = sent
        .iter()
        .filter(|(_, collection, _)| collection == FLOWS)
        .map(|(mode, ..)| mode.as_str())
        .collect();
    assert_eq!(
        flow_calls,
        vec!["update", "removeOne", "insert"],
        "{sent:?}"
    );
    assert_eq!(fake.doc(FLOWS, "singularr-convert-hevc").unwrap(), flow);

    // A node removed in Tdarr: the update puts it back, nothing is replaced.
    let mut removed = flow.clone();
    removed["flowPlugins"].as_array_mut().unwrap().pop();
    fake.put(FLOWS, removed);
    let before = fake.writes().len();
    let (status, restored) = call(&app, "POST", &format!("{at}/restore"), None).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["state"], "available", "{restored}");
    let sent = fake.writes()[before..].to_vec();
    assert!(sent.iter().all(|(mode, ..)| mode == "update"), "{sent:?}");
    assert_eq!(fake.doc(FLOWS, "singularr-convert-hevc").unwrap(), flow);

    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}

/// A flow deleted: no longer in force, its libraries turned off at once, a library removed once
/// no run is open in its folder, the flow once no library is left; what is left goes on with
/// the setup pass. Refused while one of the actions it needs is read.
#[tokio::test]
async fn a_flow_deleted_turns_its_libraries_off_and_leaves_tdarr() {
    let Some(t) = TestDb::new("controller_delete").await else {
        return;
    };
    let dir = flows_folder("delete");
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let journal = Journal::new();
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, journal.clone(), &fake, path);
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(path))
        .await
        .unwrap();
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/convert-hevc";
    let running = acts_runtime(&st);
    let (status, applied) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{applied}");

    // While the flows folder is the source, a flow is deleted from its file, not here.
    let (status, pinned) = call(&app, "DELETE", at, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{pinned}");
    assert_eq!(pinned["code"], "singularr.flows_folder");
    let (status, imported) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");

    // One of the actions it needs read: refused, nothing removed.
    st.engines
        .access
        .set_actions(
            &t.pool,
            &journal,
            ACTOR,
            "tdarr",
            &[("flow-remove".to_string(), Access::Read)],
        )
        .await
        .unwrap();
    let before = fake.writes().len();
    let (status, refused) = call(&app, "DELETE", at, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(fake.writes().len(), before);
    assert!(
        store::flow(&t.pool, "convert-hevc")
            .await
            .unwrap()
            .is_some()
    );
    allow_every_action(&st).await;

    // An ambiguous parent must still be active if its libraries cannot be retired.
    let old = "convert-hevc-v0123abcd";
    let mut conn = t.pool.acquire().await.unwrap();
    store::save_flow(&mut conn, old, "Old flow", &json!({}), "h", "saved", ACTOR)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO processing_flow_applies
        (key,version,integration,flow,libraries,hash,applied_by,kind,state)
        VALUES ($1,1,'tdarr',$2,'[]','h',$3,'apply','applied')",
    )
    .bind(old)
    .bind(json!({"_id":"singularr-convert-hevc-v0123abcd"}))
    .bind(ACTOR)
    .execute(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    let (status, conflict) = call(&app, "DELETE", at, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert!(conflict["detail"].as_str().unwrap().contains("older flow"));
    assert!(
        store::flow(&t.pool, "convert-hevc")
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(fake.writes().len(), before);
    let mut conn = t.pool.acquire().await.unwrap();
    assert!(store::remove_flow(&mut conn, old, ACTOR).await.unwrap());
    drop(conn);

    // A run open in the media library's folder. Deleted: both libraries turned off at once, the
    // other one removed; the media library and the flow wait.
    let queued = "/srv/media/queue/convert-hevc/20261128T090000Z-1a2b3c4d/a.mkv";
    open_run(&t.pool, "tdarr:r1", queued).await;
    let (status, removed) = call(&app, "DELETE", at, None).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["read"], true);
    let steps: Vec<(&str, &str)> = removed["tdarr"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap(), s["step"].as_str().unwrap()))
        .collect();
    assert_eq!(
        steps,
        vec![
            ("singularr-convert-hevc-media", "waiting"),
            ("singularr-convert-hevc", "waiting"),
        ],
        "{removed}"
    );
    let media = fake.doc(LIBRARIES, "singularr-convert-hevc-media").unwrap();
    assert_eq!(media["processLibrary"], false, "{media}");
    assert!(fake.doc(LIBRARIES, "singularr-convert-hevc-lib").is_none());
    assert!(fake.doc(FLOWS, "singularr-convert-hevc").is_some());
    // No longer in force: not listed, not found.
    let (_, list) = call(&app, "GET", "/api/v1/processing/flows", None).await;
    assert!(
        list["flows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["key"] != "convert-hevc"),
        "{list}"
    );
    let (status, _) = call(&app, "GET", at, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(events(&t.pool, controller::REMOVED).await.len(), 1);

    // The run closed: the setup pass carries the removal on, the library first, then the flow.
    close_run(&t.pool, "tdarr:r1").await;
    let worker = st.engines.processor("tdarr").unwrap().clone();
    for _ in 0..2 {
        let sent = controller::carry_removals(&t.pool, &journal, &st.engines, &worker)
            .await
            .unwrap();
        assert_eq!(sent, 1);
        let open: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM acts WHERE state IN ('pending', 'sending', 'sent') ORDER BY id",
        )
        .fetch_all(&t.pool)
        .await
        .unwrap();
        for id in open {
            outbox::rested(
                &t.pool,
                id,
                Duration::from_secs(10),
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        }
    }
    running.stop().await;
    assert!(
        fake.doc(LIBRARIES, "singularr-convert-hevc-media")
            .is_none()
    );
    assert!(fake.doc(FLOWS, "singularr-convert-hevc").is_none());
    assert_eq!(
        controller::carry_removals(&t.pool, &journal, &st.engines, &worker)
            .await
            .unwrap(),
        0,
        "Tdarr holds nothing of it"
    );

    // A save of the key brings it back.
    let folder = flows::read_folder(path);
    let flow = folder.flows[0].1.clone();
    flows::save(&t.pool, &journal, &flow, "saved", ACTOR)
        .await
        .unwrap();
    assert!(
        store::flow(&t.pool, "convert-hevc")
            .await
            .unwrap()
            .is_some()
    );

    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}

/// A controller file that pins the queue roots, with other roots saved in Settings, and then does
/// not parse (a typo) keeps its pin: no root is in force, the saved ones neither. The roots stay
/// the file's in the settings and a save of them is refused; the card and Apply say why, and
/// Apply writes and removes nothing: the libraries of the file's roots stay in Tdarr (#254 S2,
/// review 1, note 2).
#[tokio::test]
async fn a_controller_file_that_does_not_read_keeps_its_pin_and_apply_removes_nothing() {
    use singularr::processing::setup;
    use singularr::settings::{INSTANCE, store as settings_store};
    let Some(t) = TestDb::new("controller_unread").await else {
        return;
    };
    let dir = flows_folder("unread");
    std::fs::remove_file(dir.join("convert-hevc.toml")).unwrap();
    let controller = dir.join("_controller.toml");
    let text = std::fs::read_to_string(&controller)
        .unwrap()
        .replace("launcher = \"/toolkit/run\"", "");
    std::fs::write(&controller, &text).unwrap();
    let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, Journal::new(), &fake, path);
    // Queue roots saved in Settings before the file pinned them.
    let other = json!([{"id": "other", "path": "/srv/other/queue", "cache": "/srv/other/cache"}]);
    let mut conn = t.pool.acquire().await.unwrap();
    settings_store::put(&mut conn, INSTANCE, setup::ROOTS, &other, ACTOR)
        .await
        .unwrap();
    drop(conn);
    st.settings.reload(&t.pool).await.unwrap();
    allow_every_action(&st).await;
    let app = routes::router(st.clone());
    let at = "/api/v1/processing/flows/check-health";
    let (status, body) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/import",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{body}");
    let health = json!({"key": "check-health", "name": "Check health",
        "steps": [{"kind": "verify", "health": "quick"}], "output": {"to": "check_only"}});
    let (status, saved) = call(&app, "PUT", at, Some(health)).await;
    assert!(status.is_success(), "{saved}");
    // Applied with the file's roots: a library for each.
    let running = acts_runtime(&st);
    let (status, applied) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let libraries = ["singularr-check-health-media", "singularr-check-health-lib"];
    for id in libraries {
        assert!(fake.doc(LIBRARIES, id).is_some(), "{id}");
    }

    // A typo in the file: it does not parse.
    std::fs::write(&controller, text.replacen("[[root]]", "[[root]", 1)).unwrap();
    let folder = flows::setup(Some(path), &st.settings, false).await;
    assert!(
        folder
            .controller
            .as_ref()
            .is_none_or(|c| c.roots.is_empty()),
        "no root is in force, the saved ones neither: {:?}",
        folder.controller
    );
    let file = format!("{path}/_controller.toml");
    let (status, view) = call(&app, "GET", "/api/v1/settings", None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let roots = view["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["groups"].as_array().unwrap().iter())
        .flat_map(|g| g["fields"].as_array().unwrap().iter())
        .find(|f| f["key"] == setup::ROOTS)
        .unwrap();
    assert_eq!(
        (
            &roots["value"],
            &roots["source"],
            &roots["file"],
            &roots["editable"]
        ),
        (&json!([]), &json!("file"), &json!(file), &json!(false))
    );
    let (status, refused) = call(
        &app,
        "PATCH",
        "/api/v1/settings",
        Some(json!({"values": { setup::ROOTS: other }})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        refused["errors"][setup::ROOTS],
        json!(format!("Set by the file {file}"))
    );
    // The card and Apply say why; Apply writes and removes nothing.
    let why = "_controller.toml in the flows folder could not be read";
    let before = fake.writes();
    let (_, card) = call(&app, "GET", &format!("{at}/tdarr"), None).await;
    assert_eq!(
        (&card["apply"]["enabled"], &card["writtenError"]),
        (&json!(false), &json!(why)),
        "{card}"
    );
    let (status, refused) = call(&app, "POST", &format!("{at}/apply"), Some(json!({}))).await;
    running.stop().await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["detail"], json!(format!("{why}.")), "{refused}");
    assert_eq!(fake.writes(), before, "nothing written or removed");
    for id in libraries {
        assert!(fake.doc(LIBRARIES, id).is_some(), "{id} stays");
    }
    let _ = std::fs::remove_dir_all(&dir);
    t.drop_db().await;
}
