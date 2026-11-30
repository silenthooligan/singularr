//! Database-backed tests of the processing controller's runs (parts P4 and P5): a plan, a run
//! started from Process, staged into its run folder (run.json schema 2, the link), handed to a fake
//! Tdarr that keeps its records, followed through Tdarr's record, the worker on it and the evidence
//! the test plays into the run folder in the toolkit's shapes (contract 2, T1), to its hand-back; a
//! failure in Tdarr, its retry, a cancel that closes and removes the run folder, a run lost by
//! Tdarr; a source an open run holds; `enqueue` read-only stopping a run at staged. The options
//! the Send to processing dialog reads for the worker: every flow in force with the plan's verdict
//! for the file and whether a run of it would start now (part P6). The hand-back
//! (P5) against a fake Radarr and Sonarr that rename an imported file their own way: the planned
//! name and group from the managers' parse and scores, made again from the output's streams; the
//! identity check by the file on disk; the manual import of a movie and of episodes (busy, then
//! done, confirmed by the output's size and fingerprint; nothing imported, then a retry); Sonarr's
//! map of an episode file; the profile change and its bounds; an output placed in place; a
//! refusal that keeps the run folder; a cancel during the hand-back.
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

const RADARR: &str = "http://10.0.0.61:7878";
const SONARR: &str = "http://10.0.0.61:8989";
/// The movie and the series as the fake managers number them.
const MOVIE: i64 = 123;
const SERIES: i64 = 77;

/// A Tdarr that keeps what it is sent (cruddb's documents, scan-files' records) and answers the
/// nodes and the reports the test sets; beside it a Radarr and a Sonarr ([`FakeArr`]).
#[derive(Default)]
struct FakeTdarr {
    docs: Mutex<BTreeMap<(String, String), Value>>,
    calls: Mutex<Vec<(String, Value)>>,
    nodes: Mutex<Value>,
    /// The nodes cannot be read: the connection is refused.
    nodes_down: Mutex<bool>,
    reports: Mutex<Value>,
    arr: FakeArr,
}

/// A Radarr (port 7878) and a Sonarr (port 8989): the file records of a title (none set: the
/// manager does not answer for it), a movie's record, a series' episodes, a parse that scores a
/// name by its release group, the manual imports posted (a command the test moves on), the
/// movie changes put.
#[derive(Default)]
struct FakeArr {
    files: Mutex<BTreeMap<i64, Vec<Value>>>,
    movies: Mutex<BTreeMap<i64, Value>>,
    episodes: Mutex<Vec<Value>>,
    scores: Mutex<BTreeMap<String, i64>>,
    parses: Mutex<Vec<String>>,
    commands: Mutex<BTreeMap<i64, Value>>,
    posts: Mutex<Vec<Value>>,
    puts: Mutex<Vec<(String, Value)>>,
}

fn query_of(url: &reqwest::Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

impl FakeArr {
    /// The release group a name ends with: `-[GRP]` or `-GRP`.
    fn group_of(name: &str) -> String {
        let tail = name.rsplit('-').next().unwrap_or_default();
        tail.trim_matches(|c| c == '[' || c == ']').to_string()
    }

    /// A rescan observes the library entry already installed by the worker. The manager
    /// fixture never copies or renames media.
    fn finish_scan(&self, act: &outbox::Act) {
        let request = &act.request;
        let destination = request["writer"]["destination"].as_str().unwrap();
        let size = std::fs::metadata(destination).unwrap().len();
        let title = request["title"].as_i64().unwrap();
        let file = &request["file"];
        let id = 990 + title;
        let name = Path::new(destination)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        self.files.lock().unwrap().insert(title, vec![json!({"id":id,"path":destination,"relativePath":name,
            "size":size,"releaseGroup":file["releaseGroup"],"quality":file["quality"],"sceneName":null})]);
        if let Some(episodes) = file["episodeIds"].as_array() {
            for record in self.episodes.lock().unwrap().iter_mut() {
                if episodes.contains(&record["id"]) {
                    record["episodeFileId"] = json!(id);
                    record["hasFile"] = json!(true);
                }
            }
        }
        self.commands
            .lock()
            .unwrap()
            .get_mut(&act.result.as_ref().unwrap()["command"].as_i64().unwrap())
            .unwrap()["status"] = json!("completed");
    }

    fn send(&self, url: &reqwest::Url, req: &OutRequest) -> Result<OutResponse, String> {
        let path = url.path().to_string();
        let sonarr = url.port() == Some(8989);
        let body: Value = match &req.body {
            Body::Json(text) => serde_json::from_str(text).map_err(|e| e.to_string())?,
            _ => Value::Null,
        };
        let id_of = |key: &str| query_of(url, key).and_then(|v| v.parse::<i64>().ok());
        match (req.method, path.as_str()) {
            (Method::Get, "/api/v3/system/status") => {
                ok(json!({"appName": "Radarr", "version": "7.0"}).to_string())
            }
            (Method::Get, "/api/v3/moviefile" | "/api/v3/episodefile") => {
                let title = id_of("movieId").or(id_of("seriesId")).unwrap_or(0);
                match self.files.lock().unwrap().get(&title) {
                    Some(files) => ok(Value::Array(files.clone()).to_string()),
                    None => Err(format!("no answer for {path}")),
                }
            }
            (Method::Get, "/api/v3/episode") => {
                let season = id_of("seasonNumber");
                let episodes = self
                    .episodes
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| season.is_none_or(|s| e["seasonNumber"].as_i64() == Some(s)))
                    .cloned()
                    .collect();
                ok(Value::Array(episodes).to_string())
            }
            (Method::Get, "/api/v3/qualityprofile") => {
                ok(json!([{"id": 1, "name": "HD-1080p"}, {"id": 8, "name": "UHD-4K"}]).to_string())
            }
            (Method::Get, "/api/v3/parse") => {
                let title = query_of(url, "title").unwrap_or_default();
                self.parses.lock().unwrap().push(title.clone());
                let score = self
                    .scores
                    .lock()
                    .unwrap()
                    .get(&Self::group_of(&title))
                    .copied()
                    .unwrap_or(0);
                let quality = json!({"quality": {"id": 7, "name": "Bluray-1080p", "source": "bluray", "resolution": 1080},
                                     "revision": {"version": 1, "real": 0, "isRepack": false}});
                let mut answer = json!({"title": title, "customFormatScore": score,
                    "customFormats": [{"id": 1, "name": format!("Group {}", Self::group_of(&title))}],
                    "languages": [{"id": 1, "name": "English"}]});
                if sonarr {
                    answer["series"] = json!({"id": SERIES});
                    answer["parsedEpisodeInfo"] = json!({"quality": quality});
                } else {
                    answer["movie"] = json!({"id": MOVIE});
                    answer["parsedMovieInfo"] = json!({"quality": quality});
                }
                ok(answer.to_string())
            }
            (Method::Get, p) if p.starts_with("/api/v3/movie/") => {
                let id: i64 = p.trim_start_matches("/api/v3/movie/").parse().unwrap_or(0);
                match self.movies.lock().unwrap().get(&id) {
                    Some(m) => ok(m.to_string()),
                    None => Ok(OutResponse {
                        status: 404,
                        headers: Vec::new(),
                        body: Vec::new(),
                    }),
                }
            }
            (Method::Get, p) if p.starts_with("/api/v3/command/") => {
                let id: i64 = p
                    .trim_start_matches("/api/v3/command/")
                    .parse()
                    .unwrap_or(0);
                match self.commands.lock().unwrap().get(&id) {
                    Some(c) => ok(c.to_string()),
                    None => Ok(OutResponse {
                        status: 404,
                        headers: Vec::new(),
                        body: Vec::new(),
                    }),
                }
            }
            (Method::Post, "/api/v3/command") => {
                self.posts.lock().unwrap().push(body.clone());
                let mut commands = self.commands.lock().unwrap();
                let id = 70 + commands.len() as i64;
                let c = json!({"id": id, "name": body["name"], "status": "queued", "body": body});
                commands.insert(id, c.clone());
                ok(c.to_string())
            }
            (Method::Put, p) if p.starts_with("/api/v3/movie/") => {
                let id: i64 = p.trim_start_matches("/api/v3/movie/").parse().unwrap_or(0);
                self.puts.lock().unwrap().push((
                    format!("{p}?{}", url.query().unwrap_or_default()),
                    body.clone(),
                ));
                self.movies.lock().unwrap().insert(id, body.clone());
                ok(body.to_string())
            }
            _ => Err(format!("no answer for {} {path}", req.method.as_str())),
        }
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
        if matches!(url.port(), Some(7878 | 8989)) {
            return self.arr.send(&url, req);
        }
        let path = url.path().to_string();
        if req.method == Method::Get {
            return match path.as_str() {
                "/api/v2/status" => ok(json!({"status": "good", "version": "3.10.00"}).to_string()),
                "/api/v2/get-nodes" if *self.nodes_down.lock().unwrap() => {
                    Err(singularr::core::outbound::UNREACHABLE.to_string())
                }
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
    worker: std::process::Child,
}

impl Place {
    fn new(test: &str) -> Place {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let top = std::env::temp_dir().join(format!("singularr-runs-{test}-{nanos:x}"));
        for d in [
            "media/movies/Film (2001)",
            "media/shows",
            "media/hush/queue",
            "flows",
        ] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        let ipc = top.join("ipc");
        std::fs::create_dir(&ipc).unwrap();
        let roots = top.join("roots.json");
        let selected = json!({
            "libraries": [top.join("media/movies"), top.join("media/shows")],
            "staging": [top.join("media/hush/queue")],
        });
        std::fs::write(&roots, selected.to_string()).unwrap();
        let socket = ipc.join("writer.sock");
        let mut worker = std::process::Command::new(env!("CARGO_BIN_EXE_singularrd"))
            .arg("placement-worker")
            .env_clear()
            .env("TOKIO_WORKER_THREADS", "1")
            .env("SINGULARR_PLACEMENT_CONFIG", roots)
            .env("SINGULARR_PLACEMENT_SOCKET", &socket)
            .spawn()
            .unwrap();
        for _ in 0..150 {
            if socket.exists() {
                break;
            }
            assert!(
                worker.try_wait().unwrap().is_none(),
                "placement worker exited"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(socket.exists(), "placement worker socket");
        Place { top, worker }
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
        let _ = self.worker.kill();
        let _ = self.worker.wait();
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// A second of picture and sound under the library's name, made with ffmpeg's test sources.
fn make_movie(path: &str) -> bool {
    make_movie_with_picture(path, "testsrc2=size=320x240:rate=25:duration=1")
}

fn make_movie_with_picture(path: &str, picture: &str) -> bool {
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
            picture,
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
        ("RADARR_URL", RADARR),
        ("RADARR_API_KEY", "k"),
        ("SONARR_URL", SONARR),
        ("SONARR_API_KEY", "k"),
        ("SINGULARR_FLOWS", flows),
    ]);
    let mut config = Config::from(&env).unwrap();
    config.placement_socket = Some(
        Path::new(flows)
            .parent()
            .unwrap()
            .join("ipc/writer.sock")
            .to_string_lossy()
            .into_owned(),
    );
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration("tdarr", TDARR, singularr::engines::tdarr::calls())
        .unwrap();
    for (id, base, kind) in [
        ("radarr", RADARR, singularr::core::config::ArrKind::Radarr),
        ("sonarr", SONARR, singularr::core::config::ArrKind::Sonarr),
    ] {
        allow
            .allow_integration(id, base, singularr::engines::arr::calls(kind))
            .unwrap();
    }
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
    // The output the toolkit left in the run folder: what the hand-back imports.
    if ok {
        std::fs::create_dir_all(format!("{folder}/work")).unwrap();
        std::fs::write(&output, vec![7u8; 1234]).unwrap();
    }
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

/// The toolkit's result of a run that made its output, with the output's streams as it probed
/// them.
fn result_with_streams(folder: &str, streams: Value) {
    result(folder, true, None);
    let path = Path::new(folder).join("result.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let output = doc["output"]["path"].as_str().unwrap();
    assert!(make_movie(output));
    doc["output"]["size"] = json!(std::fs::metadata(output).unwrap().len());
    doc["output"]["streams"] = streams;
    std::fs::write(&path, doc.to_string()).unwrap();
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
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&place.source(), size)]);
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

    // A reachable worker serving another library must explain the mount mismatch before enqueue.
    let other = Place::new("other-library");
    let socket = std::path::PathBuf::from(place.at("ipc/writer.sock"));
    let original_socket = socket.with_extension("saved");
    std::fs::rename(&socket, &original_socket).unwrap();
    std::os::unix::fs::symlink(other.at("ipc/writer.sock"), &socket).unwrap();
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["canRun"], false, "{plan}");
    assert!(
        plan["why"].as_str().unwrap().contains("selected libraries"),
        "{plan}"
    );
    let mut refused_start = ask.clone();
    refused_start["service"] = json!("tdarr");
    let (status, refusal) =
        call(&app, "POST", "/api/v1/processing/runs", Some(refused_start)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["plan"]["why"], plan["why"], "{refusal}");
    std::fs::remove_file(&socket).unwrap();
    std::fs::rename(&original_socket, &socket).unwrap();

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
    assert!(
        std::fs::symlink_metadata(&queue_path)
            .unwrap()
            .file_type()
            .is_file()
    );
    assert_eq!(
        std::fs::read(&queue_path).unwrap(),
        std::fs::read(place.source()).unwrap()
    );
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
    // The manager's ids, with its name for the hand-back's words.
    for (key, value) in [
        ("integration", json!("radarr")),
        ("type", json!("radarr")),
        ("movie", json!(123)),
        ("file", json!(456)),
    ] {
        assert_eq!(doc["manager"][key], value, "{}", doc["manager"]);
    }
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
    result_with_streams(&folder, json!([]));
    let worker_result: Value =
        serde_json::from_slice(&std::fs::read(Path::new(&folder).join("result.json")).unwrap())
            .unwrap();
    let output_size = worker_result["output"]["size"].as_i64().unwrap();
    fake.record(
        &queue_path,
        "singularr-convert-hevc-plex",
        "Not required",
        Some("F1"),
    );
    fake.worker(None);
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "handing_back", "{:?}", run.detail);
    assert_eq!(run.output_size, Some(output_size));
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

    // Cancelling after a worker produced a file preserves the only available output.
    let (status, canceled) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{canceled}");
    assert_eq!(canceled["state"], json!("cancelled"));
    let output = run.output_path.as_deref().unwrap();
    assert_eq!(std::fs::metadata(output).unwrap().len(), output_size as u64);
    let (_, closed) = call(&app, "GET", &format!("/api/v1/processing/runs/{id}"), None).await;
    assert_eq!(closed["controller"]["run"]["folderRemoved"], json!(false));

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
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&place.source(), size)]);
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

    // Tdarr cannot be read for a cancel: one sentence, no host or path. Nothing changes.
    *fake.nodes_down.lock().unwrap() = true;
    let (status, unread) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/cancel"),
        None,
    )
    .await;
    *fake.nodes_down.lock().unwrap() = false;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{unread}");
    assert_eq!(unread["detail"], json!("Could not reach the worker."));
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!((run.state.as_str(), run.cancel_asked_at), ("waiting", None));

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

/// Three flows beside Convert to HEVC, none of which takes the test's file: one for HEVC alone,
/// one for Sonarr's files alone, one whose check skips a file under 1 GiB.
const MORE_FLOWS: [(&str, &str); 3] = [
    (
        "from-hevc.toml",
        r#"
[flow]
key = "from-hevc"
name = "From HEVC"
applies = { file = { video_codec = ["H265"] } }

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }

[output]
to = "manager"
"#,
    ),
    (
        "sonarr-only.toml",
        r#"
[flow]
key = "sonarr-only"
name = "Sonarr only"
managers = ["sonarr"]

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }

[output]
to = "manager"
"#,
    ),
    (
        "tiny-skip.toml",
        r#"
[flow]
key = "tiny-skip"
name = "Tiny skip"

[[step]]
kind = "check"
when = { file = { max_size_gb = 1.0 } }
then = "skip"
reason = "At most 1 GiB"

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }

[output]
to = "manager"
"#,
    ),
];

/// The options of the Send to processing dialog for the worker: every flow in force with the
/// plan's verdict for the file (its managers, its `applies`, a check that skips it) and whether a
/// run of it would start now: Apply, an open run of the source (the plan says the same), Tdarr's
/// `enqueue` with write access. The one that would start comes first.
#[tokio::test]
async fn the_worker_s_options_are_the_flows_in_force_with_their_verdicts() {
    let Some(t) = TestDb::new("controller_options").await else {
        return;
    };
    let place = Place::new("options");
    if !make_movie(&place.source()) {
        t.drop_db().await;
        return;
    }
    write_flows(&place);
    for (file, text) in MORE_FLOWS {
        std::fs::write(place.top.join("flows").join(file), text).unwrap();
    }
    catalog(&t.pool, &place).await;
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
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
    let asked = format!(
        "/api/v1/processing/options?title=movie-603&file={}&service=tdarr",
        singularr::core::outbound::encode_component(NAME)
    );
    let of = |answer: &Value, key: &str| {
        answer["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["flow"] == key)
            .cloned()
            .unwrap_or_else(|| panic!("{key} is among the options: {answer}"))
    };
    let keys = |answer: &Value| -> Vec<String> {
        answer["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["flow"].as_str().unwrap().to_string())
            .collect()
    };

    // Before Apply: every flow in force, Convert to HEVC first. It takes the file and needs Apply;
    // the others say why they do not take it.
    let (status, options) = call(&app, "GET", &asked, None).await;
    assert_eq!(status, StatusCode::OK, "{options}");
    assert_eq!(
        options["service"],
        json!({"id": "tdarr", "name": "Tdarr", "access": "act", "offers": true})
    );
    assert_eq!(
        (&options["canSend"], &options["why"], &options["dualAudio"]),
        (&json!(true), &json!(null), &json!(["eng"]))
    );
    assert_eq!(options["file"]["name"], json!(NAME));
    assert_eq!(
        keys(&options),
        ["convert-hevc", "from-hevc", "sonarr-only", "tiny-skip"]
    );
    let hevc = of(&options, "convert-hevc");
    assert_eq!(
        (
            &hevc["fits"],
            &hevc["wouldSend"],
            &hevc["reason"],
            &hevc["why"]
        ),
        (
            &json!(true),
            &json!(false),
            &json!("not_applied"),
            &json!("Needs Apply")
        )
    );
    assert_eq!(
        (&hevc["label"], &hevc["version"], &hevc["steps"]),
        (
            &json!("Convert to HEVC"),
            &json!(1),
            &json!(["Check", "Video", "Audio", "Verify"])
        )
    );
    // Its audio step keeps what the flow sets: no languages of its own.
    assert_eq!(hevc["audio"], json!({"languages": null}));
    assert_eq!((&hevc["runs"], &hevc["openRun"]), (&json!(0), &json!(null)));
    for (key, unfit) in [
        ("from-hevc", "Does not apply: H.264"),
        ("sonarr-only", "Does not apply: Radarr"),
        ("tiny-skip", "Not needed: At most 1 GiB"),
    ] {
        let o = of(&options, key);
        assert_eq!(
            (&o["fits"], &o["unfit"], &o["wouldSend"]),
            (&json!(false), &json!(unfit), &json!(false)),
            "{key}"
        );
        assert_eq!(o["audio"], json!(null), "{key}: no audio step");
    }

    // Applied: a run of it would start.
    let (status, applied) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    let (_, options) = call(&app, "GET", &asked, None).await;
    let hevc = of(&options, "convert-hevc");
    assert_eq!(
        (
            &hevc["fits"],
            &hevc["wouldSend"],
            &hevc["reason"],
            &hevc["why"]
        ),
        (&json!(true), &json!(true), &json!(null), &json!(null))
    );
    assert_eq!(keys(&options)[0], "convert-hevc");

    // Started: the source is held, in the options and in the plan alike.
    let start = json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc",
                       "service": "tdarr"});
    let (status, started) =
        call(&app, "POST", "/api/v1/processing/runs", Some(start.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    let (_, options) = call(&app, "GET", &asked, None).await;
    let hevc = of(&options, "convert-hevc");
    assert_eq!(
        (&hevc["wouldSend"], &hevc["reason"], &hevc["openRun"]),
        (&json!(false), &json!("already_staged"), &json!(id))
    );
    assert_eq!(hevc["why"], json!("The file has an open run"));
    let mut ask = start.clone();
    ask.as_object_mut().unwrap().remove("service");
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask)).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (&plan["canRun"], &plan["why"]),
        (&json!(false), &json!("The file has an open run"))
    );
    let (status, again) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(
        (&again["code"], &again["run"]),
        (&json!("singularr.already_staged"), &json!(id))
    );

    // Canceled, and Tdarr's `enqueue` read-only: a run would stop at staged, so none would start.
    let (status, canceled) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{canceled}");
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
    let (_, options) = call(&app, "GET", &asked, None).await;
    let hevc = of(&options, "convert-hevc");
    assert_eq!(
        (&hevc["wouldSend"], &hevc["reason"], &hevc["why"]),
        (
            &json!(false),
            &json!("read_only"),
            &json!("Needs write access to Tdarr")
        )
    );
    assert_eq!(options["service"]["access"], json!("read"));

    // No such service: no options.
    let (status, _) = call(
        &app,
        "GET",
        &asked.replace("service=tdarr", "service=tdarr2"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    acts.stop().await;
    t.drop_db().await;
}

#[tokio::test]
async fn an_installed_flow_without_verify_stops_before_encoding() {
    let Some(t) = TestDb::new("controller_missing_verify").await else {
        return;
    };
    let place = Place::new("missing-verify");
    assert!(make_movie(&place.source()));
    write_flows(&place);
    let flow = FLOW.replace("[[step]]\nkind = \"verify\"\nhealth = \"quick\"\n", "");
    std::fs::write(place.top.join("flows/convert-hevc.toml"), flow).unwrap();
    catalog(&t.pool, &place).await;
    let fake = Arc::new(FakeTdarr::default());
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(&place.at("flows")))
        .await
        .unwrap();
    st.engines
        .access
        .set(&st.pool, &st.journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
    let acts = acts_runtime(&st);
    let app = routes::router(st);
    let (status, applied) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    let opts = format!(
        "/api/v1/processing/options?title=movie-603&file={}&service=tdarr",
        singularr::core::outbound::encode_component(NAME)
    );
    let (_, options) = call(&app, "GET", &opts, None).await;
    let option = &options["options"][0];
    assert_eq!(option["wouldSend"], false);
    assert_eq!(option["reason"], "flow_needs_update");
    let why = option["why"].as_str().unwrap();
    assert!(why.contains("Add a Verify step"));
    let mut ask = json!({"title":"movie-603","file":NAME,"flow":"convert-hevc"});
    let (_, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(plan["canRun"], false);
    assert_eq!(plan["why"], why);
    ask["service"] = json!("tdarr");
    let (status, _) = call(&app, "POST", "/api/v1/processing/runs", Some(ask)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_runs WHERE controller")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    acts.stop().await;
    t.drop_db().await;
}

// The hand-back (part P5) --------------------------------------------------------------------

/// The engines over the fake transport alone, for a test that needs no database.
fn engines_over(fake: &Arc<FakeTdarr>) -> Arc<EngineSet> {
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("RADARR_URL", RADARR),
        ("RADARR_API_KEY", "k"),
        ("SONARR_URL", SONARR),
        ("SONARR_API_KEY", "k"),
    ]);
    let config = Config::from(&env).unwrap();
    let mut allow = Allowlist::default();
    for (id, base, kind) in [
        ("radarr", RADARR, singularr::core::config::ArrKind::Radarr),
        ("sonarr", SONARR, singularr::core::config::ArrKind::Sonarr),
    ] {
        allow
            .allow_integration(id, base, singularr::engines::arr::calls(kind))
            .unwrap();
    }
    let out = Outbound::with_transport(allow, fake.clone());
    Arc::new(EngineSet::from_config(&config, &out))
}

const NAMED: &str = r#"
[flow]
key = "convert-named"
name = "Convert named"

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
name = { movie = "{title} ({year}) {edition}[{quality}][{hdr}][{audio}][{video} HUSH]-[{group}]", episode = "{title} - S{season}E{episode} - {episode_title} [{quality}][{audio}][{video} HUSH]-[{group}]" }
group = ["SHH", "source", "SHT"]
to = "manager"
import_mode = "copy"
"#;

fn movie_facts() -> singularr_core::flow::run::Facts {
    singularr_core::flow::run::Facts {
        name: NAME.to_string(),
        release: singularr_core::release::parse(NAME),
        width: Some(1920),
        height: Some(1080),
        kind: Some(singularr_core::flow::Kind::Movie),
        ..Default::default()
    }
}

/// The source's file record as the manager holds it.
fn source_record(path: &str, size: u64) -> Value {
    json!({"id": 456, "path": path, "relativePath": NAME, "size": size, "releaseGroup": "GRP",
           "customFormatScore": 1200, "customFormats": [{"id": 103, "name": "MA"}],
           "quality": {"quality": {"id": 7, "name": "Bluray-1080p"}}, "languages": [{"id": 1, "name": "English"}]})
}

/// The group a plan gives the output: each entry in order as the manager parses and scores the
/// name it gives, the source's own group kept when it scores at least as high as the source, else
/// the last resort; each name parsed once.
#[tokio::test]
async fn the_planned_group_is_the_source_s_when_it_scores_as_high_else_the_last_resort() {
    use singularr::processing::handback::{SourceOf, name_output};
    let fake = Arc::new(FakeTdarr::default());
    let engines = engines_over(&fake);
    let radarr = engines.arr("radarr").unwrap().clone();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record("/m/Film (2001)/x.mkv", 100)]);
    for (g, s) in [("SHH", 700), ("GRP", 1200), ("SHT", 2200)] {
        fake.arr.scores.lock().unwrap().insert(g.to_string(), s);
    }
    let flow = singularr_core::flow::Flow::from_toml(NAMED).unwrap();
    let facts = movie_facts();
    let plan = singularr_core::flow::run::plan(&flow, &facts, &Default::default()).unwrap();
    let own = vec!["SHH".to_string(), "SHT".to_string(), "SHR".to_string()];
    let editions = Vec::new();
    let source = SourceOf {
        kind: singularr_core::flow::Kind::Movie,
        title_id: Some(MOVIE),
        file_id: Some(456),
        file: NAME,
        title: "Film",
        year: Some(2001),
        season: None,
        episodes: &[],
        quality: Some("Bluray-1080p"),
        formats: &[],
        group: Some("GRP"),
        score: None,
        names: Vec::new(),
        editions: &editions,
        dynamic_range: None,
        facts: &facts,
        probe: None,
        language: Some("eng"),
        own: &own,
    };
    let n = name_output(Some(&radarr), &flow, &plan, &source)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.group.as_deref(), Some("GRP"));
    assert_eq!(n.name, "Film (2001) [BluRay-1080p][Opus][HEVC HUSH]-[GRP]");
    assert_eq!(
        n.source.score,
        Some(1200),
        "the source's score as the manager holds it now"
    );
    let verdicts: Vec<&str> = n.tried.iter().map(|t| t.verdict.as_str()).collect();
    assert_eq!(verdicts, ["below", "chosen"]);
    assert_eq!(n.tried[0].score, Some(700));
    assert_eq!(fake.arr.parses.lock().unwrap().len(), 2, "each name once");
    assert_eq!(n.languages, Some(json!([{"id": 1, "name": "English"}])));
    assert_eq!(n.quality.as_ref().unwrap()["quality"]["id"], json!(7));
    // The source's own group scoring lower too: the last resort.
    fake.arr
        .scores
        .lock()
        .unwrap()
        .insert("GRP".to_string(), 1100);
    fake.arr.parses.lock().unwrap().clear();
    let n = name_output(Some(&radarr), &flow, &plan, &source)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n.group.as_deref(), Some("SHT"));
    let verdicts: Vec<&str> = n.tried.iter().map(|t| t.verdict.as_str()).collect();
    assert_eq!(verdicts, ["below", "below", "last_resort"]);
    assert_eq!(fake.arr.parses.lock().unwrap().len(), 3);
}

/// The hand back names `{hdr}` from the output's HDR facts in result.json: the plan named no HDR
/// (the catalog knew no dynamic range of the source), the output is PQ with BT.2020 and HDR10+ on
/// its first frame, so the name says HDR10Plus and the group is chosen again over Radarr's parse of
/// each name made again; a Dolby Vision record puts DV before it; streams without the facts (a
/// toolkit before them) leave the HDR as the plan had it.
#[tokio::test]
async fn the_output_s_hdr_facts_name_its_hdr_and_the_group_is_chosen_again() {
    use singularr::processing::handback::{SourceOf, name_output, naming_now};
    let fake = Arc::new(FakeTdarr::default());
    let engines = engines_over(&fake);
    let radarr = engines.arr("radarr").unwrap().clone();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record("/m/Film (2001)/x.mkv", 100)]);
    for (g, s) in [("SHH", 700), ("GRP", 1200), ("SHT", 2200)] {
        fake.arr.scores.lock().unwrap().insert(g.to_string(), s);
    }
    let flow = singularr_core::flow::Flow::from_toml(NAMED).unwrap();
    let facts = movie_facts();
    let plan = singularr_core::flow::run::plan(&flow, &facts, &Default::default()).unwrap();
    let own = vec!["SHH".to_string(), "SHT".to_string(), "SHR".to_string()];
    let editions = Vec::new();
    let source = SourceOf {
        kind: singularr_core::flow::Kind::Movie,
        title_id: Some(MOVIE),
        file_id: Some(456),
        file: NAME,
        title: "Film",
        year: Some(2001),
        season: None,
        episodes: &[],
        quality: Some("Bluray-1080p"),
        formats: &[],
        group: Some("GRP"),
        score: None,
        names: Vec::new(),
        editions: &editions,
        dynamic_range: None,
        facts: &facts,
        probe: None,
        language: Some("eng"),
        own: &own,
    };
    let planned = name_output(Some(&radarr), &flow, &plan, &source)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        planned.name,
        "Film (2001) [BluRay-1080p][Opus][HEVC HUSH]-[GRP]"
    );
    // The output as the toolkit read it: 10-bit HEVC, PQ with BT.2020, HDR10+ on its first frame.
    let output = |dv: bool, plus: bool| {
        json!({"output": {"streams": [
            {"index": 0, "type": "video", "codec": "hevc", "pix_fmt": "yuv420p10le", "width": 1920,
             "height": 1080, "color_transfer": "smpte2084", "color_primaries": "bt2020", "bit_depth": 10,
             "dolby_vision": dv, "hdr10_plus": plus},
            {"index": 1, "type": "audio", "codec": "opus", "channels": 6, "language": "eng"}]}})
    };
    // Radarr scores the source's group lower now: the group is chosen again, the last resort.
    fake.arr
        .scores
        .lock()
        .unwrap()
        .insert("GRP".to_string(), 1100);
    fake.arr.parses.lock().unwrap().clear();
    let again = naming_now(
        &radarr,
        &planned,
        &output(false, true),
        singularr_core::flow::Kind::Movie,
        MOVIE,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        again.name,
        "Film (2001) [BluRay-1080p][HDR10Plus][Opus 5.1][HEVC 10bit HUSH]-[SHT]"
    );
    assert_eq!(again.facts.hdr.as_deref(), Some("HDR10Plus"));
    let verdicts: Vec<&str> = again.tried.iter().map(|t| t.verdict.as_str()).collect();
    assert_eq!(verdicts, ["below", "below", "last_resort"]);
    assert!(
        fake.arr
            .parses
            .lock()
            .unwrap()
            .iter()
            .all(|p| p.contains("[HDR10Plus]")),
        "each name made again parsed"
    );
    // A Dolby Vision record and no HDR10+: DV HDR10.
    let dv = naming_now(
        &radarr,
        &planned,
        &output(true, false),
        singularr_core::flow::Kind::Movie,
        MOVIE,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(dv.name.contains("[DV HDR10][Opus 5.1]"), "{}", dv.name);
    // Streams without the facts: the HDR stays as the plan had it, none.
    let old = json!({"output": {"streams": [
        {"index": 0, "type": "video", "codec": "hevc", "pix_fmt": "yuv420p10le"},
        {"index": 1, "type": "audio", "codec": "opus", "channels": 6}]}});
    let without = naming_now(
        &radarr,
        &planned,
        &old,
        singularr_core::flow::Kind::Movie,
        MOVIE,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        without.name,
        "Film (2001) [BluRay-1080p][Opus 5.1][HEVC 10bit HUSH]-[SHT]"
    );
}

/// The identity check: the title's file in its manager now against the run's source, by the file
/// on disk (at the source's path its size and fingerprint, whatever the manager's record says; at
/// another path the source's fingerprint); the output imported already by its size and
/// fingerprint under the manager's own name; a file that cannot be read is no verdict on the
/// source.
#[tokio::test]
async fn the_identity_check_holds_the_title_s_file_to_the_run_s_source() {
    use singularr::processing::handback::{OutputPrint, identity};
    let fake = Arc::new(FakeTdarr::default());
    let engines = engines_over(&fake);
    let radarr = engines.arr("radarr").unwrap().clone();
    let place = Place::new("identity");
    let folder = place.movie_folder();
    let bytes: Vec<u8> = (0..(3u32 << 20)).map(|i| (i % 251) as u8).collect();
    let (src, moved, other, imported) = (
        format!("{folder}/{NAME}"),
        format!("{folder}/Film (2001) renamed.mkv"),
        format!("{folder}/Film (2001) other.mkv"),
        format!("{folder}/Film (2001) [Bluray-1080p][HEVC]-GRP.mkv"),
    );
    std::fs::write(&src, &bytes).unwrap();
    std::fs::write(&moved, &bytes).unwrap();
    let mut changed = bytes.clone();
    changed[1 << 20] ^= 1;
    std::fs::write(&other, &changed).unwrap();
    let made = vec![3u8; 500];
    std::fs::write(&imported, &made).unwrap();
    let size = bytes.len() as u64;
    let fp = runs::fingerprint(Path::new(&src), size).unwrap();
    let source = json!({"path": src, "size": size, "fingerprint": fp});
    let frame = json!({"manager": {"integration": "radarr", "type": "radarr", "movie": MOVIE}});
    let output = OutputPrint {
        size: 500,
        fingerprint: runs::fingerprint(Path::new(&imported), 500).unwrap(),
    };
    let at = |path: &str, size: u64| json!({"id": 456, "path": path, "size": size});
    let mut verdicts = Vec::new();
    for records in [
        vec![at(&src, size)],
        // The manager has not rescanned a file rewritten before the stage: the disk decides.
        vec![at(&src, size + 1)],
        vec![at(&moved, size)],
        vec![at(&other, size)],
        Vec::new(),
        // The output under the manager's own name, with no original name kept.
        vec![json!({"id": 990, "path": imported, "relativePath": file_of(&imported), "size": 500})],
        vec![at(&format!("{folder}/gone.mkv"), size)],
    ] {
        fake.arr.files.lock().unwrap().insert(MOVIE, records);
        let i = identity(&radarr, &frame, &source, Some(&output))
            .await
            .unwrap();
        verdicts.push(i.verdict);
    }
    assert_eq!(
        verdicts,
        [
            "match",
            "match",
            "match_content",
            "another_file",
            "no_file",
            "imported",
            "unreadable"
        ]
    );
    // At the source's path: a file of another size than staged, or of the size with other
    // content, is not the source, whatever the record says.
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![at(&src, size)]);
    let mut previous_file = frame.clone();
    previous_file["manager"]["file"] = json!(321);
    let changed = identity(&radarr, &previous_file, &source, None)
        .await
        .unwrap();
    assert_eq!(changed.verdict, "another_file");
    let staged_smaller = json!({"path": src, "size": size - 1, "fingerprint": fp});
    let i = identity(&radarr, &frame, &staged_smaller, Some(&output))
        .await
        .unwrap();
    assert_eq!(i.verdict, "size_changed");
    assert_eq!(i.detail, "Size changed: 3.00 MB, staged 3.00 MB");
    let other_print = runs::fingerprint(Path::new(&other), size).unwrap();
    let staged_other = json!({"path": src, "size": size, "fingerprint": other_print});
    let i = identity(&radarr, &frame, &staged_other, None)
        .await
        .unwrap();
    assert_eq!(i.verdict, "another_file");
    // A manager that does not answer is no verdict.
    fake.arr.files.lock().unwrap().clear();
    assert!(
        identity(&radarr, &frame, &source, None).await.is_err(),
        "an unanswered read waits"
    );
}

fn file_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

/// A controller run of this place's movie, inserted handing back: its plan (with the manager's ids
/// in its frame, the planned name, group and quality), run.json's source, the toolkit's result
/// with the output in the run folder. Answers the run's id, its folder and the output's path.
#[allow(clippy::too_many_arguments)]
async fn inserted_run(
    st: &AppState,
    place: &Place,
    hex: &str,
    flow_toml: &str,
    frame: Value,
    name: Option<&str>,
    group: Option<&str>,
    placed: Option<Value>,
) -> (String, String, String) {
    use singularr_core::flow::name::{NameFacts, Naming, SourceScore};
    let flow = singularr_core::flow::Flow::from_toml(flow_toml).unwrap();
    let job = format!("20261128T120000Z-{hex}");
    let id = format!("tdarr:{job}");
    let folder = format!("{}/{}/{job}", place.queue(), flow.key);
    std::fs::create_dir_all(format!("{folder}/work")).unwrap();
    let output = format!("{folder}/work/Film (2001).mkv");
    assert!(make_movie(&output));
    let output_size = std::fs::metadata(&output).unwrap().len() as i64;
    let mut plan =
        singularr_core::flow::run::plan(&flow, &movie_facts(), &Default::default()).unwrap();
    plan.output.name = name.map(str::to_string);
    plan.output.group = group.map(str::to_string);
    plan.output.naming = Some(Naming {
        name: name.unwrap_or_default().to_string(),
        group: group.map(str::to_string),
        source: SourceScore::default(),
        tried: Vec::new(),
        why: "Only release group".to_string(),
        quality: Some(
            json!({"quality": {"id": 7, "name": "Bluray-1080p"}, "revision": {"version": 1}}),
        ),
        languages: Some(json!([{"id": 1, "name": "English"}])),
        facts: NameFacts::default(),
        template: String::new(),
        candidates: Vec::new(),
    });
    let mut plan_value = serde_json::to_value(&plan).unwrap();
    plan_value["frame"] = json!({"manager": frame, "source_video_seconds": 1.0, "steps_hash": "h"});
    let source = place.source();
    plan_value["frame"]["source_content"] = serde_json::to_value(
        singularr_platform::placement::Content::read(&std::fs::File::open(&source).unwrap())
            .unwrap(),
    )
    .unwrap();
    let size = std::fs::metadata(&source).unwrap().len();
    let fp = runs::fingerprint(Path::new(&source), size).unwrap();
    let mut tx = st.journal.begin(&st.pool).await.unwrap();
    let flow_id = format!("singularr-{}", flow.key);
    let library = format!("singularr-{}-plex", flow.key);
    let queue_path = format!("{folder}/{NAME}");
    assert!(
        store::insert_controller_run(
            tx.conn(),
            &store::NewControllerRun {
                id: &id,
                integration: "tdarr",
                job_id: &job,
                flow: &flow_id,
                flow_key: &flow.key,
                flow_name: &flow.name,
                flow_version: 1,
                class: "hand",
                plan: &plan_value,
                chosen: &json!({}),
                source_path: &source,
                source_size: size as i64,
                title_id: None,
                season: None,
                episode: None,
                requested_by: ACTOR,
                root: "plex",
                library: &library,
                run_folder: &folder,
                queue_path: &queue_path,
            },
        )
        .await
        .unwrap()
    );
    store::move_run(tx.conn(), &id, &["queued"], "handing_back", None)
        .await
        .unwrap()
        .unwrap();
    store::set_run_json(
        tx.conn(),
        &id,
        &json!({"schema": 2, "run": job, "source": {"path": source, "size": size, "fingerprint": fp}}),
    )
    .await
    .unwrap();
    for v in plan
        .steps
        .iter()
        .filter(|v| v.kind == singularr_core::flow::StepKind::Verify)
    {
        store::put_steps(tx.conn(), &id, &[(v.index as i32, "verify".into())])
            .await
            .unwrap();
        store::set_step(
            tx.conn(),
            &store::StepRow {
                run: id.clone(),
                index: v.index as i32,
                kind: "verify".into(),
                state: "done".into(),
                started: None,
                ended: None,
                tdarr_job: None,
                evidence: Some(json!({"ok":true})),
            },
        )
        .await
        .unwrap();
    }
    let mut result = json!({"ok": true, "not_needed": false,
                            "output": {"path": output, "size": output_size, "streams": []}});
    if let Some(p) = placed {
        result["placed"] = p;
    }
    store::set_result(tx.conn(), &id, &result, Some((&output, output_size)))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    (id, folder, output)
}

async fn wait_act(pool: &PgPool, id: i64, state: &str) -> outbox::Act {
    for _ in 0..150 {
        let act = outbox::act(pool, id).await.unwrap().unwrap();
        if act.state == state {
            return act;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let act = outbox::act(pool, id).await.unwrap().unwrap();
    panic!("act {id} is {} ({:?}), not {state}", act.state, act.error);
}

async fn rescan_for(st: &AppState, deps: &RunsDeps, placement: i64, manual: bool) -> outbox::Act {
    let writer = wait_act(&st.pool, placement, "sent").await;
    assert_eq!(writer.request["phase"], "place");
    st.outbox().confirm(placement, 1, 1).await.unwrap();
    wait_act(&st.pool, placement, "confirmed").await;
    singularr::processing::handback::pass(deps, "tdarr")
        .await
        .unwrap();
    let id = store::one(&st.pool, writer.request["run"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap()
        .act_id
        .unwrap();
    if manual {
        st.outbox().send(id).await.unwrap();
    }
    let scan = wait_act(&st.pool, id, "sent").await;
    assert_eq!(scan.request["phase"], "rescan");
    scan
}

fn deps_of(st: &AppState, place: &Place) -> RunsDeps {
    RunsDeps {
        pool: st.pool.clone(),
        journal: st.journal.clone(),
        engines: st.engines.clone(),
        settings: st.settings.clone(),
        flows: Some(place.at("flows")),
        sync: true,
    }
}

/// A movie handed back through Radarr: Process plans the name and the group from Radarr's parse
/// and scores; Tdarr finishes, and the output's streams are not those the plan predicted, so the
/// name is made again from them and the group chosen again over Radarr's parse (scored lower now:
/// the last resort); the identity check matches; the output takes that name in the run folder;
/// with `import-file` read-only it waits, then the manual import goes in its form (the movie's
/// id, the quality, languages and group, copied); Radarr busy, then done, the file renamed its
/// own way and confirmed by its size and fingerprint; the profile change after it puts the
/// movie's record with the profile and the folder alone changed; the run closes imported with
/// its names and sizes, and its folder goes.
#[tokio::test]
async fn a_movie_is_imported_under_its_planned_name_and_its_profile_set() {
    let Some(t) = TestDb::new("controller_handback").await else {
        return;
    };
    let place = Place::new("handback");
    if !make_movie(&place.source()) {
        t.drop_db().await;
        return;
    }
    write_flows(&place);
    let hd = place.at("media/hd");
    std::fs::create_dir_all(&hd).unwrap();
    std::fs::write(
        place.top.join("flows").join("convert-named.toml"),
        format!("{NAMED}after = [{{ profile = \"HD-1080p\" }}]\n"),
    )
    .unwrap();
    // The profile's root folder is the installation's: the controller file names it.
    let controller = place.top.join("flows").join("_controller.toml");
    let text = std::fs::read_to_string(&controller).unwrap();
    std::fs::write(
        &controller,
        format!("{text}\n[profile_roots]\n\"HD-1080p\" = \"{hd}\"\n"),
    )
    .unwrap();
    catalog(&t.pool, &place).await;
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&place.source(), size)]);
    for (g, s) in [("SHH", 700), ("GRP", 1200), ("SHT", 2200)] {
        fake.arr.scores.lock().unwrap().insert(g.to_string(), s);
    }
    let record = json!({"id": MOVIE, "title": "Film", "qualityProfileId": 8,
        "path": place.movie_folder(), "rootFolderPath": place.at("media/movies"),
        "monitored": true, "tags": [2], "year": 2001});
    fake.arr
        .movies
        .lock()
        .unwrap()
        .insert(MOVIE, record.clone());
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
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
        "/api/v1/processing/flows/convert-named/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");

    // The plan names the output with the source's own group: SHH scores lower than the source.
    let ask = json!({"title": "movie-603", "file": NAME, "flow": "convert-named"});
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["canRun"], json!(true), "{plan}");
    let output = &plan["plan"]["output"];
    assert_eq!(output["group"], json!("GRP"), "{output}");
    let planned = output["name"].as_str().unwrap().to_string();
    assert!(planned.ends_with("-[GRP]"), "{planned}");
    assert_eq!(output["naming"]["source"]["score"], json!(1200));
    assert_eq!(output["naming"]["tried"][0]["verdict"], json!("below"));
    let mut start = ask.clone();
    start["service"] = json!("tdarr");
    let (status, started) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    let deps = deps_of(&st, &place);
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = wait_for(&st.pool, &id, "waiting").await;
    let folder = run.run_folder.clone().unwrap();
    let queue_path = run.queue_path.clone().unwrap();
    let doc: Value =
        serde_json::from_slice(&std::fs::read(format!("{folder}/run.json")).unwrap()).unwrap();
    assert_eq!(
        doc["output"]["name"],
        json!(planned),
        "run.json names the output"
    );
    assert_eq!(doc["output"]["group"], json!("GRP"));

    // Tdarr finishes it: handing back. The output's streams as the toolkit probed them are a
    // 10-bit video and a stereo track, which the plan did not predict; meanwhile Radarr scores
    // the source's group lower than the source.
    for s in store::steps_of(&st.pool, &id).await.unwrap() {
        evidence(&folder, s.index as usize, &s.kind, true);
    }
    result_with_streams(
        &folder,
        json!([
            {"index": 0, "type": "video", "codec": "hevc", "pix_fmt": "yuv420p10le", "width": 320, "height": 240},
            {"index": 1, "type": "audio", "codec": "opus", "channels": 2, "language": "eng"}
        ]),
    );
    fake.arr
        .scores
        .lock()
        .unwrap()
        .insert("GRP".to_string(), 1100);
    fake.arr.parses.lock().unwrap().clear();
    fake.record(
        &queue_path,
        "singularr-convert-named-plex",
        "Not required",
        Some("F1"),
    );
    // The identity check matches; with import-file read-only the run waits with why, and
    // nothing goes to Radarr.
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.detail.as_deref()),
        ("handing_back", Some("Needs write access to Radarr"))
    );
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    let (_, detail) = call(&app, "GET", &format!("/api/v1/processing/runs/{id}"), None).await;
    let handback = &detail["controller"]["handback"];
    assert_eq!(handback["identity"]["verdict"], json!("match"), "{detail}");
    // The name from the output's streams, the group chosen again: the last resort now.
    let again = handback["naming"]["name"].as_str().unwrap().to_string();
    assert_ne!(again, planned);
    assert!(again.contains("[Opus 2.0][HEVC 10bit HUSH]"), "{again}");
    assert!(again.ends_with("-[SHT]"), "{again}");
    let verdicts: Vec<&str> = handback["naming"]["tried"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["verdict"].as_str().unwrap())
        .collect();
    assert_eq!(verdicts, ["below", "below", "last_resort"]);
    assert_eq!(handback["naming"]["why"], json!("Last resort"));
    assert!(
        fake.arr
            .parses
            .lock()
            .unwrap()
            .iter()
            .all(|p| p.contains("[Opus 2.0][HEVC 10bit HUSH]")),
        "each new name parsed"
    );
    let renamed = format!("{folder}/work/{again}.mkv");
    assert!(
        Path::new(&renamed).is_file(),
        "the output took the name its streams give"
    );

    // Allowed: the manual import of the one file, in its form.
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "radarr",
            &[
                ("import-file".to_string(), Access::Act),
                ("edit".to_string(), Access::Act),
            ],
        )
        .await
        .unwrap();
    runs::pass(&deps, &tdarr).await.unwrap();
    let import = store::one(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .act_id
        .unwrap();
    wait_act(&st.pool, import, "sent").await;
    assert!(
        fake.arr.posts.lock().unwrap().is_empty(),
        "the writer places media before any manager command"
    );
    let scan = rescan_for(&st, &deps, import, false).await;
    assert_eq!(
        fake.arr.posts.lock().unwrap().as_slice(),
        &[json!({"name":"RescanMovie","movieId":MOVIE})]
    );
    assert_eq!(scan.request["file"]["quality"]["quality"]["id"], 7);
    assert_eq!(scan.request["file"]["releaseGroup"], "SHT");
    assert_eq!(scan.request["file"]["languages"][0]["name"], "English");
    let outbox = st.outbox();
    outbox.confirm(scan.id, 1, 1).await.unwrap();
    assert_eq!(
        outbox::act(&st.pool, scan.id).await.unwrap().unwrap().state,
        "sent"
    );
    fake.arr.finish_scan(&scan);
    outbox.confirm(scan.id, 1, 2).await.unwrap();
    wait_act(&st.pool, scan.id, "confirmed").await;
    // The next pass sends the profile change, with the root folder the controller file names.
    runs::pass(&deps, &tdarr).await.unwrap();
    let edit = store::one(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .act_id
        .unwrap();
    assert_ne!(edit, import);
    wait_act(&st.pool, edit, "sent").await;
    let (query, put) = fake.arr.puts.lock().unwrap()[0].clone();
    assert!(query.ends_with("?moveFiles=false"), "{query}");
    let mut differs: Vec<&str> = record
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| record[k.as_str()] != put[k.as_str()])
        .map(String::as_str)
        .collect();
    differs.sort_unstable();
    assert_eq!(differs, ["qualityProfileId"]);
    assert_eq!(put["qualityProfileId"], json!(1));
    assert_eq!(put["path"], record["path"]);
    outbox.confirm(edit, 1, 1).await.unwrap();
    let run = wait_for(&st.pool, &id, "imported").await;
    let edit_receipt = outbox::act(&st.pool, edit).await.unwrap().unwrap();
    assert_eq!(
        edit_receipt.result.unwrap()["confirmed"]["suggested_root"],
        json!(hd)
    );
    assert!(run.finished_at.is_some());
    let closed: Value = sqlx::query_scalar(
        "SELECT body FROM events WHERE kind = 'processing_run_closed' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&st.pool)
    .await
    .unwrap();
    assert_eq!(closed["state"], json!("imported"));
    assert_eq!(closed["planned_name"], json!(again));
    assert_eq!(closed["group"], json!("SHT"));
    assert_eq!(closed["imported_name"], json!(format!("{again}.mkv")));
    assert!(closed["imported_size"].as_i64().unwrap() > 1_234);
    assert!(closed["jobs"].is_array(), "{closed}");
    // The close: the run folder goes, Tdarr's record with it.
    runs::pass(&deps, &tdarr).await.unwrap();
    assert!(!Path::new(&folder).exists(), "the run folder is removed");
    acts.stop().await;
    t.drop_db().await;
}

/// A terminal legacy manual import may have removed the old file. A failed read-only
/// rescan cannot explain an empty library slot.
#[tokio::test]
async fn a_missing_file_recovers_only_after_a_matching_legacy_import() {
    for (hex, phase, relocated) in [
        ("00000a01", Some("rescan"), false),
        ("00000a02", None, true),
        ("00000a03", None, false),
        ("00000a04", None, false),
        ("00000a05", None, false),
    ] {
        // Each scenario starts a new manager with the same title ID. Give it its own outbox:
        // an earlier successful placement holds the title lock until its manager rescan completes.
        let Some(t) = TestDb::new("legacy_placement").await else {
            return;
        };
        let place = Place::new(hex);
        assert!(make_movie(&place.source()));
        write_flows(&place);
        let fake = Arc::new(FakeTdarr::default());
        fake.arr
            .commands
            .lock()
            .unwrap()
            .insert(87, json!({"id":87,"status":"failed"}));
        fake.arr.files.lock().unwrap().insert(MOVIE, Vec::new());
        let folder = if relocated {
            place.at("other-library")
        } else {
            place.movie_folder()
        };
        fake.arr
            .movies
            .lock()
            .unwrap()
            .insert(MOVIE, json!({"id":MOVIE,"path":folder}));
        let st = state(&t.pool, Journal::new(), &fake, &place.at("flows"));
        let deps = deps_of(&st, &place);
        st.engines
            .access
            .set_actions(
                &st.pool,
                &st.journal,
                ACTOR,
                "radarr",
                &[("import-file".to_owned(), Access::Act)],
            )
            .await
            .unwrap();
        let frame = json!({"integration":"radarr","type":"radarr","movie":MOVIE,"file":456});
        let (id, _, output) = inserted_run(&st, &place, hex, NAMED, frame, None, None, None).await;
        let runtime_recorded = hex != "00000a04";
        if runtime_recorded {
            sqlx::query(
                "UPDATE processing_run_steps SET evidence = $2 WHERE run = $1 AND kind = 'verify'",
            )
            .bind(&id)
            .bind(json!({"ok":true,"measured":{"checks":[
                    {"check":"video_coverage","ok":true,"source":1.0,"output":1.0}]}}))
            .execute(&st.pool)
            .await
            .unwrap();
        }
        // Before 0.2.2 the plan did not persist a full digest or source duration.
        sqlx::query("UPDATE processing_runs SET plan = plan #- '{frame,source_video_seconds}' #- '{frame,source_content}' WHERE id = $1")
            .bind(&id).execute(&st.pool).await.unwrap();
        let bytes = std::fs::read(&output).unwrap();
        let mut request = json!({"run":id,"title":MOVIE,"size":bytes.len(),
            "fingerprint":runs::fingerprint(Path::new(&output), bytes.len() as u64).unwrap()});
        if let Some(value) = phase {
            request["phase"] = json!(value);
        }
        let prior: i64 = sqlx::query_scalar(
            "INSERT INTO acts(integration, kind, action, idempotency_key, request_hash, request,
              state, result, actor) VALUES('radarr','manager','import-file',$1,'fixture',$2,
              'failed',$3,'fixture') RETURNING id",
        )
        .bind(&id)
        .bind(request)
        .bind(json!({"command":87}))
        .fetch_one(&st.pool)
        .await
        .unwrap();
        store::set_handback(
            &mut st.pool.acquire().await.unwrap(),
            &id,
            &json!({"previous_imports":[prior]}),
        )
        .await
        .unwrap();
        std::fs::remove_file(place.source()).unwrap();
        singularr::processing::handback::pass(&deps, "tdarr")
            .await
            .unwrap();
        let run = store::one(&st.pool, &id).await.unwrap().unwrap();
        if phase.is_some() || relocated || !runtime_recorded {
            assert!(run.act_id.is_none());
            assert!(!Path::new(&place.source()).exists());
            assert_eq!(std::fs::read(&output).unwrap(), bytes);
        } else {
            let mut placement = run
                .act_id
                .unwrap_or_else(|| panic!("recovery did not queue: {:?}", run));
            let socket = place.at("ipc/writer.sock");
            let offline = place.at("ipc/disconnected.sock");
            let intent = outbox::act(&st.pool, placement).await.unwrap().unwrap();
            let destination = Path::new(intent.request["writer"]["destination"].as_str().unwrap());
            if hex == "00000a03" {
                std::fs::rename(&socket, &offline).unwrap();
            } else {
                std::fs::write(destination, b"another library file").unwrap();
            }
            st.outbox().send(placement).await.unwrap();
            wait_act(&st.pool, placement, "failed").await;
            wait_for(&st.pool, &id, "failed").await;
            if hex == "00000a03" {
                std::fs::rename(&offline, &socket).unwrap();
            }
            runs::retry(&deps, &id, ACTOR).await.unwrap();
            singularr::processing::handback::pass(&deps, "tdarr")
                .await
                .unwrap();
            let retry = store::one(&st.pool, &id).await.unwrap().unwrap();
            if hex == "00000a05" {
                assert_eq!(retry.state, "refused");
                assert_eq!(std::fs::read(destination).unwrap(), b"another library file");
                assert_eq!(std::fs::read(&output).unwrap(), bytes);
            } else {
                placement = retry
                    .act_id
                    .expect("the offline writer never received its first attempt");
                st.outbox().send(placement).await.unwrap();
                let act = wait_act(&st.pool, placement, "sent").await;
                assert!(act.request["writer"]["expected"].is_null());
                let destination = act.request["writer"]["destination"].as_str().unwrap();
                assert_eq!(std::fs::read(destination).unwrap(), bytes);
            }
        }
        t.drop_db().await;
    }
}

/// A completed worker result still needs independent media evidence before release.
#[tokio::test]
async fn an_unverified_output_stays_in_recovery() {
    let Some(t) = TestDb::new("output_validation").await else {
        return;
    };
    let place = Place::new("output-validation");
    write_flows(&place);
    std::fs::write(place.source(), vec![5u8; 4096]).unwrap();
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, Journal::new(), &fake, &place.at("flows"));
    let deps = deps_of(&st, &place);
    let source = place.source();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&source, 4096)]);
    let frame = json!({"integration": "radarr", "type":"radarr", "movie": MOVIE, "file":456});
    let (id, _, output) =
        inserted_run(&st, &place, "000000fa", NAMED, frame, None, None, None).await;
    let size = std::fs::metadata(&output).unwrap().len() as usize;
    std::fs::write(&output, vec![0u8; size]).unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "failed");
    assert_eq!(
        run.detail.as_deref(),
        Some("Output video could not be measured")
    );
    assert_eq!(std::fs::metadata(output).unwrap().len(), size as u64);
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    t.drop_db().await;
}

/// The audio and container last one second, but the picture only lasts 400 ms.
#[tokio::test]
async fn full_length_audio_cannot_qualify_a_short_picture() {
    let Some(t) = TestDb::new("short_picture").await else {
        return;
    };
    let place = Place::new("short-picture");
    write_flows(&place);
    assert!(make_movie(&place.source()));
    let fake = Arc::new(FakeTdarr::default());
    let st = state(&t.pool, Journal::new(), &fake, &place.at("flows"));
    let deps = deps_of(&st, &place);
    let source = place.source();
    let approved = std::fs::read(&source).unwrap();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&source, approved.len() as u64)]);
    let frame = json!({"integration": "radarr", "type":"radarr", "movie": MOVIE, "file":456});
    let (id, _, output) =
        inserted_run(&st, &place, "000000fa", NAMED, frame, None, None, None).await;
    assert!(make_movie_with_picture(
        &output,
        "testsrc2=size=320x240:rate=25:duration=0.4"
    ));
    // A legacy run has no recorded picture time. Its original moved. The old pathname
    // now contains a different, shorter picture which must never authorize the output.
    let moved = format!("{}/Moved.mkv", place.movie_folder());
    std::fs::rename(&source, &moved).unwrap();
    std::fs::copy(&output, &source).unwrap();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&moved, approved.len() as u64)]);
    let size = std::fs::metadata(&output).unwrap().len() as i64;
    sqlx::query("UPDATE processing_runs SET plan = plan #- '{frame,source_video_seconds}', result = jsonb_set(result, '{output,size}', to_jsonb($2::bigint)), output_size = $2 WHERE id = $1")
        .bind(&id).bind(size).execute(&st.pool).await.unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "failed");
    assert_eq!(
        run.detail.as_deref(),
        Some("Output running time differs from the source")
    );
    assert_eq!(std::fs::metadata(&output).unwrap().len(), size as u64);
    assert_eq!(std::fs::read(&moved).unwrap(), approved);
    assert_eq!(
        std::fs::read(&source).unwrap(),
        std::fs::read(&output).unwrap()
    );
    assert!(run.act_id.is_none());
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    t.drop_db().await;
}

/// Episodes handed back through Sonarr with the episode ids its map of the source file gave the
/// plan: a manual import that imports nothing fails the hand-back in Sonarr's words; Retry sends
/// the import again, with no new encode, and the run closes imported once a file of the series
/// has the output's size and fingerprint (Sonarr keeps no original name).
#[tokio::test]
async fn episodes_are_imported_with_sonarr_s_ids_and_retried_after_nothing_was_imported() {
    let Some(t) = TestDb::new("controller_episodes").await else {
        return;
    };
    let place = Place::new("episodes");
    std::fs::write(place.source(), vec![5u8; 4096]).unwrap();
    write_flows(&place);
    let fake = Arc::new(FakeTdarr::default());
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr.files.lock().unwrap().insert(
        SERIES,
        vec![json!({"id": 501, "path": place.source(), "size": size})],
    );
    *fake.arr.episodes.lock().unwrap() = vec![
        json!({"id": 1797, "seriesId": SERIES, "seasonNumber": 2, "episodeNumber": 1, "episodeFileId": 501}),
        json!({"id": 1798, "seriesId": SERIES, "seasonNumber": 2, "episodeNumber": 2, "episodeFileId": 502}),
    ];
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
    let app = routes::router(st.clone());
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "sonarr",
            &[("import-file".to_string(), Access::Act)],
        )
        .await
        .unwrap();
    let acts = acts_runtime(&st);
    let frame = json!({"integration": "sonarr", "type": "sonarr", "series": SERIES, "episode": null,
                       "file": 501, "season": 2, "episodes": [1], "episode_ids": [1797]});
    let (id, _folder, _output) = inserted_run(
        &st,
        &place,
        "0000000a",
        NAMED,
        frame,
        Some("Show - S02E01 [x]-[SHH]"),
        Some("SHH"),
        None,
    )
    .await;
    let deps = deps_of(&st, &place);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let import = store::one(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .act_id
        .unwrap();
    wait_act(&st.pool, import, "sent").await;
    let writer_act = outbox::act(&st.pool, import).await.unwrap().unwrap();
    assert_eq!(writer_act.request["file"]["episodeIds"], json!([1797]));
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    for endpoint in ["done", "not-sent"] {
        let (status, reason) = call(
            &app,
            "POST",
            &format!("/api/v1/acts/{import}/{endpoint}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{reason}");
        assert_eq!(reason["title"], "File verification required");
    }
    let scan = rescan_for(&st, &deps, import, false).await;
    assert_eq!(
        fake.arr.posts.lock().unwrap().as_slice(),
        &[json!({"name":"RescanSeries","seriesId":SERIES})]
    );
    // The manager can report completion before its episode mapping is refreshed.
    let destination = scan.request["writer"]["destination"].as_str().unwrap();
    let bytes = std::fs::metadata(destination).unwrap().len();
    let c = scan.result.as_ref().unwrap()["command"].as_i64().unwrap();
    fake.arr.commands.lock().unwrap().get_mut(&c).unwrap()["status"] = json!("completed");
    fake.arr
        .files
        .lock()
        .unwrap()
        .get_mut(&SERIES)
        .unwrap()
        .push(json!({
            "id":502, "path":destination, "size":bytes
        }));
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    assert_eq!(
        outbox::act(&st.pool, scan.id).await.unwrap().unwrap().state,
        "sent"
    );
    fake.arr.finish_scan(&scan);
    let file_id = fake.arr.episodes.lock().unwrap()[0]["episodeFileId"].clone();
    fake.arr
        .episodes
        .lock()
        .unwrap()
        .push(json!({"id":1800,"seriesId":SERIES,
        "seasonNumber":3,"episodeNumber":1,"episodeFileId":file_id}));
    st.outbox().confirm(scan.id, 1, 2).await.unwrap();
    assert_eq!(
        outbox::act(&st.pool, scan.id).await.unwrap().unwrap().state,
        "sent"
    );
    fake.arr.episodes.lock().unwrap().pop();
    st.outbox().confirm(scan.id, 1, 3).await.unwrap();
    wait_for(&st.pool, &id, "imported").await;
    assert!(fake.paths("scan").is_empty(), "no new encode");
    acts.stop().await;
    t.drop_db().await;
}

const IN_PLACE: &str = r#"
[flow]
key = "convert-in-place"
name = "Convert in place"

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }

[[step]]
kind = "verify"
health = "quick"

[output]
to = "in_place"
"#;

/// An output the node placed in place: the placed file on disk at its path with the output's
/// size closes the run placed at once, without waiting for Radarr's rescan; not there, the
/// hand-back fails for a retry. A source that changed on disk since the stage refuses the
/// hand-back, whatever Radarr's record says: nothing imported, the run folder kept with the
/// output (Singularr writes nowhere outside the queue roots), the page saying where.
#[tokio::test]
async fn an_output_placed_in_place_closes_placed_and_a_changed_source_refuses_the_hand_back() {
    let Some(t) = TestDb::new("controller_placed").await else {
        return;
    };
    let place = Place::new("placed");
    std::fs::write(place.source(), vec![5u8; 4096]).unwrap();
    write_flows(&place);
    let fake = Arc::new(FakeTdarr::default());
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
    let app = routes::router(st.clone());
    let acts = acts_runtime(&st);
    let deps = deps_of(&st, &place);
    let frame = json!({"integration": "radarr", "type": "radarr", "movie": MOVIE, "file": 456});
    let at = format!("{}/Film (2001).mkv", place.movie_folder());
    let (id, _, _) = inserted_run(
        &st,
        &place,
        "0000000b",
        IN_PLACE,
        frame.clone(),
        None,
        None,
        Some(json!({"to": "in_place", "path": at, "source": null})),
    )
    .await;
    // An older Tdarr placement report cannot certify a replacement.
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&place.source(), 4096)]);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let previous = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(previous.state, "failed");
    assert!(
        previous
            .detail
            .unwrap()
            .contains("previous processing node")
    );
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "radarr",
            &[("import-file".into(), Access::Act)],
        )
        .await
        .unwrap();
    let (current, _, _) = inserted_run(
        &st,
        &place,
        "0000000d",
        IN_PLACE,
        frame.clone(),
        None,
        None,
        None,
    )
    .await;
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let placement = store::one(&st.pool, &current)
        .await
        .unwrap()
        .unwrap()
        .act_id
        .unwrap();
    let scan = rescan_for(&st, &deps, placement, false).await;
    fake.arr.finish_scan(&scan);
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    let completed = wait_for(&st.pool, &current, "placed").await;
    assert!(completed.finished_at.is_some());
    let receipt = &store::papers(&st.pool, &current)
        .await
        .unwrap()
        .unwrap()
        .handback
        .unwrap()["placed"];
    assert_eq!(receipt["by"], "placement-worker");
    assert_eq!(receipt["size"], scan.request["size"]);
    fake.arr.posts.lock().unwrap().clear();
    std::fs::write(place.source(), vec![5u8; 4096]).unwrap();
    // A source that changed on disk since the stage, while Radarr's record still holds the
    // staged size: refused, nothing imported.
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr.files.lock().unwrap().insert(
        MOVIE,
        vec![json!({"id": 456, "path": place.source(), "size": size})],
    );
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "radarr",
            &[("import-file".to_string(), Access::Act)],
        )
        .await
        .unwrap();
    let (refused, folder, output) = inserted_run(
        &st,
        &place,
        "0000000c",
        NAMED,
        frame,
        Some("Film (2001) [x]-[SHH]"),
        Some("SHH"),
        None,
    )
    .await;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(place.source())
        .unwrap();
    std::io::Write::write_all(&mut file, b"x").unwrap();
    drop(file);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &refused).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.failure.as_deref()),
        ("refused", Some("identity"))
    );
    assert!(
        run.detail
            .as_deref()
            .unwrap()
            .starts_with("Size changed: 4 KB"),
        "{:?}",
        run.detail
    );
    assert!(
        fake.arr.posts.lock().unwrap().is_empty(),
        "nothing imported"
    );
    assert!(
        Path::new(&output).is_file(),
        "the output stays in its folder"
    );
    assert!(Path::new(&folder).is_dir(), "the run folder is kept");
    assert!(
        !Path::new(&place.at("media/hush/_discard")).exists(),
        "nothing written beside the queue root"
    );
    let (_, detail) = call(
        &app,
        "GET",
        &format!("/api/v1/processing/runs/{refused}"),
        None,
    )
    .await;
    assert_eq!(
        detail["controller"]["handback"]["kept"]["folder"],
        json!(folder),
        "{detail}"
    );
    let closed: Value = sqlx::query_scalar(
        "SELECT body FROM events WHERE kind = 'processing_run_closed' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&st.pool)
    .await
    .unwrap();
    assert_eq!(closed["state"], json!("refused"));
    assert_eq!(closed["kept"]["folder"], json!(folder));
    assert_eq!(
        singularr::notify::model::event_of("processing_run_closed", &closed),
        Some("processing.failed"),
        "the refusal goes to the notification channels"
    );
    // The runs pass's sweep keeps it as a failed run's folder.
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    assert!(Path::new(&folder).is_dir(), "kept for the keep period");

    // The retention timer can expire while the owner's recovery copy is still here.
    sqlx::query(
        "UPDATE processing_runs SET finished_at = now() - interval '1 year',
            updated_at = now() - interval '1 year' WHERE id = $1",
    )
    .bind(&refused)
    .execute(&st.pool)
    .await
    .unwrap();
    let retained_bytes = std::fs::read(&output).unwrap();
    for _ in 0..2 {
        runs::pass(&deps, &tdarr).await.unwrap();
        let kept = std::fs::read(&output).expect("recovery output survives the retention sweep");
        assert_eq!(kept, retained_bytes);
        let reread = store::one(&st.pool, &refused).await.unwrap().unwrap();
        assert!(reread.folder_removed_at.is_none());
    }
    // If the worker finished just before a cancellation, the next close discovers
    // the durable receipt even when the database never observed the output.
    let result_doc = json!({"ok":true,"output":{"path":output,"size":retained_bytes.len()}});
    std::fs::write(
        Path::new(&folder).join("result.json"),
        result_doc.to_string(),
    )
    .unwrap();
    sqlx::query(
        "UPDATE processing_runs SET state='cancelled', failure=NULL, handback=NULL,
        output_path=NULL, result_path=NULL, result=NULL WHERE id=$1",
    )
    .bind(&refused)
    .execute(&st.pool)
    .await
    .unwrap();
    let interrupted = store::one(&st.pool, &refused).await.unwrap().unwrap();
    runs::close(&deps, &interrupted).await.unwrap();
    let recovered = store::one(&st.pool, &refused).await.unwrap().unwrap();
    assert_eq!(recovered.state, "cancelled");
    assert_eq!(recovered.output_path.as_deref(), Some(output.as_str()));
    assert!(recovered.folder_removed_at.is_none());
    assert_eq!(std::fs::read(&output).unwrap(), retained_bytes);
    acts.stop().await;
    t.drop_db().await;
}

const SHOW: &str = "Show (2020) - S02E01 - Pilot [HDTV-1080p][AC3 5.1][x264]-GRP.mkv";

/// An episode file in the catalog: the series, Sonarr's record of it and the file.
async fn show_catalog(pool: &PgPool, folder: &str) {
    sqlx::query(
        "INSERT INTO libraries (id, name) VALUES ('sonarr', 'Shows') ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year, original_language)
         VALUES ('show:1396', 'show', 1396, 'Show', 'show', 2020, 'English') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, path)
         VALUES ('sonarr', $1, $2, 'sonarr', $3)",
    )
    .bind(SERIES)
    .bind(title)
    .bind(folder)
    .execute(pool)
    .await
    .unwrap();
    let held = serde_json::to_value(singularr_core::release::parse(SHOW)).unwrap();
    let size = std::fs::metadata(format!("{folder}/{SHOW}")).unwrap().len() as i64;
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held, size_bytes,
                             season_number, episode_numbers)
         VALUES ($1, 'sonarr', 'sonarr', $2, 501, $3, $3, 'file', $4, $4, $5, 2, '{1}')",
    )
    .bind(title)
    .bind(SERIES)
    .bind(SHOW)
    .bind(&held)
    .bind(size)
    .execute(pool)
    .await
    .unwrap();
}

/// An episode file's episodes are the ones Sonarr maps the file to, by its own ids, not the ones
/// its name lists: the plan's frame carries them and the name says them. A file Sonarr maps to no
/// episode is not handed back to it: the plan does not run.
#[tokio::test]
async fn an_episode_file_s_episodes_are_the_ones_sonarr_maps_it_to() {
    let Some(t) = TestDb::new("controller_episode_map").await else {
        return;
    };
    let place = Place::new("episode-map");
    let shows = place.at("media/shows/Show (2020)");
    std::fs::create_dir_all(&shows).unwrap();
    let file = format!("{shows}/{SHOW}");
    if !make_movie(&file) {
        t.drop_db().await;
        return;
    }
    write_flows(&place);
    std::fs::write(place.top.join("flows").join("convert-named.toml"), NAMED).unwrap();
    show_catalog(&t.pool, &shows).await;
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let size = std::fs::metadata(&file).unwrap().len();
    fake.arr.files.lock().unwrap().insert(
        SERIES,
        vec![json!({"id": 501, "path": file, "size": size, "releaseGroup": "GRP",
                    "customFormatScore": 100, "quality": {"quality": {"id": 4, "name": "HDTV-1080p"}}})],
    );
    // The file holds two episodes as Sonarr has it; its name lists one.
    *fake.arr.episodes.lock().unwrap() = vec![
        json!({"id": 1797, "seriesId": SERIES, "seasonNumber": 2, "episodeNumber": 1, "episodeFileId": 501}),
        json!({"id": 1798, "seriesId": SERIES, "seasonNumber": 2, "episodeNumber": 2, "episodeFileId": 501}),
        json!({"id": 1799, "seriesId": SERIES, "seasonNumber": 2, "episodeNumber": 3, "episodeFileId": 502}),
    ];
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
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
        "/api/v1/processing/flows/convert-named/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    let ask = json!({"title": "show-1396", "file": SHOW, "flow": "convert-named"});
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["canRun"], json!(true), "{plan}");
    let manager = &plan["title"]["manager"];
    assert_eq!(manager["episode_ids"], json!([1797, 1798]), "{manager}");
    assert_eq!(manager["episodes"], json!([1, 2]));
    assert_eq!(manager["season"], json!(2));
    let name = plan["plan"]["output"]["name"].as_str().unwrap();
    assert!(name.starts_with("Show (2020) - S02E01-E02"), "{name}");
    fake.arr
        .episodes
        .lock()
        .unwrap()
        .push(json!({"id":1800,"seriesId":SERIES,
        "seasonNumber":3,"episodeNumber":1,"episodeFileId":501}));
    let engine = st.engines.arr("sonarr").unwrap();
    let changed = singularr::processing::handback::identity(
        engine,
        &json!({"manager":manager}),
        &json!({}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        changed.verdict,
        singularr::processing::handback::ANOTHER_FILE
    );
    let (_, cross_season) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(cross_season["canRun"], false);
    assert!(
        cross_season["why"]
            .as_str()
            .unwrap()
            .contains("multiple seasons")
    );
    // The IDs still belong to the same file, but Sonarr has renumbered the second episode.
    {
        let mut episodes = fake.arr.episodes.lock().unwrap();
        episodes.retain(|e| e["id"] != 1800);
        let held = episodes
            .iter_mut()
            .find(|e| e["episodeFileId"] == 501 && e["episodeNumber"] == 2)
            .unwrap();
        held["episodeNumber"] = json!(4);
    }
    let (_, gap) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(gap["canRun"], false);
    assert!(gap["why"].as_str().unwrap().contains("nonconsecutive"));
    let changed = singularr::processing::handback::identity(
        engine,
        &json!({"manager":manager}),
        &json!({}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        changed.verdict,
        singularr::processing::handback::ANOTHER_FILE
    );
    // Sonarr maps the file to no episode: no run.
    for e in fake.arr.episodes.lock().unwrap().iter_mut() {
        e["episodeFileId"] = json!(502);
    }
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask)).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (&plan["canRun"], &plan["why"]),
        (&json!(false), &json!("No episodes in Sonarr")),
        "{plan}"
    );
    acts.stop().await;
    t.drop_db().await;
}

/// The cancel route for a run, as the owner asks it: answers the run.
async fn cancel_run(app: &axum::Router, id: &str) -> Value {
    let (status, run) = call(
        app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{run}");
    run
}

/// A cancel before the import went through: the import waiting to be sent is canceled with it,
/// nothing goes to Radarr and the run closes canceled. Once the import went through the cancel
/// stops nothing: asked while the import is on its way, while the profile change after it waits
/// to be sent, or before the pass sends that change, the change still goes (the runs pass does
/// not close the run canceled meanwhile) and the run closes imported, the cancel noted.
#[tokio::test]
async fn a_cancel_once_the_import_went_through_closes_the_run_imported_with_the_cancel_noted() {
    use singularr::processing::handback::{self, CANCEL_NOTE};
    let Some(t) = TestDb::new("controller_hand_cancel").await else {
        return;
    };
    let place = Place::new("hand-cancel");
    std::fs::write(place.source(), vec![5u8; 4096]).unwrap();
    write_flows(&place);
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let size = std::fs::metadata(place.source()).unwrap().len();
    let movie = json!({"id": MOVIE, "title": "Film", "qualityProfileId": 8,
        "path": place.movie_folder(), "rootFolderPath": place.at("media/movies"),
        "monitored": true, "tags": [2], "year": 2001});
    // Each run starts with the source as the title's file and the movie on its old profile.
    let original_bytes = std::fs::read(place.source()).unwrap();
    let reset = || {
        let installed = Path::new(&place.movie_folder()).join("Film (2001) [x]-[SHH].mkv");
        if installed.is_file() {
            std::fs::remove_file(installed).unwrap();
        }
        std::fs::write(place.source(), &original_bytes).unwrap();
        fake.arr
            .files
            .lock()
            .unwrap()
            .insert(MOVIE, vec![source_record(&place.source(), size)]);
        fake.arr.movies.lock().unwrap().insert(MOVIE, movie.clone());
    };
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &place.at("flows"));
    let app = routes::router(st.clone());
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "radarr",
            &[
                ("import-file".to_string(), Access::Act),
                ("edit".to_string(), Access::Act),
            ],
        )
        .await
        .unwrap();
    // No acts runtime: the test sends and reads each act itself.
    let outbox = st.outbox();
    let deps = deps_of(&st, &place);
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    let downscale = format!("{NAMED}after = [{{ profile = \"HD-1080p\" }}]\n");
    let frame = json!({"integration": "radarr", "type": "radarr", "movie": MOVIE, "file": 456});
    let name = Some("Film (2001) [x]-[SHH]");
    let act_state = |id: i64| {
        let pool = st.pool.clone();
        async move { outbox::act(&pool, id).await.unwrap().unwrap().state }
    };
    let run_of = |id: String| {
        let pool = st.pool.clone();
        async move { store::one(&pool, &id).await.unwrap().unwrap() }
    };
    // The closed run's last closing event.
    let closed_of = |id: String| {
        let pool = st.pool.clone();
        async move {
            sqlx::query_scalar::<_, Value>(
                "SELECT body FROM events WHERE kind = 'processing_run_closed' AND body->>'run' = $1
                 ORDER BY id DESC LIMIT 1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    // Before the import went through: the import waiting to be sent is canceled with the run.
    reset();
    let (zero, _, _) = inserted_run(
        &st,
        &place,
        "0000000c",
        &downscale,
        frame.clone(),
        name,
        Some("SHH"),
        None,
    )
    .await;
    handback::pass(&deps, "tdarr").await.unwrap();
    let import = run_of(zero.clone()).await.act_id.unwrap();
    assert_eq!(act_state(import).await, "pending");
    let canceled = cancel_run(&app, &zero).await;
    assert_eq!(canceled["state"], json!("cancelled"), "{canceled}");
    assert_eq!(act_state(import).await, "cancelled");
    assert!(
        fake.arr.posts.lock().unwrap().is_empty(),
        "nothing went to Radarr"
    );

    // Asked while the import is on its way: it goes through, then the profile change still goes,
    // and the run closes imported with the cancel noted.
    reset();
    let (first, _, _) = inserted_run(
        &st,
        &place,
        "0000000d",
        &downscale,
        frame.clone(),
        name,
        Some("SHH"),
        None,
    )
    .await;
    handback::pass(&deps, "tdarr").await.unwrap();
    let import = run_of(first.clone()).await.act_id.unwrap();
    outbox.send(import).await.unwrap();
    assert_eq!(act_state(import).await, "sent");
    let asked = cancel_run(&app, &first).await;
    assert_eq!(
        asked["state"],
        json!("handing_back"),
        "the import settles first"
    );
    let scan = rescan_for(&st, &deps, import, true).await;
    fake.arr.finish_scan(&scan);
    outbox.confirm(scan.id, 1, 1).await.unwrap();
    wait_act(&st.pool, scan.id, "confirmed").await;
    let run = run_of(first.clone()).await;
    assert_eq!(
        (run.state.as_str(), run.detail.as_deref(), run.act_id),
        ("handing_back", Some(CANCEL_NOTE), None),
        "the run says so while its profile change goes"
    );
    // The runs pass leaves it to its hand-back, which sends the profile change.
    runs::pass(&deps, &tdarr).await.unwrap();
    let edit = run_of(first.clone()).await.act_id.unwrap();
    assert_ne!(edit, import);
    outbox.send(edit).await.unwrap();
    assert_eq!(
        fake.arr.puts.lock().unwrap().len(),
        1,
        "the profile change went"
    );
    outbox.confirm(edit, 1, 1).await.unwrap();
    let run = wait_for(&st.pool, &first, "imported").await;
    assert_eq!(run.detail.as_deref(), Some(CANCEL_NOTE));
    let closed = closed_of(first.clone()).await;
    assert_eq!(
        (&closed["state"], &closed["detail"]),
        (&json!("imported"), &json!(CANCEL_NOTE))
    );
    assert_eq!(
        singularr::notify::model::event_of("processing_run_closed", &closed),
        Some("processing.finished")
    );
    let (_, detail) = call(
        &app,
        "GET",
        &format!("/api/v1/processing/runs/{first}"),
        None,
    )
    .await;
    let after = &detail["controller"]["handback"]["after"];
    assert_eq!(
        (&after["done"], &after["state"]),
        (&json!(true), &json!("confirmed")),
        "{detail}"
    );

    // Asked while the profile change waits to be sent: the change is left to go, and goes.
    reset();
    let (second, _, _) = inserted_run(
        &st,
        &place,
        "0000000e",
        &downscale,
        frame.clone(),
        name,
        Some("SHH"),
        None,
    )
    .await;
    handback::pass(&deps, "tdarr").await.unwrap();
    let import = run_of(second.clone()).await.act_id.unwrap();
    outbox.send(import).await.unwrap();
    let scan = rescan_for(&st, &deps, import, true).await;
    fake.arr.finish_scan(&scan);
    outbox.confirm(scan.id, 1, 1).await.unwrap();
    wait_act(&st.pool, scan.id, "confirmed").await;
    handback::pass(&deps, "tdarr").await.unwrap();
    let edit = run_of(second.clone()).await.act_id.unwrap();
    assert_ne!(edit, import);
    assert_eq!(act_state(edit).await, "pending");
    let asked = cancel_run(&app, &second).await;
    assert_eq!(
        (&asked["state"], &asked["detail"]),
        (&json!("handing_back"), &json!(CANCEL_NOTE)),
        "{asked}"
    );
    assert_eq!(
        act_state(edit).await,
        "pending",
        "the profile change is not canceled"
    );
    outbox.send(edit).await.unwrap();
    assert_eq!(
        fake.arr.puts.lock().unwrap().len(),
        2,
        "the profile change went"
    );
    outbox.confirm(edit, 1, 1).await.unwrap();
    let run = wait_for(&st.pool, &second, "imported").await;
    assert_eq!(run.detail.as_deref(), Some(CANCEL_NOTE));

    // Asked before the pass sends the profile change, no act of the run on its way: the run
    // stays handing back with the cancel noted, and the next pass sends the change.
    reset();
    let (third, _, _) = inserted_run(
        &st,
        &place,
        "0000000f",
        &downscale,
        frame,
        name,
        Some("SHH"),
        None,
    )
    .await;
    handback::pass(&deps, "tdarr").await.unwrap();
    let import = run_of(third.clone()).await.act_id.unwrap();
    outbox.send(import).await.unwrap();
    let scan = rescan_for(&st, &deps, import, true).await;
    fake.arr.finish_scan(&scan);
    outbox.confirm(scan.id, 1, 1).await.unwrap();
    wait_act(&st.pool, scan.id, "confirmed").await;
    assert!(run_of(third.clone()).await.act_id.is_none());
    let asked = cancel_run(&app, &third).await;
    assert_eq!(
        (&asked["state"], &asked["detail"], &asked["act"]),
        (&json!("handing_back"), &json!(CANCEL_NOTE), &Value::Null),
        "{asked}"
    );
    runs::pass(&deps, &tdarr).await.unwrap();
    let edit = run_of(third.clone()).await.act_id.unwrap();
    assert_ne!(edit, import);
    outbox.send(edit).await.unwrap();
    assert_eq!(
        fake.arr.puts.lock().unwrap().len(),
        3,
        "the profile change went"
    );
    outbox.confirm(edit, 1, 1).await.unwrap();
    let run = wait_for(&st.pool, &third, "imported").await;
    assert_eq!(run.detail.as_deref(), Some(CANCEL_NOTE));
    assert_eq!(
        fake.arr.posts.lock().unwrap().len(),
        3,
        "one import for each run that went through"
    );

    // A queued catalog rescan must finish even when cancellation arrives after placement.
    reset();
    let frame = json!({"integration":"radarr","type":"radarr","movie":MOVIE,"file":456});
    let (fourth, _, _) = inserted_run(
        &st,
        &place,
        "00000010",
        NAMED,
        frame,
        name,
        Some("SHH"),
        None,
    )
    .await;
    handback::pass(&deps, "tdarr").await.unwrap();
    let writer = run_of(fourth.clone()).await.act_id.unwrap();
    outbox.send(writer).await.unwrap();
    outbox.confirm(writer, 1, 1).await.unwrap();
    handback::pass(&deps, "tdarr").await.unwrap();
    let scan_id = run_of(fourth.clone()).await.act_id.unwrap();
    let (status, _) = call(
        &app,
        "POST",
        &format!("/api/v1/acts/{scan_id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let asked = cancel_run(&app, &fourth).await;
    assert_eq!(asked["state"], "handing_back");
    assert_eq!(asked["detail"], CANCEL_NOTE);
    assert_eq!(act_state(scan_id).await, "pending");
    outbox.send(scan_id).await.unwrap();
    let scan = wait_act(&st.pool, scan_id, "sent").await;
    fake.arr.finish_scan(&scan);
    outbox.confirm(scan_id, 1, 1).await.unwrap();
    assert_eq!(
        wait_for(&st.pool, &fourth, "imported")
            .await
            .detail
            .as_deref(),
        Some(CANCEL_NOTE)
    );
    t.drop_db().await;
}
