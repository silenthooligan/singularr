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

#[cfg(target_os = "linux")]
#[path = "runs_cases/library_files.rs"]
mod library_files;
#[path = "runs_cases/runner_trials.rs"]
mod runner_trials;
#[path = "runs_cases/speech.rs"]
mod speech;

struct TestDb {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDb {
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
const TDARR: &str = "http://10.0.0.60:8266";
const FILES: &str = "FileJSONDB";
const FFMPEG: &str = "/usr/local/bin/ffmpeg";
const FFPROBE: &str = "/usr/local/bin/ffprobe";
const NAME: &str = "Film (2001) [Bluray-1080p][DTS 5.1][x264]-GRP.mkv";

const SECOND_MOVIES: &str = "http://192.0.2.75:7878";
const SECOND_SHOWS: &str = "http://192.0.2.76:8989";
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
    flow_read_down: Mutex<bool>,
    calls: Mutex<Vec<(String, Value)>>,
    nodes: Mutex<Value>,
    /// The nodes cannot be read: the connection is refused.
    nodes_down: Mutex<bool>,
    queue_rows: Mutex<Vec<Value>>,
    reports: Mutex<Value>,
    /// Tdarr answers a scan request but writes the file's record later, as the test says.
    late: Mutex<bool>,
    /// The version of the step runner Tdarr has.
    step_runner: Mutex<Option<String>>,
    arr: FakeArr,
    other_arr: FakeArr,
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
    /// A name holding this text parses with the quality Unknown.
    unknown: Mutex<Option<String>>,
    /// A read of one season's episodes does not answer.
    season_down: Mutex<bool>,
    /// The statuses a command takes at its next reads, one a read.
    scripts: Mutex<BTreeMap<i64, Vec<&'static str>>>,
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

    /// The manager runs a manual import an earlier hand-back queued: the file at the path it
    /// names becomes the movie's file, the old one gone; a path with no file fails the command
    /// and changes nothing.
    fn run_import(&self, id: i64, movie_folder: &str) {
        let mut commands = self.commands.lock().unwrap();
        let command = commands.get_mut(&id).unwrap();
        let path = command["body"]["files"][0]["path"]
            .as_str()
            .unwrap()
            .to_string();
        if !Path::new(&path).is_file() {
            command["status"] = json!("failed");
            command["message"] = json!("File not found");
            return;
        }
        let name = Path::new(&path).file_name().unwrap().to_str().unwrap();
        let target = format!("{movie_folder}/{name}");
        let mut files = self.files.lock().unwrap();
        for old in files.get(&MOVIE).into_iter().flatten() {
            let _ = std::fs::remove_file(old["path"].as_str().unwrap());
        }
        std::fs::copy(&path, &target).unwrap();
        let size = std::fs::metadata(&target).unwrap().len();
        files.insert(
            MOVIE,
            vec![json!({"id": 777, "path": target, "relativePath": name,
            "size": size, "quality": {"quality": {"id": 7, "name": "Bluray-1080p"}}})],
        );
        command["status"] = json!("completed");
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
            (Method::Get, "/api/v3/episode")
                if *self.season_down.lock().unwrap() && id_of("seasonNumber").is_some() =>
            {
                Err("no answer for /api/v3/episode".to_string())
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
                let unknown = self
                    .unknown
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|u| title.contains(u.as_str()));
                let quality = if unknown {
                    json!({"quality": {"id": 0, "name": "Unknown"}, "revision": {"version": 1}})
                } else {
                    json!({"quality": {"id": 7, "name": "Bluray-1080p", "source": "bluray", "resolution": 1080},
                           "revision": {"version": 1, "real": 0, "isRepack": false}})
                };
                let mut answer = json!({"title": title, "customFormatScore": score,
                    "customFormats": [{"id": 1, "name": format!("Group {}", Self::group_of(&title))}],
                    "languages": [{"id": 1, "name": "English"}]});
                if sonarr {
                    answer["series"] = json!({"id": SERIES});
                    answer["parsedEpisodeInfo"] = json!({"quality": quality});
                } else {
                    let movie = if url.origin().ascii_serialization() == SECOND_MOVIES {
                        124
                    } else {
                        MOVIE
                    };
                    answer["movie"] = json!({"id": movie});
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
                if let Some(next) = self
                    .scripts
                    .lock()
                    .unwrap()
                    .get_mut(&id)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.remove(0))
                    && let Some(c) = self.commands.lock().unwrap().get_mut(&id)
                {
                    c["status"] = json!(next);
                }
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
        if matches!(
            url.origin().ascii_serialization().as_str(),
            SECOND_MOVIES | SECOND_SHOWS
        ) {
            return self.other_arr.send(&url, req);
        }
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
            "/api/v2/search-flow-plugins" => {
                let plugins: Value =
                    serde_json::from_str(include_str!("fixtures/stock_tdarr_plugins.json"))
                        .unwrap();
                let name = data["string"].as_str().unwrap_or_default();
                if name == "singularrStep"
                    && let Some(version) = &*self.step_runner.lock().unwrap()
                {
                    let held = json!({"pluginName": name, "sourceRepo": "Local", "version": version,
                                      "requiresVersion": "2.11.01", "inputs": []});
                    return ok(json!([[held], "Local"]).to_string());
                }
                ok(plugins[name].to_string())
            }
            "/api/v2/sync-plugins" => ok(r#""OK""#.to_string()),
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
                    "getById"
                        if collection == "FlowsJSONDB" && *self.flow_read_down.lock().unwrap() =>
                    {
                        Err("Flow unavailable".into())
                    }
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
            "/api/v2/scan-files" if *self.late.lock().unwrap() => ok("\"OK\""),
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
            "/api/v2/client/status-tables" => {
                let rows = self.queue_rows.lock().unwrap();
                ok(json!({"array": *rows, "totalCount": rows.len()}).to_string())
            }
            _ => Err(format!("no answer for POST {path}")),
        }
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// Drop the second storage tree even if worker startup fails.
struct SecondaryStorage(PathBuf);

impl Drop for SecondaryStorage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

enum Storage {
    Primary,
    RecordingFolder,
    SecondManager,
}

/// A primary movie library, queue and flows, with optional secondary storage.
struct Place {
    top: PathBuf,
    second: Option<SecondaryStorage>,
    worker: std::process::Child,
}

impl Place {
    fn new(test: &str) -> Place {
        Self::with_storage(test, Storage::Primary)
    }

    fn with_storage(test: &str, storage: Storage) -> Place {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let top = std::env::temp_dir().join(format!("singularr-runs-{test}-{nanos:x}"));
        for d in [
            "media/movies/Film (2001)",
            "media/shows",
            "media/bridge/queue",
            "flows",
        ] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        let ipc = top.join("ipc");
        std::fs::create_dir(&ipc).unwrap();
        let roots = top.join("roots.json");
        let mut libraries = vec![top.join("media/movies"), top.join("media/shows")];
        let mut staging = vec![top.join("media/bridge/queue")];
        // The recording mount is beside the flows folder. The second
        // manager's movies, series and queue get a distinct filesystem on Linux.
        let second = (!matches!(storage, Storage::Primary)).then(|| {
            let dir = if cfg!(target_os = "linux") && matches!(storage, Storage::SecondManager) {
                Path::new("/dev/shm").join(top.file_name().unwrap())
            } else {
                top.join("other")
            };
            let mut create = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                create.mode(0o700);
            }
            create.create(&dir).unwrap();
            let root = SecondaryStorage(dir);
            for child in ["movies", "shows", "queue"] {
                std::fs::create_dir(root.0.join(child)).unwrap();
            }
            libraries.push(root.0.join("movies"));
            libraries.push(root.0.join("shows"));
            staging.push(root.0.join("queue"));
            root
        });
        let selected = json!({"libraries":libraries,"staging":staging});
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
        Place {
            top,
            second,
            worker,
        }
    }

    fn at(&self, rel: &str) -> String {
        let path = match (&self.second, Path::new(rel).strip_prefix("other")) {
            (Some(root), Ok(item)) => root.0.join(item),
            _ => self.top.join(rel),
        };
        path.to_string_lossy().into_owned()
    }

    fn movie_folder(&self) -> String {
        self.at("media/movies/Film (2001)")
    }

    fn source(&self) -> String {
        format!("{}/{NAME}", self.movie_folder())
    }

    fn queue(&self) -> String {
        self.at("media/bridge/queue")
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
    state_with(pool, journal, fake, flows, true, true)
}

/// The state, with Tdarr configured or not and the placement worker's socket set or not.
fn state_with(
    pool: &PgPool,
    journal: Journal,
    fake: &Arc<FakeTdarr>,
    flows: &str,
    tdarr: bool,
    worker: bool,
) -> AppState {
    state_with_root(pool, journal, fake, flows, tdarr, worker, None)
}

fn state_with_root(
    pool: &PgPool,
    journal: Journal,
    fake: &Arc<FakeTdarr>,
    flows: &str,
    tdarr: bool,
    worker: bool,
    movies: Option<String>,
) -> AppState {
    state_for_sources(pool, journal, fake, flows, (tdarr, worker), movies, false)
}

fn state_for_sources(
    pool: &PgPool,
    journal: Journal,
    fake: &Arc<FakeTdarr>,
    flows: &str,
    (tdarr, worker): (bool, bool),
    movies: Option<String>,
    second: bool,
) -> AppState {
    let flows: &'static str = Box::leak(flows.to_string().into_boxed_str());
    let mut env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
        ("RADARR_URL", RADARR),
        ("RADARR_API_KEY", "k"),
        ("SONARR_URL", SONARR),
        ("SONARR_API_KEY", "k"),
        ("SINGULARR_FLOWS", flows),
    ]);
    if tdarr {
        env.insert("TDARR_URL", TDARR);
    }
    let mut config = Config::from(&env).unwrap();
    let other = SECOND_MOVIES;
    if second {
        let mut manager = config.integration("radarr").unwrap().clone();
        manager.id = "radarr-other".into();
        manager.name = "Other movies".into();
        manager.url = Some(other.into());
        config.integrations.push(manager);
        let mut arr = config
            .arrs
            .iter()
            .find(|a| a.id == "radarr")
            .unwrap()
            .clone();
        arr.id = "radarr-other".into();
        arr.library = arr.id.clone();
        arr.url = Some(other.into());
        config.arrs.push(arr);
        let mut shows = config.integration("sonarr").unwrap().clone();
        shows.id = "sonarr-other".into();
        shows.name = "Other shows".into();
        shows.url = Some(SECOND_SHOWS.into());
        config.integrations.push(shows);
        let mut arr = config
            .arrs
            .iter()
            .find(|a| a.id == "sonarr")
            .unwrap()
            .clone();
        arr.id = "sonarr-other".into();
        arr.library = arr.id.clone();
        arr.url = Some(SECOND_SHOWS.into());
        config.arrs.push(arr);
    }
    config.movie_folders.roots.extend(movies);
    config.videos.root = Path::new(flows)
        .parent()
        .unwrap()
        .join("other")
        .to_string_lossy()
        .into_owned();
    config.placement_socket = worker.then(|| {
        Path::new(flows)
            .parent()
            .unwrap()
            .join("ipc/writer.sock")
            .to_string_lossy()
            .into_owned()
    });
    let mut allow = Allowlist::with_metadata_providers();
    if second {
        allow
            .allow_integration(
                "sonarr-other",
                SECOND_SHOWS,
                singularr::engines::arr::calls(singularr::core::config::ArrKind::Sonarr),
            )
            .unwrap();
        allow
            .allow_integration(
                "radarr-other",
                other,
                singularr::engines::arr::calls(singularr::core::config::ArrKind::Radarr),
            )
            .unwrap();
    }
    if tdarr {
        allow
            .allow_integration("tdarr", TDARR, singularr::engines::tdarr::calls())
            .unwrap();
    }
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

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call_as(app, OWNER, method, path, body).await
}

/// A call with this header for who calls: the owner's ([`OWNER`]) or a key's
/// (`("authorization", "Bearer ...")`).
async fn call_as(
    app: &axum::Router,
    who: (&str, &str),
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(who.0, who.1);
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

/// What the import pass runs with.
fn imports_of(st: &AppState) -> singularr::import::ImportDeps {
    singularr::import::ImportDeps::of(
        &st.config,
        st.pool.clone(),
        st.journal.clone(),
        st.policy.clone(),
        Arc::new(singularr_core::edition::EditionList::shipped().clone()),
        st.metadata.clone(),
    )
}

/// The outbox as the server runs it: the acts of the placement worker on library files with it.
fn every_act(st: &AppState) -> outbox::Outbox {
    singularr::import::place::with_upgrade(st.outbox(), &imports_of(st), true)
}

fn acts_runtime(st: &AppState) -> runtime::Running {
    let own = PgPoolOptions::new()
        .max_connections(8)
        .connect_lazy_with(st.pool.connect_options().as_ref().clone());
    let acts = Arc::new(every_act(st));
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
    let (status, refusal) = call(&app, "POST", "/api/v1/processing/runs", Some(ask.clone())).await;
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

    // Process, with the three fields the plan was asked with: the run is queued in the hand class
    // of the worker the plan is for.
    let start = ask.clone();
    assert!(start.get("service").is_none());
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
    // The stage records the source's tracks beside its running time: what the hand-back's checks
    // compare the output's with.
    let frame = store::papers(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap()["frame"]
        .clone();
    let tracks = frame["source_tracks"]
        .as_array()
        .expect("the source's tracks");
    let kinds: Vec<(&str, Option<&str>)> = tracks
        .iter()
        .map(|t| (t["kind"].as_str().unwrap(), t["language"].as_str()))
        .collect();
    assert_eq!(kinds, [("video", None), ("audio", Some("eng"))], "{frame}");
    assert!(
        tracks
            .iter()
            .all(|t| (t["seconds"].as_f64().unwrap() - 1.0).abs() < 0.05),
        "{frame}"
    );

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

    // Editing a worker graph changes the next delivery only. This worker already
    // owns its file and the evidence stays on the plan it started with.
    let (doc_key, applied) = {
        let mut docs = fake.docs.lock().unwrap();
        let (key, graph) = docs
            .iter_mut()
            .find(|((_, id), _)| id == "singularr-convert-hevc")
            .unwrap();
        let applied = graph.clone();
        graph["flowPlugins"][0]["fpEnabled"] = json!(false);
        (key.clone(), applied)
    };
    assert!(frame["steps_hash"].is_string());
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
    let finished = store::papers(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap();
    assert_eq!(finished["frame"]["steps_hash"], frame["steps_hash"]);
    assert_eq!(fake.paths("scan"), std::slice::from_ref(&queue_path));
    fake.docs.lock().unwrap().insert(doc_key, applied);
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
    {
        use singularr::core::model::{Area, Grant, SINGULARR};
        let limited = key_with(
            &st,
            "Runs without cancel",
            vec![Grant::only(Area::Processing, &[(SINGULARR, &["runs"])])],
        )
        .await;
        let (_, restricted) = call_as(
            &app,
            ("authorization", &limited),
            "GET",
            &format!("/api/v1/processing/runs/{id}"),
            None,
        )
        .await;
        assert_eq!(restricted["controller"]["canCancel"], false, "{restricted}");
    }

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

    // A plan saved before the launcher restriction cannot be sent on retry.
    // The same resolved steps are supported by a native worker.
    let original = store::papers(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap();
    let mut legacy = original.clone();
    legacy["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"audio","index":99,
        "settings":{"codec":"copy","compat":{"codec":"aac"}}}));
    let plan = serde_json::from_value(legacy.clone()).unwrap();
    assert!(runs::launcher_audio_issue(&plan, true).is_none());
    assert!(runs::launcher_audio_issue(&plan, false).is_some());
    sqlx::query("UPDATE processing_runs SET plan=$2 WHERE id=$1")
        .bind(&id)
        .bind(&legacy)
        .execute(&st.pool)
        .await
        .unwrap();
    let (refused, why) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/retry"),
        None,
    )
    .await;
    assert_eq!(refused, StatusCode::CONFLICT, "{why}");
    assert!(
        why["detail"]
            .as_str()
            .unwrap()
            .contains("compatibility track"),
        "{why}"
    );
    assert_eq!(fake.paths("scan").len(), 1);
    assert!(fake.paths("removeOne").is_empty());
    sqlx::query("UPDATE processing_runs SET plan=$2 WHERE id=$1")
        .bind(&id)
        .bind(&original)
        .execute(&st.pool)
        .await
        .unwrap();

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
         VALUES ('bridge:j1', 'bridge', 'j1', 'hevc', 'staged', now(), $1, '{}')",
    )
    .bind(place.source())
    .execute(&st.pool)
    .await
    .unwrap();
    let (status, held) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{held}");
    assert_eq!(held["run"], json!("bridge:j1"));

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

/// A processing rule on one of Singularr's flows (#254 S11): a flow not applied holds and a flow
/// that is not in force holds, each saying why; in shadow the rule logs the run it would queue and
/// queues none; switched on it queues one run of the class `rule` of the applied version, and the
/// same file imported again queues no second run. A title Protected from processing is refused by
/// the on rule, by a rule in shadow and by Process, each naming the protection. A flow that became
/// a draft holds.
#[tokio::test]
async fn a_rule_on_a_singularr_flow_shadows_then_queues_one_run_of_its_class() {
    use singularr::processing::protections;
    use singularr::processing::rules::{self, RuleBody, RuleConditions};
    use singularr::processing::triggers::Starter;
    let Some(t) = TestDb::new("flow_rules").await else {
        return;
    };
    let place = Place::new("flow-rules");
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
    let starter = singularr::api::processing_runs::RuleStarter(st.clone());
    let policy = ActivePolicy::builtin().policy;
    let outbox = st.outbox();
    let pass = || {
        rules::import_pass_with(
            &t.pool,
            &journal,
            &st.engines,
            &policy,
            true,
            &outbox,
            Some(&starter as &dyn Starter),
        )
    };
    let rule = |name: &str, enabled: bool, flow: &str| RuleBody {
        name: name.to_string(),
        enabled,
        when: rules::ON_IMPORT.to_string(),
        at_once: None,
        conditions: RuleConditions {
            file: serde_json::from_value(json!({"video_codec": ["H264"]})).unwrap(),
            ..RuleConditions::default()
        },
        service: "singularr".to_string(),
        flow: flow.to_string(),
    };
    let add = |body: RuleBody| {
        let pool = t.pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            store::insert_rule(&mut conn, &body, ACTOR).await.unwrap()
        }
    };
    let watch = add(rule("Convert H.264", false, "convert-hevc")).await;
    // A shadow rule needs the controller too. The first pass saves the
    // boundary so that an import during startup cannot fall through.
    let baseline = singularr::core::store::latest_event_id(&t.pool)
        .await
        .unwrap();
    assert!(
        rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox)
            .await
            .is_err()
    );
    assert_eq!(store::rules_cursor(&t.pool).await.unwrap(), Some(baseline));
    let gone = add(rule("Gone", true, "no-such-flow")).await;
    let copy: i64 = sqlx::query_scalar("SELECT id FROM copies")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let import = || {
        let pool = t.pool.clone();
        let journal = journal.clone();
        async move {
            let mut tx = journal.begin(&pool).await.unwrap();
            tx.append_one(singularr::core::journal::event(
                "copy_added",
                "copy",
                copy,
                "sync:radarr",
                json!({}),
            ))
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
    };
    let newest = |id: i64| {
        let pool = t.pool.clone();
        async move {
            let log = store::rule_log(&pool, id, 50).await.unwrap();
            let e = log.first().expect("an entry").clone();
            (e.outcome, e.detail, e.run_id)
        }
    };
    let rule_runs = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM processing_runs WHERE class = 'rule'",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    // An unbound starter cannot consume this import, including the shadow decision.
    let before = store::rules_cursor(&t.pool).await.unwrap();
    import().await;
    let starting = rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox)
        .await
        .expect_err("the controller is starting");
    assert!(starting.contains("starting"));
    assert_eq!(store::rules_cursor(&t.pool).await.unwrap(), before);
    assert!(
        store::rule_log(&t.pool, watch.id, 50)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(rule_runs().await, 0);
    // Before Apply the flow holds, and a flow not in force holds: each says why, nothing runs.
    assert_eq!(pass().await.unwrap().imports, 1);
    assert_eq!(pass().await.unwrap().imports, 0);
    assert_eq!(
        newest(watch.id).await,
        ("held".to_string(), Some("Needs Apply".to_string()), None)
    );
    assert_eq!(
        newest(gone.id).await,
        ("held".to_string(), Some("Flow missing".to_string()), None)
    );
    let (status, applied) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");

    // In shadow: the run it would queue, and none queued.
    import().await;
    pass().await.unwrap();
    assert_eq!(
        newest(watch.id).await,
        (
            "shadow".to_string(),
            Some("Convert to HEVC, version 1".to_string()),
            None
        )
    );
    assert_eq!(rule_runs().await, 0);

    // On: one run of the class `rule` of the applied version, named on the entry.
    let mut on = rule("Convert H.264", true, "convert-hevc");
    on.enabled = true;
    let mut conn = t.pool.acquire().await.unwrap();
    store::update_rule(&mut conn, watch.id, &on, ACTOR)
        .await
        .unwrap()
        .unwrap();
    drop(conn);
    import().await;
    let passed = pass().await.unwrap();
    assert_eq!((passed.imports, passed.sent), (1, 1), "{passed:?}");
    let (outcome, detail, run) = newest(watch.id).await;
    assert_eq!(
        (outcome.as_str(), detail.as_deref()),
        ("queued", Some("Convert to HEVC, version 1"))
    );
    let run = store::one(&t.pool, &run.expect("the run queued"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            run.class.as_deref(),
            run.state.as_str(),
            run.flow_key.as_deref(),
            run.flow_version,
            run.integration.as_str()
        ),
        (
            Some("rule"),
            "queued",
            Some("convert-hevc"),
            Some(1),
            "tdarr"
        )
    );
    assert_eq!(
        run.requested_by.as_deref(),
        Some(format!("rule:{}", watch.id).as_str())
    );
    assert_eq!(rule_runs().await, 1);

    // The same file again: no second run.
    import().await;
    pass().await.unwrap();
    assert_eq!(
        newest(watch.id).await,
        (
            "skipped".to_string(),
            Some("Queued before".to_string()),
            None
        )
    );
    assert_eq!(rule_runs().await, 1);

    // Protected from processing: the on rule, a rule in shadow and Process refuse the title.
    let (status, set) = call(
        &app,
        "PUT",
        "/api/v1/processing/protections/movie-603",
        Some(json!({"reason": "Keep the remux"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{set}");
    assert_eq!(
        (&set["title"], &set["reason"]),
        (&json!("movie-603"), &json!("Keep the remux"))
    );
    let shadow = add(rule("Watch H.264", false, "convert-hevc")).await;
    import().await;
    pass().await.unwrap();
    for id in [watch.id, shadow.id] {
        assert_eq!(
            newest(id).await,
            (
                "skipped".to_string(),
                Some(protections::PROTECTED.to_string()),
                None
            )
        );
    }
    assert_eq!(rule_runs().await, 1);
    let ask =
        json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc", "service": "tdarr"});
    let (status, refused) = call(&app, "POST", "/api/v1/processing/runs", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(
        refused["plan"]["why"],
        json!("Protected from processing"),
        "{refused}"
    );
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask)).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (&plan["canRun"], &plan["why"]),
        (&json!(false), &json!("Protected from processing"))
    );
    let title: i64 = sqlx::query_scalar("SELECT id FROM titles")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let held = protections::in_force(&t.pool, title, &[])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (held.set_by.as_str(), held.reason.as_deref()),
        (ACTOR, Some("Keep the remux"))
    );

    // The protection does not cancel a queued rule run. If it later fails,
    // it cannot be reopened while the same protection holds.
    let queued = store::one(&t.pool, &run.id).await.unwrap().unwrap();
    assert_eq!(queued.state, "queued");
    sqlx::query("UPDATE processing_runs SET state='failed', failure='enqueue', finished_at=now() WHERE id=$1")
        .bind(&run.id).execute(&t.pool).await.unwrap();
    let (status, body) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{}/retry", run.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["detail"], protections::PROTECTED);

    // Cleared, and the flow a draft (the controller without its launcher): the rules hold, with
    // the draft's words.
    let (status, _) = call(
        &app,
        "DELETE",
        "/api/v1/processing/protections/movie-603",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    std::fs::write(
        place.top.join("flows/_controller.toml"),
        format!(
            "library_template = \"_library.json\"\n\n[[root]]\nid = \"plex\"\npath = \"{}\"\ncache = \"{}\"\n",
            place.queue(),
            place.at("media/transcode")
        ),
    )
    .unwrap();
    import().await;
    pass().await.unwrap();
    assert_eq!(
        newest(shadow.id).await,
        (
            "held".to_string(),
            Some("Needs the step runner".to_string()),
            None
        )
    );
    assert_eq!(rule_runs().await, 1);

    acts.stop().await;
    t.drop_db().await;
}

/// The movie, its flow recorded and applied, Tdarr's `enqueue` on: what a rule on one of
/// Singularr's flows needs to queue a run.
struct Ruled {
    t: TestDb,
    place: Place,
    fake: Arc<FakeTdarr>,
    st: AppState,
    app: axum::Router,
    acts: runtime::Running,
}

async fn ruled(name: &str) -> Option<Ruled> {
    ruled_sources(name, false).await
}

async fn ruled_sources(name: &str, second: bool) -> Option<Ruled> {
    let t = TestDb::new(name).await?;
    let place = Place::with_storage(
        name,
        if second {
            Storage::SecondManager
        } else {
            Storage::Primary
        },
    );
    if !make_movie(&place.source()) {
        t.drop_db().await;
        return None;
    }
    write_flows(&place);
    if second {
        use std::io::Write;
        let queue = place.at("other/queue");
        let cache = place.at("other/cache");
        std::fs::create_dir_all(&queue).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(place.at("flows/_controller.toml"))
            .unwrap();
        writeln!(
            config,
            r#"
[[root]]
id = "second"
path = "{queue}"
cache = "{cache}""#
        )
        .unwrap();
    }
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
    let st = state_for_sources(
        &t.pool,
        journal.clone(),
        &fake,
        &place.at("flows"),
        (true, true),
        None,
        second,
    );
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
    Some(Ruled {
        t,
        place,
        fake,
        st,
        app,
        acts,
    })
}

impl Ruled {
    /// A second record of the movie under the same file name, in another library and folder:
    /// Radarr's movie 124 and its file 457. Its whole path.
    async fn second_copy(&self) -> String {
        let second = self.st.config.integration("radarr-other").is_some();
        let folder = self.place.at(if second {
            "other/movies/Film (2001) Other"
        } else {
            "media/movies/Film (2001) Other"
        });
        std::fs::create_dir_all(&folder).unwrap();
        let path = format!("{folder}/{NAME}");
        if second {
            // A wrong source with the same file name must fail the byte check.
            assert!(make_movie_with_picture(
                &path,
                "testsrc2=size=384x216:rate=25:duration=1"
            ));
        } else {
            std::fs::copy(self.place.source(), &path).unwrap();
        }
        let size = std::fs::metadata(&path).unwrap().len();
        let pool = &self.t.pool;
        sqlx::query("INSERT INTO libraries (id, name) VALUES ('radarr-other', 'Other movies')")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, path)
             SELECT 'radarr', 124, id, 'radarr-other', $1 FROM titles",
        )
        .bind(&folder)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                                 relative_path, release_name, name_source, parsed, held, size_bytes)
             SELECT title_id, 'radarr-other', 'radarr', 124, 457, relative_path, release_name,
                    name_source, parsed, held, $1
             FROM copies WHERE engine_file_id = 456",
        )
        .bind(size as i64)
        .execute(pool)
        .await
        .unwrap();
        let mut record = source_record(&path, size);
        record["id"] = json!(457);
        let manager = if second {
            &self.fake.other_arr
        } else {
            &self.fake.arr
        };
        manager.files.lock().unwrap().insert(124, vec![record]);
        path
    }

    /// The catalog's copy at this path.
    async fn copy_at(&self, path: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT c.id FROM copies c
             JOIN title_engines te ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
             WHERE te.path || '/' || c.relative_path = $1",
        )
        .bind(path)
        .fetch_one(&self.t.pool)
        .await
        .unwrap()
    }

    /// A rule on Singularr's `convert-hevc` for H.264 files in these libraries, through the API.
    async fn rule(&self, who: (&str, &str), name: &str, when: &str, libraries: &[&str]) -> i64 {
        let (status, made) = call_as(
            &self.app,
            who,
            "POST",
            "/api/v1/processing/rules",
            Some(rule_body(name, true, when, libraries)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        made["id"].as_i64().unwrap()
    }

    /// A rule's newest entry: its path, outcome, detail and run.
    async fn newest(&self, rule: i64) -> (String, String, Option<String>, Option<String>) {
        let log = store::rule_log(&self.t.pool, rule, 50).await.unwrap();
        let e = log.first().expect("an entry").clone();
        (e.path, e.outcome, e.detail, e.run_id)
    }

    /// The runs rules queued.
    async fn rule_runs(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM processing_runs WHERE class = 'rule'")
            .fetch_one(&self.t.pool)
            .await
            .unwrap()
    }

    /// The paths a rule claimed: sending, sent or queued.
    async fn claims(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT path FROM processing_rule_log
             WHERE outcome IN ('sending', 'sent', 'queued') ORDER BY id",
        )
        .fetch_all(&self.t.pool)
        .await
        .unwrap()
    }

    /// An import of this copy, as the catalog's sync writes it.
    async fn import(&self, copy: i64) {
        let mut tx = self.st.journal.begin(&self.t.pool).await.unwrap();
        tx.append_one(singularr::core::journal::event(
            "copy_added",
            "copy",
            copy,
            "sync:radarr",
            json!({}),
        ))
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn done(self) {
        self.acts.stop().await;
        self.t.drop_db().await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_recording_checks_only_the_chosen_output_on_the_placement_worker() {
    use chrono::{DateTime, SubsecRound, Utc};
    let Some(t) = TestDb::new("recording_placement").await else {
        return;
    };
    let place = Place::with_storage("recording_placement", Storage::RecordingFolder);
    let library = place.at("other/movies");
    let source = place.at("other/movies/Visit.mkv");
    if !make_movie(&source) {
        t.drop_db().await;
        return;
    }
    let original = std::fs::read(&source).unwrap();
    write_flows(&place);
    let other_queue = place.at("other/queue");
    let cache = place.at("other/cache");
    std::fs::create_dir_all(&cache).unwrap();
    let controller = place.at("flows/_controller.toml");
    let base = std::fs::read_to_string(&controller).unwrap();
    std::fs::write(
        &controller,
        format!(
            r#"{base}
[[root]]
id = "second"
path = "{other_queue}"
cache = "{cache}"
"#
        ),
    )
    .unwrap();
    let export = place.at("other/movies/export");
    std::fs::create_dir_all(&export).unwrap();
    let flows = place.at("flows");
    let library_id: String = sqlx::query_scalar(
        "INSERT INTO defined_libraries (creation_key,definition) VALUES ('test:video:trip',$1) RETURNING id")
        .bind(json!({"kind":"video","choices":{"displayName":"Trips","mode":"catalog","manager":null,"profile":null,"visible":true},
             "destinations":[{"root":library,"relative":""}]}))
        .fetch_one(&t.pool).await.unwrap();
    let meta = std::fs::metadata(&source).unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO home_movies (library_id,root,path,size_bytes,modified_at,read_title)
        VALUES ($1,$2,'Visit.mkv',$3,$4,'Visit') RETURNING id",
    )
    .bind(&library_id)
    .bind(&library)
    .bind(meta.len() as i64)
    .bind(DateTime::<Utc>::from(meta.modified().unwrap()).trunc_subsecs(6))
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &flows);
    let app = routes::router(st.clone());
    st.engines
        .access
        .set(&st.pool, &journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
    let acts = acts_runtime(&st);
    for (key, dest, expected) in [
        (
            "convert-hevc",
            "to = \"in_place\"".to_owned(),
            "paths_checked",
        ),
        (
            "copy-visit",
            format!(
                r#"to = "folder"
folder = "{export}""#
            ),
            "paths_checked",
        ),
        (
            "move-visit",
            format!(
                r#"to = "folder"
folder = "{export}"
remove_source = true"#
            ),
            "paths_checked",
        ),
        (
            "same-folder",
            format!(
                r#"to = "folder"
folder = "{library}""#
            ),
            "destination_conflict",
        ),
        (
            "no-export",
            format!(
                r#"to = "folder"
folder = "{export}/missing""#
            ),
            "paths_unavailable",
        ),
    ] {
        let (before, _) = FLOW.split_once("[output]").unwrap();
        let text = format!("{before}[output]\n{dest}\n").replace("convert-hevc", key);
        std::fs::write(place.at(&format!("flows/{key}.toml")), text).unwrap();
        flows::record_pinned(&t.pool, &journal, &flows::read_folder(&flows))
            .await
            .unwrap();
        let apply = format!("/api/v1/processing/flows/{key}/apply");
        let (status, res) = call(&app, "POST", &apply, Some(json!({}))).await;
        assert!(status.is_success(), "{res}");
        let url = format!("/api/v1/home-movies/{id}/facts?checkFlow={key}");
        let (status, view) = call(&app, "GET", &url, None).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        let rows = view["flows"].as_array().unwrap();
        let row = rows.iter().find(|r| r["key"] == key).unwrap();
        assert_eq!(row["placement"], expected, "{view}");
        assert!(!view.to_string().contains(&library));
        assert!(
            rows.iter()
                .filter(|r| r["key"] != key)
                .all(|r| r.get("placement").is_none())
        );
    }
    // Move a reachable root, then only its cache. Its id, the chosen
    // recording and the saved flow version stay the same in both cases.
    let key = "copy-visit";
    let url = format!("/api/v1/home-movies/{id}/facts?checkFlow={key}");
    let moved = place.at("other/queue/new");
    let scratch = place.at("other/cache/new");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    for (from, to) in [(&other_queue, &moved), (&cache, &scratch)] {
        let prior = std::fs::read_to_string(&controller).unwrap();
        assert!(prior.contains(from));
        std::fs::write(&controller, prior.replace(from, to)).unwrap();
        for reapplied in [false, true] {
            if reapplied {
                let apply = format!("/api/v1/processing/flows/{key}/apply");
                let (status, result) = call(&app, "POST", &apply, Some(json!({}))).await;
                assert!(status.is_success(), "{result}");
            }
            let (status, view) = call(&app, "GET", &url, None).await;
            assert_eq!(status, StatusCode::OK, "{view}");
            let row = view["flows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["key"] == key)
                .unwrap();
            assert_eq!(
                row["placement"],
                if reapplied {
                    "paths_checked"
                } else {
                    "not_applied"
                },
                "{row}"
            );
        }
    }
    assert!(std::fs::read_dir(&export).unwrap().next().is_none());
    assert_eq!(std::fs::read(&source).unwrap(), original);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processing_runs")
            .fetch_one(&t.pool)
            .await
            .unwrap(),
        0
    );
    acts.stop().await;
    t.drop_db().await;
}

#[cfg(target_os = "linux")]
async fn encode_av1_for_run(
    pool: &sqlx::PgPool,
    id: &str,
    folder: &str,
    path: &str,
    other: &str,
) -> Vec<u8> {
    let work = Path::new(folder).join("work");
    std::fs::create_dir_all(&work).unwrap();
    let output = work.join("Film (2001).mkv");
    let encoded = std::process::Command::new(FFMPEG)
        .args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-i",
            path,
            "-map",
            "0:v:0",
            "-map",
            "0:a:0",
            "-c:v",
            "libaom-av1",
            "-crf",
            "23",
            "-b:v",
            "0",
            "-cpu-used",
            "8",
            "-threads",
            "2",
            "-c:a",
            "libopus",
        ])
        .arg(&output)
        .status()
        .unwrap();
    assert!(encoded.success());
    let check = std::process::Command::new(FFPROBE)
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(check.status.success());
    let probe: Value = serde_json::from_slice(&check.stdout).unwrap();
    let tracks = &probe["streams"];
    assert_eq!(tracks[0]["codec_name"], "av1");
    assert_eq!(tracks[0]["width"], 384);
    assert_eq!(tracks[1]["codec_name"], "opus");
    let bytes = std::fs::read(&output).unwrap();
    assert_ne!(bytes, std::fs::read(other).unwrap());
    for step in store::steps_of(pool, id).await.unwrap() {
        evidence(folder, step.index as usize, &step.kind, true);
    }
    let streams:Vec<Value> = tracks.as_array().unwrap().iter().map(|s|json!({
        "index":s["index"],"type":s["codec_type"],"codec":s["codec_name"],"width":s["width"],
        "height":s["height"],"pix_fmt":s["pix_fmt"],"channels":s["channels"],"language":s["tags"]["language"]
    })).collect();
    std::fs::write(
        Path::new(folder).join("result.json"),
        json!({"ok":true,"not_needed":false,"reason":null,
        "output":{"path":output,"size":bytes.len(),"streams":streams},
        "toolkit":"test","node":"Test node","ended":chrono::Utc::now()})
        .to_string(),
    )
    .unwrap();
    bytes
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn recording_runs_export_and_replace_only_with_current_owner_approval() {
    use chrono::{DateTime, SubsecRound, Utc};
    async fn blocked_by(pool: &sqlx::PgPool, blocker: i32) {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                          AND $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(blocker)
                .fetch_one(pool)
                .await
                .unwrap();
                if blocked {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("expected a blocked transaction");
    }
    let Some(t) = TestDb::new("recording_runs").await else {
        return;
    };
    let place = Place::with_storage("recording_runs", Storage::RecordingFolder);
    let library = place.at("other/movies");
    let source = place.at("other/movies/Visit.mkv");
    if !make_movie_with_picture(&source, "testsrc2=size=384x216:rate=25:duration=1") {
        t.drop_db().await;
        return;
    }
    let original = std::fs::read(&source).unwrap();
    write_flows(&place);
    let other_queue = place.at("other/queue");
    let cache = place.at("other/cache");
    std::fs::create_dir_all(&cache).unwrap();
    let controller = place.at("flows/_controller.toml");
    let base = std::fs::read_to_string(&controller).unwrap();
    std::fs::write(
        &controller,
        format!(
            r#"{base}
[[root]]
id = "second"
path = "{other_queue}"
cache = "{cache}"
"#
        ),
    )
    .unwrap();
    let export = place.at("other/movies/export");
    std::fs::create_dir_all(&export).unwrap();
    let flows = place.at("flows");
    let library_id: String = sqlx::query_scalar(
        "INSERT INTO defined_libraries (creation_key,definition) VALUES ('test:video:trip',$1) RETURNING id")
        .bind(json!({"kind":"video","choices":{"displayName":"Trips","mode":"catalog","manager":null,"profile":null,"visible":true},
             "destinations":[{"root":library,"relative":""}]}))
        .fetch_one(&t.pool).await.unwrap();
    let meta = std::fs::metadata(&source).unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO home_movies (library_id,root,path,size_bytes,modified_at,read_title)
        VALUES ($1,$2,'Visit.mkv',$3,$4,'Visit') RETURNING id",
    )
    .bind(&library_id)
    .bind(&library)
    .bind(meta.len() as i64)
    .bind(DateTime::<Utc>::from(meta.modified().unwrap()).trunc_subsecs(6))
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone(), &fake, &flows);
    let app = routes::router(st.clone());
    st.engines
        .access
        .set(&st.pool, &journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
    let mut acts = acts_runtime(&st);

    let pool = &t.pool;
    let target = format!("/api/v1/home-movies/{id}/process");
    let query = format!("/api/v1/home-movies/{id}/facts?checkFlow=convert-av1");
    let deps = deps_of(&st, &place);
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    let token = key_with(
        &st,
        "processing",
        vec![singularr::core::model::Grant::whole(
            singularr::core::model::Area::Processing,
        )],
    )
    .await;
    let (before, _) = FLOW.split_once("[output]").unwrap();
    let base = before
        .replace("convert-hevc", "convert-av1")
        .replace("HEVC", "AV1")
        .replace("H265", "Av1")
        .replace("hevc", "av1");
    let file = place.at("flows/convert-av1.toml");
    let apply = "/api/v1/processing/flows/convert-av1/apply";
    let mut previous = None;
    for (action, dest) in [
        (
            "export-recording",
            format!("to = \"folder\"\nfolder = \"{export}\""),
        ),
        ("replace-recording", "to = \"in_place\"".to_owned()),
    ] {
        let permission = async |level| {
            st.engines
                .access
                .set_actions(
                    pool,
                    &journal,
                    ACTOR,
                    "placement",
                    &[(action.to_string(), level)],
                )
                .await
                .unwrap();
        };
        std::fs::write(&file, format!("{base}[output]\n{dest}\n")).unwrap();
        flows::record_pinned(pool, &journal, &flows::read_folder(&flows))
            .await
            .unwrap();
        let (status, res) = call(&app, "POST", apply, Some(json!({}))).await;
        assert!(status.is_success(), "{res}");
        let choice = |data: Value| {
            data["flows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["key"] == "convert-av1")
                .unwrap()["confirmation"]
                .clone()
        };
        let (status, view) = call(&app, "GET", &query, None).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert!(choice(view).is_null());
        permission(Access::Act).await;
        if let Some(old) = previous.take() {
            assert_eq!(
                call(&app, "POST", &target, Some(old)).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        let (_, view) = call(&app, "GET", &query, None).await;
        let confirmation = choice(view.clone());
        assert!(confirmation.is_string(), "{view}");
        let stale = json!({"flow":"convert-av1","confirmation":confirmation});
        // A new directory entry with the same name, size and timestamp cannot
        // reuse a destination check for the previous file.
        let fresh = Path::new(&source).with_extension("new");
        std::fs::write(&fresh, &original).unwrap();
        std::fs::File::open(&fresh)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        std::fs::rename(fresh, &source).unwrap();
        assert_eq!(
            call(&app, "POST", &target, Some(stale)).await.0,
            StatusCode::BAD_REQUEST
        );
        let (_, view) = call(&app, "GET", &query, None).await;
        let confirmation = choice(view.clone());
        assert!(confirmation.is_string(), "{view}");
        let ask = json!({"flow":"convert-av1","confirmation":confirmation});
        assert_eq!(
            call_as(
                &app,
                ("authorization", &token),
                "POST",
                &target,
                Some(ask.clone())
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        permission(Access::Read).await;
        assert_eq!(
            call(&app, "POST", &target, Some(ask.clone())).await.0,
            StatusCode::BAD_REQUEST
        );
        permission(Access::Act).await;
        let bad = json!({"flow":"convert-av1","confirmation":"old"});
        assert_eq!(
            call(&app, "POST", &target, Some(bad)).await.0,
            StatusCode::BAD_REQUEST
        );
        let (status, queued) = call(&app, "POST", &target, Some(ask.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        let canceled = queued["id"].as_str().unwrap();
        let detail = format!("/api/v1/processing/runs/{canceled}");
        for url in [&detail, &format!("{detail}/reports/example")] {
            assert_eq!(
                call_as(&app, ("authorization", &token), "GET", url, None)
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
        }
        for url in [
            "/api/v1/processing/runs",
            "/api/v1/processing",
            "/api/v1/processing/queue",
        ] {
            let (status, summary) =
                call_as(&app, ("authorization", &token), "GET", url, None).await;
            assert_eq!(status, StatusCode::OK, "{url}");
            assert!(!summary.to_string().contains(canceled), "{url}");
            assert!(!summary.to_string().contains("Visit.mkv"), "{url}");
        }
        let stop = format!("/api/v1/processing/runs/{canceled}/cancel");
        assert_eq!(
            call_as(&app, ("authorization", &token), "POST", &stop, None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        // Hold the flow check after admission. A cancellation which finds no
        // folder must not be followed by a late copy into that folder.
        let queued = store::one(pool, canceled).await.unwrap().unwrap();
        let roots = flows::read_folder(&flows).controller.unwrap().roots;
        let mut flow_lock = pool.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *flow_lock)
            .await
            .unwrap();
        store::lock_flow(&mut flow_lock, "convert-av1")
            .await
            .unwrap();
        let stop_staging = async {
            blocked_by(pool, blocker).await;
            cancel_run(&app, canceled).await;
            flow_lock.commit().await.unwrap();
        };
        let (result, ()) =
            tokio::join!(Box::pin(runs::stage(&deps, &queued, &roots)), stop_staging);
        assert!(!result.unwrap());
        wait_for(pool, canceled, "cancelled").await;
        assert!(
            !Path::new(queued.queue_path.as_deref().unwrap()).exists(),
            "copy after cancellation"
        );
        let peer = state(pool, journal.clone(), &fake, &flows);
        let enqueue = async |level| {
            peer.engines
                .access
                .set(pool, &journal, ACTOR, "tdarr", level)
                .await
                .unwrap();
        };
        let (status, queued) = call(&app, "POST", &target, Some(ask.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        enqueue(Access::Read).await;
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        let revoked = wait_for(pool, queued["id"].as_str().unwrap(), "failed").await;
        assert!(!Path::new(revoked.queue_path.as_deref().unwrap()).exists());
        assert!(choice(call(&app, "GET", &query, None).await.1).is_null());
        assert_eq!(
            call(&app, "POST", &target, Some(ask.clone())).await.0,
            StatusCode::BAD_REQUEST
        );
        enqueue(Access::Act).await;
        // A different replica can revoke enqueue after staging, while its
        // action sits in the outbox. The last check belongs at dispatch.
        acts.stop().await;
        let (status, queued) = call(&app, "POST", &target, Some(ask.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        let stopped = queued["id"].as_str().unwrap();
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        let staged = wait_for(pool, stopped, "staged").await;
        let scans = fake.paths("scan");
        Box::pin(runs::cancel(&deps, &tdarr, stopped, ACTOR))
            .await
            .unwrap();
        st.outbox().send(staged.act_id.unwrap()).await.unwrap();
        wait_for(pool, stopped, "cancelled").await;
        assert!(!Box::pin(runs::hand_over(&deps, &staged)).await.unwrap());
        assert_eq!(fake.paths("scan"), scans);
        let (status, queued) = call(&app, "POST", &target, Some(ask.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        let late = queued["id"].as_str().unwrap();
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        let staged = wait_for(pool, late, "staged").await;
        let send = staged.act_id.unwrap();
        let scans = fake.paths("scan");
        enqueue(Access::Read).await;
        st.outbox().send(send).await.unwrap();
        let stopped = wait_act(pool, send, "failed").await;
        assert_eq!(stopped.error_class.as_deref(), Some(outbox::ACCESS));
        assert_eq!(fake.paths("scan"), scans);
        let delivery = state(pool, journal.clone(), &fake, &flows);
        delivery
            .engines
            .access
            .refresh_actions(pool, "tdarr")
            .await
            .unwrap();
        enqueue(Access::Act).await;
        runs::pass(&deps, &tdarr).await.unwrap();
        let resumed = store::one(pool, late)
            .await
            .unwrap()
            .unwrap()
            .act_id
            .expect("staged run resumes after peer regrant");
        delivery.outbox().send(resumed).await.unwrap();
        assert_eq!(fake.paths("scan").len(), scans.len() + 1);
        delivery.outbox().confirm(resumed, 1, 1).await.unwrap();
        let waiting = wait_for(pool, late, "waiting").await;
        // The worker can reuse the same cache path while the permission
        // lock is held. Its new job must never receive the old cancellation.
        let path = waiting.queue_path.unwrap();
        fake.record(
            &path,
            "singularr-convert-av1-second",
            "Processing",
            Some("before"),
        );
        let copy = format!("{cache}/work/reused.mkv");
        fake.worker(Some((&copy, "before")));
        cancel_run(&app, late).await;
        let cancel: i64 =
            sqlx::query_scalar("SELECT id FROM acts WHERE request->>'run'=$1 AND action='cancel'")
                .bind(late)
                .fetch_one(pool)
                .await
                .unwrap();
        let mut grant = pool.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *grant)
            .await
            .unwrap();
        singularr_platform::integrations::lock_access(&mut grant, "tdarr", true)
            .await
            .unwrap();
        let next_job = async {
            blocked_by(pool, blocker).await;
            fake.worker(Some((&copy, "after")));
            grant.commit().await.unwrap();
        };
        let delivery = st.outbox();
        let (sent, ()) = tokio::join!(Box::pin(delivery.send(cancel)), next_job);
        assert_eq!(sent.unwrap(), "Failed: Worker moved on");
        let rejected = wait_act(pool, cancel, "failed").await;
        assert_eq!(rejected.request["job"], "before");
        assert!(
            !fake
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(p, _)| p.ends_with("/cancel-worker-item"))
        );
        fake.worker(None);
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        wait_for(pool, late, "cancelled").await;
        acts = acts_runtime(&st);
        let (status, queued) = call(&app, "POST", &target, Some(ask.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        let held = queued["id"].as_str().unwrap();
        permission(Access::Read).await;
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        let failed = wait_for(pool, held, "failed").await;
        assert_eq!(failed.failure.as_deref(), Some("stage"));
        for url in [
            "/api/v1/home",
            "/api/v1/workspace",
            "/api/v1/events",
            "/api/v1/journal",
        ] {
            let (status, view) = call_as(&app, ("authorization", &token), "GET", url, None).await;
            assert_eq!(status, StatusCode::OK, "{url}");
            let shown = view.to_string();
            assert!(
                !shown.contains(held) && !shown.contains("Visit.mkv"),
                "{url}"
            );
        }
        let events = call(&app, "GET", "/api/v1/events", None)
            .await
            .1
            .to_string();
        assert!(events.contains(held));
        let retry = format!("/api/v1/processing/runs/{held}/retry");
        assert_eq!(
            call_as(&app, ("authorization", &token), "POST", &retry, None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(std::fs::read(&source).unwrap(), original);
        permission(Access::Act).await;
        if action == "replace-recording" {
            let (status, queued) = call(&app, "POST", &target, Some(ask.clone())).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
            let blocked = queued["id"].as_str().unwrap();
            Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
            let staged = wait_for(pool, blocked, "waiting").await;
            let path = staged.queue_path.unwrap();
            encode_av1_for_run(pool, blocked, &staged.run_folder.unwrap(), &path, &source).await;
            fake.record(
                &path,
                "singularr-convert-av1-second",
                "Not required",
                Some(blocked),
            );
            fake.worker(None);
            permission(Access::Read).await;
            Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
            let refused = wait_for(pool, blocked, "refused").await;
            assert!(refused.act_id.is_none());
            assert_eq!(std::fs::read(&source).unwrap(), original);
            permission(Access::Act).await;
        }
        if action == "export-recording" {
            // Hold the index row through the last delivery check. Swap the
            // original while the writer is waiting for that lock.
            let (status, queued) = call(&app, "POST", &target, Some(ask.clone())).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
            let blocked = queued["id"].as_str().unwrap();
            Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
            let staged = wait_for(pool, blocked, "waiting").await;
            let path = staged.queue_path.unwrap();
            encode_av1_for_run(pool, blocked, &staged.run_folder.unwrap(), &path, &source).await;
            fake.record(
                &path,
                "singularr-convert-av1-second",
                "Not required",
                Some(blocked),
            );
            fake.worker(None);
            acts.stop().await;
            Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
            let placing = store::one(pool, blocked)
                .await
                .unwrap()
                .unwrap()
                .act_id
                .unwrap();
            let mut lock = pool.begin().await.unwrap();
            let blocker: i32 = sqlx::query_scalar(
                "SELECT pg_backend_pid() FROM home_movies WHERE id=$1 FOR UPDATE",
            )
            .bind(id)
            .fetch_one(&mut *lock)
            .await
            .unwrap();
            let swap = async {
                blocked_by(pool, blocker).await;
                let fresh = Path::new(&source).with_extension("swapped");
                std::fs::write(&fresh, &original).unwrap();
                std::fs::File::open(&fresh)
                    .unwrap()
                    .set_modified(meta.modified().unwrap())
                    .unwrap();
                std::fs::rename(fresh, &source).unwrap();
                lock.commit().await.unwrap();
            };
            let sender = st.outbox();
            let (result, ()) = tokio::join!(Box::pin(sender.send(placing)), swap);
            result.unwrap();
            wait_act(pool, placing, "failed").await;
            assert!(!Path::new(&export).join("Visit.mkv").exists());
            assert_eq!(std::fs::read(&source).unwrap(), original);
            acts = acts_runtime(&st);
        }
        let (_, view) = call(&app, "GET", &query, None).await;
        let ask = json!({"flow":"convert-av1","confirmation":choice(view)});
        // Identical content under a new inode also invalidates an accepted run.
        let (status, queued) = call(&app, "POST", &target, Some(ask)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        let fresh = Path::new(&source).with_extension("fresh");
        std::fs::write(&fresh, &original).unwrap();
        std::fs::File::open(&fresh)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        std::fs::rename(fresh, &source).unwrap();
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        let replaced = wait_for(pool, queued["id"].as_str().unwrap(), "failed").await;
        assert!(!Path::new(replaced.queue_path.as_deref().unwrap()).exists());
        let (_, view) = call(&app, "GET", &query, None).await;
        let ask = json!({"flow":"convert-av1","confirmation":choice(view)});
        let (status, started) = call(&app, "POST", &target, Some(ask.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{started}");
        assert_eq!(
            call(&app, "POST", &target, Some(ask.clone())).await.0,
            StatusCode::BAD_REQUEST
        );
        previous = Some(ask);
        let run = started["id"].as_str().unwrap();
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        let staged = wait_for(pool, run, "waiting").await;
        let folder = staged.run_folder.unwrap();
        let path = staged.queue_path.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        // The worker can report the file without a linked controller run.
        let cached = format!(
            "{cache}/working/{}",
            Path::new(&path).file_name().unwrap().to_str().unwrap()
        );
        fake.worker(Some((&cached, run)));
        *fake.queue_rows.lock().unwrap() =
            vec![json!({"_id":path}), json!({"_id":"/queue/other.mkv"})];
        let worker = "/api/v1/processing/workers/tdarr";
        let (status, own) = call(&app, "GET", worker, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(own["nodes"].to_string().contains(&cached));
        assert!(own["queue"].to_string().contains(&path));
        for url in [worker, "/api/v1/processing"] {
            let (status, view) = call_as(&app, ("authorization", &token), "GET", url, None).await;
            assert_eq!(status, StatusCode::OK, "{url}");
            let shown = view.to_string();
            assert!(shown.contains("other.mkv"), "{url}");
            assert!(
                !shown.contains(run) && !shown.contains("Visit.mkv"),
                "{url}"
            );
        }
        for (url, body) in [
            (format!("{worker}/nodes/n1/workers/w1/cancel"), None),
            (format!("{worker}/requeue"), Some(json!({"run":run}))),
            (format!("{worker}/requeue"), Some(json!({"path":path}))),
        ] {
            assert_eq!(
                call_as(&app, ("authorization", &token), "POST", &url, body)
                    .await
                    .0,
                StatusCode::FORBIDDEN,
                "{url}"
            );
        }
        fake.record(&path, "singularr-convert-av1-second", "Queued", Some(run));
        let converted = format!("{cache}/working/changed.mp4");
        fake.worker(Some((&converted, run)));
        let report = call_as(&app, ("authorization", &token), "GET", worker, None)
            .await
            .1
            .to_string();
        assert!(
            !report.contains(run) && !report.contains(&converted),
            "changed worker path"
        );
        assert_eq!(
            call_as(
                &app,
                ("authorization", &token),
                "POST",
                &format!("{worker}/nodes/n1/workers/w1/cancel"),
                None
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        fake.worker(None);
        fake.queue_rows.lock().unwrap().clear();
        let doc: Value =
            serde_json::from_slice(&std::fs::read(Path::new(&folder).join("run.json")).unwrap())
                .unwrap();
        assert_eq!(doc["output"]["to"], "manager");
        assert!(doc["output"]["folder"].is_null());
        let bytes = encode_av1_for_run(pool, run, &folder, &path, &source).await;
        fake.record(
            &path,
            "singularr-convert-av1-second",
            "Not required",
            Some(run),
        );
        fake.worker(None);
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        let placing = store::one(pool, run).await.unwrap().unwrap();
        let act = placing
            .act_id
            .unwrap_or_else(|| panic!("{} {:?}", placing.state, placing.detail));
        let pending = wait_act(pool, act, "sent").await;
        assert_eq!(pending.integration, "placement");
        assert_eq!(pending.action, action);
        // Exhaust the receipt reads with an unavailable socket. The next
        // controller pass must settle this same action without another send.
        let socket = place.at("ipc/writer.sock");
        let offline = place.at("ipc/offline.sock");
        std::fs::rename(&socket, &offline).unwrap();
        st.outbox()
            .confirm(act, pending.attempts, outbox::READS)
            .await
            .unwrap();
        wait_act(pool, act, "unknown").await;
        // Recreate the interval between the first cancellation read and its
        // lock. A receipt is outstanding while the action attaches.
        let mut conn = pool.acquire().await.unwrap();
        store::set_run_act(&mut conn, run, None).await.unwrap();
        drop(conn);
        let mut attach = pool.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *attach)
            .await
            .unwrap();
        store::set_run_act(&mut attach, run, Some(act))
            .await
            .unwrap();
        let finish = async {
            blocked_by(pool, blocker).await;
            attach.commit().await.unwrap();
        };
        let (answer, ()) = tokio::join!(Box::pin(runs::cancel(&deps, &tdarr, run, ACTOR)), finish);
        assert!(matches!(
            answer,
            Err(runs::RetryError::Refused(runs::Refused::NotNow(_)))
        ));
        assert_eq!(
            store::one(pool, run).await.unwrap().unwrap().act_id,
            Some(act)
        );
        std::fs::rename(offline, socket).unwrap();
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        assert_eq!(
            outbox::act(pool, act).await.unwrap().unwrap().state,
            "confirmed"
        );
        wait_act(pool, act, "confirmed").await;
        wait_for(pool, run, "placed").await;
        // The worker and the cached overview may still show the last job.
        fake.worker(Some((&cached, run)));
        for url in [worker, "/api/v1/processing"] {
            let (status, view) = call_as(&app, ("authorization", &token), "GET", url, None).await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                !view.to_string().contains(&cached),
                "closed recording in {url}"
            );
        }
        fake.worker(None);
        let hb = store::papers(pool, run)
            .await
            .unwrap()
            .unwrap()
            .handback
            .unwrap();
        if action == "export-recording" {
            assert_eq!(
                std::fs::read(Path::new(&export).join("Visit.mkv")).unwrap(),
                bytes
            );
            assert_eq!(std::fs::read(&source).unwrap(), original);
            assert!(hb["retained"].is_null());
        } else {
            assert_eq!(std::fs::read(&source).unwrap(), bytes);
            assert_eq!(hb["retained"]["bytes"], original.len() as u64);
            let backup = Path::new(&library)
                .join(".singularr-recovery")
                .join(pending.request["writer"]["id"].as_str().unwrap())
                .join("original");
            assert_eq!(std::fs::read(&backup).unwrap(), original);
            st.settings.remember(
                singularr_platform::settings::INSTANCE,
                singularr::processing::handback::KEEP_ORIGINALS,
                json!(86_400),
            );
            sqlx::query(
                "UPDATE processing_runs SET finished_at = now() - interval '2 days' WHERE id=$1",
            )
            .bind(run)
            .execute(pool)
            .await
            .unwrap();
            assert_eq!(
                singularr::processing::handback::release_retained(&deps)
                    .await
                    .unwrap(),
                0
            );
            assert_eq!(std::fs::read(backup).unwrap(), original);
        }
        Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM acts WHERE request->>'run'=$1 AND integration='placement'"
            )
            .bind(run)
            .fetch_one(pool)
            .await
            .unwrap(),
            1
        );
        assert!(fake.arr.posts.lock().unwrap().is_empty());
    }
    acts.stop().await;
    t.drop_db().await;
}

fn rule_body(name: &str, enabled: bool, when: &str, libraries: &[&str]) -> Value {
    json!({"name": name, "enabled": enabled, "when": when,
           "conditions": {"file": {"video_codec": ["H264"]}, "libraries": libraries},
           "service": "singularr", "flow": "convert-hevc"})
}

/// A key with these grants, as the header that presents it.
async fn key_with(st: &AppState, name: &str, grants: Vec<singularr::core::model::Grant>) -> String {
    let owner = singularr::core::auth::Caller::Owner {
        email: "owner@example.com".into(),
    };
    let made = singularr::core::auth::create_key(
        &st.pool,
        &st.journal,
        &owner,
        &singularr::core::model::NewApiKey {
            name: name.into(),
            grants,
        },
        &singularr::api::gates::grantable(st),
    )
    .await
    .unwrap();
    format!("Bearer {}", made.secret)
}

/// Process the actual second copy in a temporary directory. The processor is
/// recorded but the codecs, output, placement worker and database are real.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_second_manager_reads_back_the_processed_movie() {
    second_readback(false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_second_manager_reads_back_the_processed_episode() {
    second_readback(true).await;
}

#[cfg(target_os = "linux")]
async fn second_series(r: &Ruled) -> (String, String, Vec<u8>) {
    let first = r.place.at("media/shows/Show (2020)");
    let second = r.place.at("other/shows/Show (2020)");
    for folder in [&first, &second] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let original = format!("{first}/{SHOW}");
    let selected = format!("{second}/{SHOW}");
    std::fs::copy(r.place.source(), &original).unwrap();
    assert!(make_movie_with_picture(
        &selected,
        "testsrc2=size=384x216:rate=25:duration=1"
    ));
    let pool = &r.t.pool;
    show_catalog(pool, &first).await;
    sqlx::query("INSERT INTO libraries(id,name) VALUES ('sonarr-other','Other shows')")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,path)
        SELECT 'sonarr-other',engine_title_id,title_id,'sonarr-other',$1 FROM title_engines WHERE engine='sonarr'")
        .bind(&second).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
                    relative_path,release_name,name_source,parsed,held,size_bytes,season_number,episode_numbers)
        SELECT title_id,'sonarr-other','sonarr-other',engine_title_id,engine_file_id,relative_path,
        release_name,name_source,parsed,held,$1,season_number,episode_numbers FROM copies WHERE engine='sonarr'")
        .bind(std::fs::metadata(&selected).unwrap().len() as i64).execute(pool).await.unwrap();
    for (arr, path, episode) in [
        (&r.fake.arr, &original, 1797),
        (&r.fake.other_arr, &selected, 2797),
    ] {
        let size = std::fs::metadata(path).unwrap().len();
        arr.files.lock().unwrap().insert(SERIES,vec![json!({"id":501,"path":path,"size":size,
            "releaseGroup":"GRP","customFormatScore":100,"quality":{"quality":{"id":4,"name":"HDTV-1080p"}}})]);
        *arr.episodes.lock().unwrap() = vec![
            json!({"id":episode,"seriesId":SERIES,"seasonNumber":2,"episodeNumber":1,"episodeFileId":501}),
            json!({"id":episode+1,"seriesId":SERIES,"seasonNumber":2,"episodeNumber":2,"episodeFileId":502}),
        ];
    }
    let bytes = std::fs::read(&original).unwrap();
    (selected, original, bytes)
}

#[cfg(target_os = "linux")]
async fn second_readback(series: bool) {
    let name = if series {
        "second_episode"
    } else {
        "second_readback"
    };
    let Some(r) = ruled_sources(name, true).await else {
        return;
    };
    let pool = &r.t.pool;
    let first = std::fs::read(r.place.source()).unwrap();
    let (other, untouched, original) = if series {
        second_series(&r).await
    } else {
        let other = r.second_copy().await;
        sqlx::raw_sql(
            "UPDATE title_engines SET engine='radarr-other' WHERE engine_title_id=124;
         UPDATE copies SET engine='radarr-other' WHERE engine_file_id=457;",
        )
        .execute(pool)
        .await
        .unwrap();
        (other, r.place.source(), first.clone())
    };
    let copy = r.copy_at(&other).await;
    let (manager, title, file, key, number, command) = if series {
        (
            "sonarr-other",
            "show-1396",
            SHOW,
            SERIES,
            501,
            json!({"name":"RescanSeries","seriesId":SERIES}),
        )
    } else {
        (
            "radarr-other",
            "movie-603",
            NAME,
            124,
            457,
            json!({"name":"RescanMovie","movieId":124}),
        )
    };
    let dir = r.place.at("flows");
    let flow = FLOW
        .replace("convert-hevc", "convert-av1")
        .replace("HEVC", "AV1")
        .replace("H265", "Av1")
        .replace("hevc", "av1");
    std::fs::write(r.place.at("flows/convert-av1.toml"), flow).unwrap();
    flows::record_pinned(pool, &r.st.journal, &flows::read_folder(&dir))
        .await
        .unwrap();
    let (status, applied) = call(
        &r.app,
        "POST",
        "/api/v1/processing/flows/convert-av1/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    let ask =
        json!({"title":title,"file":file,"copyId":copy,"flow":"convert-av1","service":"tdarr"});
    if series {
        let (status, plan) = call(
            &r.app,
            "POST",
            "/api/v1/processing/plans",
            Some(ask.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        assert_eq!(plan["title"]["manager"]["integration"], manager, "{plan}");
        assert_eq!(
            plan["title"]["manager"]["episode_ids"],
            json!([2797]),
            "{plan}"
        );
    }
    let (status, started) = call(&r.app, "POST", "/api/v1/processing/runs", Some(ask)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap();
    let deps = deps_of(&r.st, &r.place);
    let tdarr = r.st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    let staged = wait_for(pool, id, "waiting").await;
    let folder = staged.run_folder.unwrap();
    let path = staged.queue_path.unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(&other).unwrap()
    );
    assert!(Path::new(&path).starts_with(r.place.at("other/queue")));
    use std::os::unix::fs::MetadataExt;
    let device = |p: &str| std::fs::metadata(p).unwrap().dev();
    let selected = device(&other);
    assert_ne!(device(&r.place.source()), selected);
    assert_eq!(device(&r.place.queue()), device(&r.place.source()));
    assert_eq!(device(&r.place.at("other/queue")), selected);
    assert_eq!(device(&r.place.at("other/cache")), selected);
    assert_eq!(device(&folder), selected);
    assert_eq!(device(&path), selected);
    assert!(r.fake.arr.posts.lock().unwrap().is_empty());
    assert!(r.fake.other_arr.posts.lock().unwrap().is_empty());
    let bytes = encode_av1_for_run(pool, id, &folder, &path, &other).await;
    r.fake.record(
        &path,
        "singularr-convert-av1-second",
        "Not required",
        Some("second-file"),
    );
    r.fake.worker(None);
    runs::pass(&deps, &tdarr).await.unwrap();
    let held = store::one(pool, id).await.unwrap().unwrap();
    assert_eq!(held.state, "handing_back", "{:?}", held.detail);
    assert!(held.act_id.is_none(), "{:?}", held.detail);
    assert!(
        held.detail
            .as_deref()
            .is_some_and(|s| s.contains("Needs write access")),
        "{:?}",
        held.detail
    );
    assert!(r.fake.other_arr.posts.lock().unwrap().is_empty());
    r.st.engines
        .access
        .set_actions(
            pool,
            &r.st.journal,
            ACTOR,
            manager,
            &[("import-file".to_string(), Access::Act)],
        )
        .await
        .unwrap();
    runs::pass(&deps, &tdarr).await.unwrap();
    let placing = store::one(pool, id).await.unwrap().unwrap();
    let act = placing
        .act_id
        .unwrap_or_else(|| panic!("{} {:?}", placing.state, placing.detail));
    let scan = rescan_for(&r.st, &deps, act, false).await;
    assert_eq!(scan.integration, manager);
    if series {
        let writer = outbox::act(pool, act).await.unwrap().unwrap();
        assert_eq!(writer.request["file"]["episodeIds"], json!([2797]));
    }
    assert_eq!(scan.request["title"], key);
    let destination = Path::new(scan.request["writer"]["destination"].as_str().unwrap());
    assert_eq!(destination.parent(), Path::new(&other).parent());
    assert_eq!(std::fs::metadata(destination).unwrap().dev(), selected);
    assert_eq!(std::fs::read(destination).unwrap(), bytes);
    assert_eq!(
        r.fake.other_arr.posts.lock().unwrap().as_slice(),
        &[command]
    );
    r.st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    assert_eq!(
        outbox::act(pool, scan.id).await.unwrap().unwrap().state,
        "sent"
    );
    // A completed command is not read-back. The manager can still
    // describe the old movie file before its library view catches up.
    let command = scan.result.as_ref().unwrap()["command"].as_i64().unwrap();
    r.fake
        .other_arr
        .commands
        .lock()
        .unwrap()
        .get_mut(&command)
        .unwrap()["status"] = json!("completed");
    let old = r.fake.other_arr.files.lock().unwrap()[&key][0].clone();
    assert_eq!(old["id"], number);
    assert_eq!(old["path"], destination.to_str().unwrap());
    assert_ne!(old["size"], bytes.len() as u64);
    r.st.outbox().confirm(scan.id, 1, 2).await.unwrap();
    assert_eq!(
        outbox::act(pool, scan.id).await.unwrap().unwrap().state,
        "sent"
    );
    assert!(
        store::one(pool, id)
            .await
            .unwrap()
            .unwrap()
            .finished_at
            .is_none()
    );
    r.fake.other_arr.finish_scan(&scan);
    if series {
        // Correct file, bytes and episode number, but the first manager's
        // episode id. Only the selected manager's own mapping can close it.
        r.fake.other_arr.episodes.lock().unwrap()[0]["id"] = json!(1797);
        r.st.outbox().confirm(scan.id, 1, 3).await.unwrap();
        assert_eq!(
            outbox::act(pool, scan.id).await.unwrap().unwrap().state,
            "sent"
        );
        runs::pass(&deps, &tdarr).await.unwrap();
        let held = store::one(pool, id).await.unwrap().unwrap();
        assert!(held.finished_at.is_none());
        assert_eq!(held.act_id, Some(scan.id));
        r.fake.other_arr.episodes.lock().unwrap()[0]["id"] = json!(2797);
        let mapping = r.fake.other_arr.episodes.lock().unwrap();
        assert_eq!(mapping[0]["id"], 2797);
        assert_eq!(mapping[0]["episodeFileId"], 990 + SERIES);
        assert_eq!(r.fake.arr.episodes.lock().unwrap()[0]["episodeFileId"], 501);
        assert_eq!(mapping[1]["episodeFileId"], 502);
    }
    r.st.outbox()
        .confirm(scan.id, 1, if series { 4 } else { 3 })
        .await
        .unwrap();
    wait_act(pool, scan.id, "confirmed").await;
    runs::pass(&deps, &tdarr).await.unwrap();
    let closed = wait_for(pool, id, "imported").await;
    assert!(closed.finished_at.is_some());
    // A second queued act may not have reached the fake yet. Check the
    // durable outbox as well as what the two managers received.
    let actions = || async {
        sqlx::query_scalar::<_, i64>("SELECT id FROM acts WHERE request->>'run'=$1 ORDER BY id")
            .bind(id)
            .fetch_all(pool)
            .await
            .unwrap()
    };
    let before = actions().await;
    assert!(before.contains(&act) && before.contains(&scan.id));
    runs::pass(&deps, &tdarr).await.unwrap();
    assert_eq!(actions().await, before);
    let again = store::one(pool, id).await.unwrap().unwrap();
    assert_eq!(again.state, "imported");
    assert_eq!(again.finished_at, closed.finished_at);
    assert_eq!(r.fake.other_arr.posts.lock().unwrap().len(), 1);
    assert!(!r.fake.other_arr.parses.lock().unwrap().is_empty());
    assert!(r.fake.arr.parses.lock().unwrap().is_empty());
    assert!(r.fake.arr.posts.lock().unwrap().is_empty());
    assert!(r.fake.arr.puts.lock().unwrap().is_empty());
    assert!(r.fake.other_arr.puts.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(r.place.source()).unwrap(), first);
    assert_eq!(std::fs::read(&untouched).unwrap(), original);
    assert_eq!(std::fs::read(destination).unwrap(), bytes);
    assert!(std::fs::read_dir(r.place.queue()).unwrap().next().is_none());
    r.done().await;
}

/// The title drawer can distinguish the same filename on two Radarr
/// integrations. Neither an omitted id nor a stale id can pick another file.
#[tokio::test]
async fn selected_copy_keeps_the_second_manager_through_options_plan_and_run() {
    let Some(r) = ruled_sources("selected_copy", true).await else {
        return;
    };
    let other = r.second_copy().await;
    let copy = r.copy_at(&other).await;
    let pool = &r.t.pool;
    sqlx::raw_sql(
        "UPDATE title_engines SET engine='radarr-other' WHERE engine_title_id=124;
         UPDATE copies SET engine='radarr-other' WHERE engine_file_id=457;",
    )
    .execute(pool)
    .await
    .unwrap();
    let options = format!(
        "/api/v1/processing/options?title=movie-603&file={}&service=tdarr",
        singularr::core::outbound::encode_component(NAME)
    );
    let plan = "/api/v1/processing/plans";
    let runs = "/api/v1/processing/runs";
    let mut ask = json!({"title":"movie-603","file":NAME,"flow":"convert-hevc","service":"tdarr"});
    assert_eq!(
        call(&r.app, "GET", &options, None).await.0,
        StatusCode::BAD_REQUEST
    );
    for url in [plan, runs] {
        assert_eq!(
            call(&r.app, "POST", url, Some(ask.clone())).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    ask["copyId"] = json!(copy);
    let selected = format!("{options}&copyId={copy}");
    assert_eq!(call(&r.app, "GET", &selected, None).await.0, StatusCode::OK);
    let (status, view) = call(&r.app, "POST", plan, Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["file"]["path"], other);
    assert_eq!(view["title"]["manager"]["integration"], "radarr-other");
    assert_eq!(view["title"]["manager"]["file"], 457);
    // The same two manager rows can temporarily point at the very
    // same file. Choosing a catalog row cannot resolve that conflict.
    let folder: String =
        sqlx::query_scalar("SELECT path FROM title_engines WHERE engine='radarr-other'")
            .fetch_one(pool)
            .await
            .unwrap();
    let first = r.copy_at(&r.place.source()).await;
    let primary: String =
        sqlx::query_scalar("SELECT path FROM title_engines WHERE engine='radarr'")
            .fetch_one(pool)
            .await
            .unwrap();
    let mut same = ask.clone();
    same["copyId"] = json!(first);
    let alias = r.place.at("media/movies/Alias");
    std::fs::create_dir_all(&alias).unwrap();
    std::fs::hard_link(r.place.source(), format!("{alias}/{NAME}")).unwrap();
    for other_path in [
        primary.clone(),
        format!("{primary}/./"),
        primary.replace("/movies/", "/movies//"),
        primary.replace('/', "\\"),
        alias,
    ] {
        sqlx::query("UPDATE title_engines SET path=$1 WHERE engine='radarr-other'")
            .bind(other_path)
            .execute(pool)
            .await
            .unwrap();
        let selected = format!("{options}&copyId={first}");
        assert_eq!(
            call(&r.app, "GET", &selected, None).await.0,
            StatusCode::BAD_REQUEST
        );
        for url in [plan, runs] {
            assert_eq!(
                call(&r.app, "POST", url, Some(same.clone())).await.0,
                StatusCode::BAD_REQUEST
            );
        }
    }
    std::fs::remove_file(r.place.at(&format!("media/movies/Alias/{NAME}"))).unwrap();
    sqlx::query("UPDATE title_engines SET path=$1 WHERE engine='radarr-other'")
        .bind(&folder)
        .execute(pool)
        .await
        .unwrap();

    // A real copy of another title cannot be selected by id.
    sqlx::raw_sql("INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
                     VALUES ('movie:604','movie',604,'Next Film','next film');
                   UPDATE copies SET title_id=(SELECT id FROM titles WHERE tmdb_id=604) WHERE engine='radarr-other';")
        .execute(pool).await.unwrap();
    assert_eq!(
        call(&r.app, "POST", runs, Some(ask.clone())).await.0,
        StatusCode::BAD_REQUEST
    );
    sqlx::query("UPDATE copies SET title_id=(SELECT id FROM titles WHERE tmdb_id=603) WHERE engine='radarr-other'")
        .execute(pool).await.unwrap();
    // The name still identifies a real file in the first library.
    sqlx::query("UPDATE copies SET relative_path='renamed.mkv' WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        call(&r.app, "GET", &selected, None).await.0,
        StatusCode::BAD_REQUEST
    );
    for url in [plan, runs] {
        assert_eq!(
            call(&r.app, "POST", url, Some(ask.clone())).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let queued = || {
        sqlx::query_scalar::<_, String>("SELECT source_path FROM processing_runs").fetch_all(pool)
    };
    assert!(queued().await.unwrap().is_empty());
    sqlx::query("UPDATE copies SET relative_path=$2 WHERE id=$1")
        .bind(copy)
        .bind(NAME)
        .execute(pool)
        .await
        .unwrap();
    let (status, started) = call(&r.app, "POST", runs, Some(ask)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let run = store::one(pool, started["run"]["id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.source_path.as_deref(), Some(other.as_str()));
    assert_eq!(queued().await.unwrap(), vec![other.clone()]);
    let deps = RunsDeps {
        pool: r.st.pool.clone(),
        journal: r.st.journal.clone(),
        engines: r.st.engines.clone(),
        settings: r.st.settings.clone(),
        flows: Some(r.place.at("flows")),
        sync: true,
    };
    let tdarr = r.st.engines.processor("tdarr").unwrap().clone();
    let done = runs::pass(&deps, &tdarr).await.unwrap();
    assert_eq!((done.staged, done.handed), (1, 1));
    let run = store::one(pool, started["run"]["id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    let queue = r.place.at("other/queue");
    let folder = run.run_folder.unwrap();
    assert!(
        folder.starts_with(&format!("{queue}/convert-hevc/")),
        "{folder}"
    );
    assert!(std::fs::read_dir(r.place.queue()).unwrap().next().is_none());
    let staged = run.queue_path.unwrap();
    assert_eq!(staged, format!("{folder}/{NAME}"));
    assert_ne!(
        std::fs::read(&staged).unwrap(),
        std::fs::read(r.place.source()).unwrap()
    );
    assert_eq!(
        std::fs::read(&staged).unwrap(),
        std::fs::read(&other).unwrap()
    );
    let doc: Value =
        serde_json::from_slice(&std::fs::read(format!("{folder}/run.json")).unwrap()).unwrap();
    assert_eq!(doc["source"]["path"], other);
    assert_eq!(doc["source"]["root"], "second");
    assert_eq!(doc["manager"]["integration"], "radarr-other");
    assert_eq!(doc["manager"]["movie"], 124);
    assert_eq!(doc["manager"]["file"], 457);
    let waiting = wait_for(pool, &run.id, "waiting").await;
    assert!(waiting.handed_at.is_some());
    assert_eq!(r.fake.paths("scan"), std::slice::from_ref(&staged));
    r.done().await;
}

/// A protected prefix must not hide the next eligible controller source. None of the
/// protected paths exist on disk and only the final copy can start a run.
#[tokio::test]
async fn a_manual_controller_rule_reaches_the_file_after_fifty_protected_copies() {
    use singularr::processing::{protections, rules::ON_REQUEST};
    let Some(r) = ruled("rule_protected_prefix").await else {
        return;
    };
    let pool = &r.t.pool;
    sqlx::raw_sql(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
           VALUES ('movie:604','movie',604,'Next Film','next film');
         INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,path)
           SELECT 'radarr',124,t.id,'radarr',te.path || '/protected'
           FROM titles t CROSS JOIN title_engines te WHERE t.tmdb_id=604 AND te.engine_title_id=123;
         INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
                            relative_path,release_name,name_source,parsed,held,size_bytes)
           SELECT te.title_id,'radarr','radarr',124,500+n,'protected-'||n||'.mkv',
                  c.release_name,c.name_source,c.parsed,c.held,c.size_bytes
           FROM copies c CROSS JOIN title_engines te CROSS JOIN generate_series(1,50) n
           WHERE c.engine_file_id=456 AND te.engine_title_id=124;
         UPDATE copies SET id=DEFAULT WHERE engine_file_id=456;",
    )
    .execute(pool)
    .await
    .unwrap();
    protections::set(pool, &r.st.journal, "movie", 604, None, ACTOR)
        .await
        .unwrap();
    let rule = r.rule(OWNER, "Convert H.264", ON_REQUEST, &[]).await;
    let (status, ran) = call(
        &r.app,
        "POST",
        &format!("/api/v1/processing/rules/{rule}/run"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ran}");
    assert_eq!(
        ran,
        json!({"matched":51, "logged":51, "sent":1, "left":0,
            "skipped":{(protections::PROTECTED):50}, "held":{}})
    );
    assert_eq!(r.claims().await, vec![r.place.source()]);
    let initiated: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM processing_rule_log l JOIN processing_runs r ON r.id=l.run_id
         WHERE l.rule_id=$1 AND l.outcome='queued' AND r.requested_by=$2 AND r.class='rule'",
    )
    .bind(rule)
    .bind(ACTOR)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(initiated, 1);
    r.done().await;
}

/// Two records of one movie under one file name, in two libraries and folders, and a rule whose
/// conditions match only the second (by its library): the run a request queues is of the file the
/// rule matched, and its claim and its entry name that file. The run is queued without its source
/// read whole; the stage reads it, keeps its content with the run and stages exactly those bytes.
#[tokio::test]
async fn a_rule_s_run_is_of_the_copy_it_matched_and_its_source_is_read_when_staged() {
    use singularr::processing::rules::ON_REQUEST;
    let Some(r) = ruled("rule_copy").await else {
        return;
    };
    let other = r.second_copy().await;
    assert!(r.copy_at(&r.place.source()).await < r.copy_at(&other).await);
    let rule = r
        .rule(OWNER, "Convert other", ON_REQUEST, &["radarr-other"])
        .await;
    let (status, ran) = call(
        &r.app,
        "POST",
        &format!("/api/v1/processing/rules/{rule}/run"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ran}");
    assert_eq!(
        (&ran["matched"], &ran["sent"]),
        (&json!(1), &json!(1)),
        "{ran}"
    );
    let (path, outcome, _, run) = r.newest(rule).await;
    assert_eq!(
        (path.as_str(), outcome.as_str()),
        (other.as_str(), "queued")
    );
    assert_eq!(r.claims().await, vec![other.clone()]);
    let id = run.expect("the run queued");
    let run = store::one(&r.t.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.source_path.as_deref(), Some(other.as_str()));
    // Queued without the source read whole: the content is the stage's to read.
    let content = || {
        let pool = r.t.pool.clone();
        let id = id.clone();
        async move {
            sqlx::query_scalar::<_, Option<Value>>(
                "SELECT plan #> '{frame,source_content}' FROM processing_runs WHERE id = $1",
            )
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap()
            .unwrap_or(Value::Null)
        }
    };
    assert_eq!(content().await, Value::Null);

    let deps = RunsDeps {
        pool: r.st.pool.clone(),
        journal: r.st.journal.clone(),
        engines: r.st.engines.clone(),
        settings: r.st.settings.clone(),
        flows: Some(r.place.at("flows")),
        sync: true,
    };
    let tdarr = r.st.engines.processor("tdarr").unwrap().clone();
    let done = runs::pass(&deps, &tdarr).await.unwrap();
    assert_eq!(done.staged, 1);
    let file = std::fs::File::open(&other).unwrap();
    let read = singularr_platform::placement::Content::read(&file).unwrap();
    assert_eq!(content().await, serde_json::to_value(&read).unwrap());
    let run = store::one(&r.t.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        std::fs::read(run.queue_path.unwrap()).unwrap(),
        std::fs::read(&other).unwrap()
    );
    r.done().await;
}

/// A file whose sampled print cannot be taken when its rule plans it (the catalog's size is not
/// the file's) is held as Process refuses it, `Source changed or unreadable`: no claim and no run,
/// so the rule queues it once the catalog has its size right.
#[tokio::test]
async fn a_rule_holds_a_file_whose_print_cannot_be_taken_and_claims_nothing() {
    use singularr::processing::rules::{ON_REQUEST, SOURCE_CHANGED};
    let Some(r) = ruled("rule_unsampled").await else {
        return;
    };
    let source = r.place.source();
    let copy = r.copy_at(&source).await;
    let size_by = |by: i64| {
        let pool = r.t.pool.clone();
        async move {
            sqlx::query("UPDATE copies SET size_bytes = size_bytes + $2 WHERE id = $1")
                .bind(copy)
                .bind(by)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    let rule = r.rule(OWNER, "Convert H.264", ON_REQUEST, &[]).await;
    let run_path = format!("/api/v1/processing/rules/{rule}/run");

    size_by(1).await;
    let (status, ran) = call(&r.app, "POST", &run_path, None).await;
    assert_eq!(status, StatusCode::OK, "{ran}");
    let (path, outcome, detail, run) = r.newest(rule).await;
    assert_eq!(
        (path.as_str(), outcome.as_str(), detail.as_deref(), run),
        (source.as_str(), "held", Some(SOURCE_CHANGED), None)
    );
    assert_eq!(
        (&ran["matched"], &ran["sent"]),
        (&json!(1), &json!(0)),
        "{ran}"
    );
    assert!(r.claims().await.is_empty());
    assert_eq!(r.rule_runs().await, 0);

    // The size right again: nothing kept the file from the rule.
    size_by(-1).await;
    let (status, ran) = call(&r.app, "POST", &run_path, None).await;
    assert_eq!(status, StatusCode::OK, "{ran}");
    assert_eq!(ran["sent"], json!(1), "{ran}");
    let (_, outcome, _, run) = r.newest(rule).await;
    assert_eq!(outcome, "queued");
    assert!(run.is_some());
    assert_eq!(r.claims().await, vec![source]);
    assert_eq!(r.rule_runs().await, 1);
    r.done().await;
}

/// A rule on one of Singularr's flows asks a key for what Process asks: a key that may change
/// rules but not start runs saves one in shadow and is refused switching it on and running it; a
/// key that may start runs and enqueue them, but not hand them back to the manager, has each file
/// held with the reason and claims none. The owner's run of the same rule queues the file.
#[tokio::test]
async fn a_rule_on_a_singularr_flow_asks_a_key_for_runs_and_the_hand_back_s_grants() {
    use singularr::core::model::{Area, Grant, SINGULARR};
    use singularr::processing::rules::ON_REQUEST;
    let Some(r) = ruled("rule_keys").await else {
        return;
    };
    let rules_only = key_with(
        &r.st,
        "Rules",
        vec![Grant::only(Area::Processing, &[(SINGULARR, &["rules"])])],
    )
    .await;
    let runner = key_with(
        &r.st,
        "Runs",
        vec![Grant::only(
            Area::Processing,
            &[(SINGULARR, &["rules", "runs"]), ("tdarr", &["enqueue"])],
        )],
    )
    .await;
    let rules_key = ("authorization", rules_only.as_str());
    let runs_key = ("authorization", runner.as_str());
    let on = rule_body("Convert H.264", true, ON_REQUEST, &[]);
    let off = rule_body("Convert H.264", false, ON_REQUEST, &[]);

    // Rules but not runs: in shadow, yes; on, no.
    let (status, refused) = call_as(
        &r.app,
        rules_key,
        "POST",
        "/api/v1/processing/rules",
        Some(on.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, made) = call_as(
        &r.app,
        rules_key,
        "POST",
        "/api/v1/processing/rules",
        Some(off),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().unwrap();
    let path = format!("/api/v1/processing/rules/{id}");
    let (status, refused) = call_as(&r.app, rules_key, "PUT", &path, Some(on.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, saved) = call(&r.app, "PUT", &path, Some(on.clone())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let run_path = format!("{path}/run");
    let (status, refused) = call_as(&r.app, rules_key, "POST", &run_path, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert!(r.claims().await.is_empty());

    // Runs and enqueue, but not the manager's import: held, with why, and no claim.
    let (status, saved) = call_as(&r.app, runs_key, "PUT", &path, Some(on)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, ran) = call_as(&r.app, runs_key, "POST", &run_path, None).await;
    assert_eq!(status, StatusCode::OK, "{ran}");
    assert_eq!(
        (&ran["matched"], &ran["sent"]),
        (&json!(1), &json!(0)),
        "{ran}"
    );
    assert_eq!(ran["held"], json!({"Missing permission": 1}));
    let (_, outcome, detail, run) = r.newest(id).await;
    assert_eq!(
        (outcome.as_str(), detail.as_deref(), run),
        (
            "held",
            Some("Not in the key's grants (radarr: import-file)"),
            None
        )
    );
    assert!(r.claims().await.is_empty());
    assert_eq!(r.rule_runs().await, 0);

    // The owner's run of the same rule queues it.
    let (status, ran) = call(&r.app, "POST", &run_path, None).await;
    assert_eq!(status, StatusCode::OK, "{ran}");
    assert_eq!(ran["sent"], json!(1), "{ran}");
    let (_, outcome, _, run) = r.newest(id).await;
    assert_eq!(outcome, "queued");
    let run = store::one(&r.t.pool, &run.unwrap()).await.unwrap().unwrap();
    assert_eq!(run.requested_by.as_deref(), Some(ACTOR));
    assert_eq!(r.claims().await, vec![r.place.source()]);
    r.done().await;
}

/// A library rule on one of Singularr's flows (#741): one run at a time is queued with a limit of
/// one, the next when it closed, and nothing before the controller is there.
#[tokio::test]
async fn a_library_rule_queues_the_next_run_when_one_is_done() {
    use singularr::processing::rules;
    use singularr::processing::triggers::Starter;
    let Some(r) = ruled("library_flow").await else {
        return;
    };
    let pool = &r.t.pool;
    r.second_copy().await;
    let mut body = rule_body("Whole library", true, rules::ON_LIBRARY, &[]);
    body["atOnce"] = json!(1);
    let (status, made) = call(&r.app, "POST", "/api/v1/processing/rules", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let rule = made["id"].as_i64().unwrap();
    let starter = singularr::api::processing_runs::RuleStarter(r.st.clone());
    let policy = ActivePolicy::builtin().policy;
    let outbox = r.st.outbox();
    let pass = |starter| {
        rules::library_pass(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            true,
            &outbox,
            starter,
        )
    };
    let ready = Some(&starter as &dyn Starter);
    assert_eq!(pass(None).await.unwrap().queued, 0);
    let (_, shown) = call(&r.app, "GET", "/api/v1/processing/rules", None).await;
    assert_eq!(
        shown["rules"][0]["library"]["waits"], "Not started",
        "{shown}"
    );

    assert_eq!(pass(ready).await.unwrap().queued, 1);
    assert_eq!(pass(ready).await.unwrap().queued, 0);
    let (first, outcome, _, run) = r.newest(rule).await;
    assert_eq!((outcome.as_str(), r.rule_runs().await), ("queued", 1));
    let run = store::one(pool, &run.unwrap()).await.unwrap().unwrap();
    assert_eq!(
        run.requested_by.as_deref(),
        Some(format!("rule:{rule}").as_str())
    );

    sqlx::query("UPDATE processing_runs SET state = 'imported', finished_at = now() WHERE id = $1")
        .bind(&run.id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(pass(ready).await.unwrap().queued, 1);
    let (second, ..) = r.newest(rule).await;
    assert_ne!(first, second);
    assert_eq!(r.rule_runs().await, 2);
    let (_, shown) = call(&r.app, "GET", "/api/v1/processing/rules", None).await;
    let at = &shown["rules"][0]["library"];
    assert_eq!(
        (&at["open"], &at["left"], &at["waits"]),
        (&json!(1), &json!(0), &json!(null)),
        "{at}"
    );
    r.done().await;
}

/// A starter that keeps the files it was asked to read and how many flows each was planned
/// through.
struct Counting {
    inner: singularr::api::processing_runs::RuleStarter,
    reads: Mutex<Vec<(String, usize)>>,
}

#[async_trait::async_trait]
impl singularr::processing::triggers::Starter for Counting {
    async fn ready(&self, key: &str) -> Result<singularr::processing::triggers::Ready, String> {
        singularr::processing::triggers::Starter::ready(&self.inner, key).await
    }

    async fn prepare(
        &self,
        file: &singularr::processing::rules::RuleFile,
        flows: &[&singularr::processing::triggers::Ready],
    ) -> Vec<Result<singularr::processing::triggers::Prepared, String>> {
        self.reads
            .lock()
            .unwrap()
            .push((file.path.clone().unwrap_or_default(), flows.len()));
        singularr::processing::triggers::Starter::prepare(&self.inner, file, flows).await
    }
}

/// A health check and a conversion on the same import share a read. Neither
/// can claim an unsampled file or outlive the saver's permission to start runs.
#[tokio::test]
async fn a_key_s_import_rechecks_runs_and_samples_the_file_once_for_two_flows() {
    use singularr::core::model::{Area, Grant, SINGULARR};
    use singularr::processing::rules;
    let Some(r) = ruled("key_import").await else {
        return;
    };
    let pool = &r.t.pool;
    std::fs::write(
        r.place.at("flows/check-health.toml"),
        r#"
[flow]
key = "check-health"
name = "Check health"

[[step]]
kind = "verify"
health = "quick"

[output]
to = "check_only"
"#,
    )
    .unwrap();
    flows::record_pinned(
        pool,
        &r.st.journal,
        &flows::read_folder(&r.place.at("flows")),
    )
    .await
    .unwrap();
    let (status, applied) = call(
        &r.app,
        "POST",
        "/api/v1/processing/flows/check-health/apply",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["state"], "available", "{applied}");
    let counting = Counting {
        inner: singularr::api::processing_runs::RuleStarter(r.st.clone()),
        reads: Mutex::new(Vec::new()),
    };
    let policy = ActivePolicy::builtin().policy;
    let outbox = r.st.outbox();
    let pass = || {
        rules::import_pass_with(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            true,
            &outbox,
            Some(&counting),
        )
    };
    pass().await.unwrap();
    let grants = |own: &[&str]| {
        vec![Grant::only(
            Area::Processing,
            &[
                (SINGULARR, own),
                ("tdarr", &["enqueue"]),
                ("radarr", &["import-file"]),
            ],
        )]
    };
    let all = grants(&["rules", "runs"]);
    let key = key_with(&r.st, "Import checks", all.clone()).await;
    let who = ("authorization", key.as_str());
    let mut body = rule_body("Check H.264", true, rules::ON_IMPORT, &[]);
    body["flow"] = json!("check-health");
    let (status, created) =
        call_as(&r.app, who, "POST", "/api/v1/processing/rules", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let health = created["id"].as_i64().unwrap();
    let convert = r.rule(who, "Convert H.264", rules::ON_IMPORT, &[]).await;
    let saver = store::rule(pool, health).await.unwrap().unwrap().updated_by;
    let (Some(key_id), _) = singularr::core::auth::key_of_actor(&saver).unwrap() else {
        panic!("rule has no key id")
    };
    let source = r.place.source();
    let copy = r.copy_at(&source).await;
    let size = std::fs::metadata(&source).unwrap().len() as i64;
    for (bytes, permissions, reason) in [
        (size + 1, all.clone(), Some(rules::SOURCE_CHANGED)),
        (
            size,
            grants(&["rules"]),
            Some("Not in the key's grants (singularr: runs)"),
        ),
        (size, all, None),
    ] {
        sqlx::query("UPDATE copies SET size_bytes=$1 WHERE id=$2")
            .bind(bytes)
            .bind(copy)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE api_keys SET grants=$1 WHERE id=$2")
            .bind(json!(permissions))
            .bind(key_id)
            .execute(pool)
            .await
            .unwrap();
        counting.reads.lock().unwrap().clear();
        r.import(copy).await;
        let result = pass().await.unwrap();
        let outcomes = [r.newest(health).await, r.newest(convert).await];
        assert_eq!(
            *counting.reads.lock().unwrap(),
            vec![(source.clone(), 2)],
            "{outcomes:?}"
        );
        if let Some(why) = reason {
            for (_, outcome, detail, run) in outcomes {
                assert_eq!(
                    (outcome.as_str(), detail.as_deref(), run),
                    ("held", Some(why), None)
                );
            }
            assert_eq!(result.sent, 0);
            assert!(r.claims().await.is_empty());
            assert_eq!(r.rule_runs().await, 0);
        } else {
            assert_eq!(result.sent, 1, "{outcomes:?}");
            assert_eq!(r.claims().await, vec![source.clone()]);
            assert_eq!(r.rule_runs().await, 1);
            // The earlier check-only rule recovers. The conversion sees its claim.
            assert_eq!(outcomes[0].1, "queued");
            assert_eq!(outcomes[1].1, "skipped");
            assert_eq!(outcomes[1].2.as_deref(), Some("Queued before"));
            assert!(outcomes[1].3.is_none());
            let id = outcomes[0].3.as_deref().unwrap();
            let run = store::one(pool, id).await.unwrap().unwrap();
            assert_eq!(run.flow_key.as_deref(), Some("check-health"));
            assert_eq!(run.requested_by.as_deref(), Some(saver.as_str()));
        }
    }
    r.done().await;
}

/// An import pass reads a file once however many on rules match it, and never reads a file
/// processing made: its rules skip it as before.
#[tokio::test]
async fn a_pass_reads_a_file_once_for_two_rules_and_none_that_processing_made() {
    use singularr::processing::rules;
    use singularr::processing::triggers::Starter;
    let Some(r) = ruled("rule_reads").await else {
        return;
    };
    let counting = Counting {
        inner: singularr::api::processing_runs::RuleStarter(r.st.clone()),
        reads: Mutex::new(Vec::new()),
    };
    let policy = ActivePolicy::builtin().policy;
    let outbox = r.st.outbox();
    let pass = || {
        rules::import_pass_with(
            &r.t.pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            true,
            &outbox,
            Some(&counting as &dyn Starter),
        )
    };
    // The first pass marks where the journal stands.
    pass().await.unwrap();
    let first = r.rule(OWNER, "Convert H.264", rules::ON_IMPORT, &[]).await;
    let second = r.rule(OWNER, "Also H.264", rules::ON_IMPORT, &[]).await;
    let source = r.place.source();
    r.import(r.copy_at(&source).await).await;
    let passed = pass().await.unwrap();
    assert_eq!(passed.sent, 1, "{passed:?}");
    assert_eq!(*counting.reads.lock().unwrap(), vec![(source.clone(), 1)]);
    let mut outcomes = [r.newest(first).await, r.newest(second).await];
    outcomes.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        outcomes
            .iter()
            .map(|(_, o, d, _)| (o.as_str(), d.as_deref()))
            .collect::<Vec<_>>(),
        vec![
            ("queued", Some("Convert to HEVC, version 1")),
            ("skipped", Some("Queued before"))
        ]
    );
    assert_eq!(r.rule_runs().await, 1);

    // Processing made a file of this name for the title: the same name elsewhere is its result.
    let run: String = sqlx::query_scalar("SELECT id FROM processing_runs WHERE class = 'rule'")
        .fetch_one(&r.t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE processing_runs SET state = 'imported', result_path = $2 WHERE id = $1")
        .bind(&run)
        .bind(&source)
        .execute(&r.t.pool)
        .await
        .unwrap();
    let other = r.second_copy().await;
    r.import(r.copy_at(&other).await).await;
    pass().await.unwrap();
    assert_eq!(
        *counting.reads.lock().unwrap(),
        vec![(source, 1)],
        "no read"
    );
    for rule in [first, second] {
        let (path, outcome, detail, _) = r.newest(rule).await;
        assert_eq!(
            (path.as_str(), outcome.as_str(), detail.as_deref()),
            (other.as_str(), "skipped", Some("Processing result"))
        );
    }
    assert_eq!(r.rule_runs().await, 1);
    r.done().await;
}

/// A manual run can temporarily prevent the import from claiming a source.
/// A newer import of that copy retires the old receipt even before it queues.
#[tokio::test]
async fn a_held_import_waits_for_an_open_run_and_retires_an_older_receipt() {
    use singularr::processing::rules;
    let Some(r) = ruled("held_behind_manual").await else {
        return;
    };
    let pool = &r.t.pool;
    let starter = singularr::api::processing_runs::RuleStarter(r.st.clone());
    let policy = ActivePolicy::builtin().policy;
    let outbox = r.st.outbox();
    let pass = || {
        rules::import_pass_with(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            true,
            &outbox,
            Some(&starter),
        )
    };
    pass().await.unwrap();
    let rule = r.rule(OWNER, "Convert H.264", rules::ON_IMPORT, &[]).await;
    let copy = r.copy_at(&r.place.source()).await;
    let request = json!({"title":"movie-603","file":NAME,"flow":"convert-hevc","service":"tdarr"});
    let (status, opened) = call(&r.app, "POST", "/api/v1/processing/runs", Some(request)).await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let log = format!("/api/v1/processing/rules/{rule}/log");
    let mut receipts = Vec::new();
    for _ in 0..2 {
        r.import(copy).await;
        assert_eq!(pass().await.unwrap().sent, 0);
        let (_, page) = call(&r.app, "GET", &log, None).await;
        let latest = &page["entries"][0];
        // An already open run is held during preparation. A race at the
        // claim can instead produce a skipped entry with the same reason.
        assert_eq!(latest["outcome"], "held", "{page}");
        assert_eq!(latest["detail"], rules::OPEN_RUN);
        let entry = latest["retryEntry"].as_str().unwrap();
        let retry = format!("{log}/{entry}/retry");
        assert_eq!(
            call(&r.app, "POST", &retry, None).await.0,
            StatusCode::CONFLICT
        );
        receipts.push(retry);
    }
    assert!(r.claims().await.is_empty());
    // A manual check while the file is still held must not supersede its import.
    let (status, check) = call(
        &r.app,
        "POST",
        &format!("/api/v1/processing/rules/{rule}/run"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{check}");
    assert_eq!(check["sent"], 0);
    let (_, page) = call(&r.app, "GET", &log, None).await;
    assert!(page["entries"][0]["event"].is_null());
    assert!(page["entries"][1]["retryEntry"].is_string(), "{page}");
    assert!(page["entries"][2].get("retryEntry").is_none());
    let markers = || {
        sqlx::query_as::<_, (String, Value)>(
            "SELECT name,value FROM markers WHERE scope='processing' ORDER BY name",
        )
        .fetch_all(pool)
    };
    let before = markers().await.unwrap();
    sqlx::query("UPDATE processing_runs SET state='cancelled' WHERE id=$1")
        .bind(opened["run"]["id"].as_str().unwrap())
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        call(&r.app, "POST", &receipts[0], None).await.0,
        StatusCode::CONFLICT
    );
    // The movie mount is back for the first retry. Reading the MKV fills
    // the previously empty probe cache without changing its edition.
    let st = state_with_root(
        pool,
        r.st.journal.clone(),
        &r.fake,
        &r.place.at("flows"),
        true,
        true,
        Some(r.place.at("media/movies")),
    );
    st.engines
        .access
        .set(pool, &st.journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
    let mounted = routes::router(st);
    let probe = || {
        sqlx::query_scalar::<_, Option<String>>("SELECT edition_probe_path FROM copies WHERE id=$1")
            .bind(copy)
            .fetch_one(pool)
    };
    assert_eq!(probe().await.unwrap(), None);
    let (status, queued) = call(&mounted, "POST", &receipts[1], None).await;
    assert_eq!(
        probe().await.unwrap().as_deref(),
        Some(r.place.source().as_str())
    );
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert_eq!(r.rule_runs().await, 1);
    assert_eq!(r.claims().await, vec![r.place.source()]);
    assert_eq!(markers().await.unwrap(), before);
    r.done().await;
}

/// Change something only after the real planner has finished reading it.
struct ChangedAfterPlan<'a> {
    starter: &'a singularr::api::processing_runs::RuleStarter,
    change: &'static str,
}

#[async_trait::async_trait]
impl singularr::processing::triggers::Starter for ChangedAfterPlan<'_> {
    async fn ready(&self, key: &str) -> Result<singularr::processing::triggers::Ready, String> {
        self.starter.ready(key).await
    }
    async fn prepare(
        &self,
        file: &singularr::processing::rules::RuleFile,
        flows: &[&singularr::processing::triggers::Ready],
    ) -> Vec<Result<singularr::processing::triggers::Prepared, String>> {
        let plans = self.starter.prepare(file, flows).await;
        assert!(plans[0].is_ok(), "{plans:?}");
        let pool = &self.starter.0.pool;
        match self.change {
            "more demand" => {
                sqlx::query(
                    "INSERT INTO demand_events (delivery_id,sender,title_id,title_key,observed_at)
                             VALUES (gen_random_uuid()::text,0,$1,'movie-603',now())",
                )
                .bind(file.title.id)
                .execute(pool)
                .await
                .unwrap();
            }
            "expired demand" => {
                sqlx::query("UPDATE demand_events SET observed_at=now()-interval '168 hours'")
                    .execute(pool)
                    .await
                    .unwrap();
            }
            "file" => {
                let path = file.path.as_ref().unwrap();
                let mut bytes = std::fs::read(path).unwrap();
                bytes[0] ^= 1;
                std::fs::write(path, bytes).unwrap();
            }
            "flow" => {
                sqlx::query(
                    "UPDATE processing_flows SET removed_at=now(),removed_by='owner' WHERE key=$1",
                )
                .bind(&flows[0].key)
                .execute(pool)
                .await
                .unwrap();
            }
            "edition" => {
                sqlx::query(
                    "UPDATE copies SET edition_label='Extended',edition_marked=true WHERE id=$1",
                )
                .bind(file.copy)
                .execute(pool)
                .await
                .unwrap();
            }
            _ => unreachable!(),
        }
        plans
    }
}

#[tokio::test]
async fn a_held_import_rechecks_current_demand_without_freezing_its_count() {
    use singularr::processing::rules;
    let Some(r) = ruled("held_demand").await else {
        return;
    };
    let pool = &r.t.pool;
    let starter = singularr::api::processing_runs::RuleStarter(r.st.clone());
    let policy = ActivePolicy::builtin().policy;
    let outbox = r.st.outbox();
    let pass = || {
        rules::import_pass_with(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            true,
            &outbox,
            Some(&starter),
        )
    };
    pass().await.unwrap();
    let rule = r.rule(OWNER, "Convert H.264", rules::ON_IMPORT, &[]).await;
    let other = r.second_copy().await;
    let copy = r.copy_at(&other).await;
    sqlx::query("UPDATE copies SET size_bytes=size_bytes+1 WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        r#"UPDATE processing_rules SET conditions=conditions || '{"minDemand":2}' WHERE id=$1"#,
    )
    .bind(rule)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO demand_events (delivery_id,sender,title_id,title_key,observed_at)
                 SELECT gen_random_uuid()::text,0,title_id,'movie-603',now()
                 FROM copies CROSS JOIN generate_series(1,2) WHERE id=$1",
    )
    .bind(copy)
    .execute(pool)
    .await
    .unwrap();
    r.import(copy).await;
    assert_eq!(pass().await.unwrap().sent, 0);
    let log = format!("/api/v1/processing/rules/{rule}/log");
    let (_, entries) = call(&r.app, "GET", &log, None).await;
    let entry = entries["entries"][0]["retryEntry"].as_str().unwrap();
    sqlx::query("UPDATE copies SET size_bytes=size_bytes-1 WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();
    // The receipt remains usable when the window temporarily falls short.
    sqlx::query("UPDATE demand_events SET observed_at=now()-interval '169 hours'")
        .execute(pool)
        .await
        .unwrap();
    let (code, held) = call(&r.app, "POST", &format!("{log}/{entry}/retry"), None).await;
    assert_eq!(code, StatusCode::CONFLICT, "{held}");
    assert!(
        held["detail"].as_str().unwrap().contains("demand"),
        "{held}"
    );
    assert!(r.claims().await.is_empty());
    let (_, entries) = call(&r.app, "GET", &log, None).await;
    assert_eq!(entries["entries"][0]["retryEntry"].as_str(), Some(entry));
    sqlx::query("UPDATE demand_events SET observed_at=now()")
        .execute(pool)
        .await
        .unwrap();
    let active = store::rule(pool, rule).await.unwrap().unwrap();
    for change in ["expired demand", "more demand"] {
        let changed = ChangedAfterPlan {
            starter: &starter,
            change,
        };
        let result = rules::retry_import(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            &active,
            entry.parse().unwrap(),
            true,
            &outbox,
            ACTOR,
            &changed,
        )
        .await;
        if change == "expired demand" {
            assert!(
                matches!(result, Ok(None) | Err(rules::RequestRunError::Changed)),
                "{result:?}"
            );
            assert_eq!(r.rule_runs().await, 0);
            assert!(r.claims().await.is_empty());
            sqlx::query("UPDATE demand_events SET observed_at=now()")
                .execute(pool)
                .await
                .unwrap();
        } else {
            assert!(matches!(result, Ok(Some(_))), "{result:?}");
            assert_eq!(r.rule_runs().await, 1);
            let latest = store::rule_log(pool, rule, 1).await.unwrap();
            assert!(
                latest[0]
                    .evidence
                    .as_deref()
                    .unwrap()
                    .contains("3 demand reports")
            );
        }
    }
    r.done().await;
}

/// An import can be retried only through its own receipt. Without a readable
/// source the same receipt remains available. Changing a rule retires it.
#[tokio::test]
async fn a_held_import_rechecks_the_exact_copy_and_queues_it_once() {
    use singularr::core::model::{Area, Grant, SINGULARR};
    use singularr::processing::rules;
    let Some(r) = ruled("held_import").await else {
        return;
    };
    let pool = &r.t.pool;
    let starter = singularr::api::processing_runs::RuleStarter(r.st.clone());
    let policy = ActivePolicy::builtin().policy;
    let outbox = r.st.outbox();
    let pass = || {
        rules::import_pass_with(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            true,
            &outbox,
            Some(&starter),
        )
    };
    pass().await.unwrap();
    let rule = r.rule(OWNER, "Convert H.264", rules::ON_IMPORT, &[]).await;
    let other = r.second_copy().await;
    let copy = r.copy_at(&other).await;
    sqlx::query("UPDATE copies SET size_bytes=size_bytes+1 WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();
    r.import(copy).await;
    assert_eq!(pass().await.unwrap().sent, 0);
    let cursor = store::rules_cursor(pool).await.unwrap();
    let log = format!("/api/v1/processing/rules/{rule}/log");
    let (_, entries) = call(&r.app, "GET", &log, None).await;
    let row = &entries["entries"][0];
    assert_eq!(row["outcome"], "held", "{entries}");
    let entry = row["retryEntry"].as_str().unwrap();
    let retry = format!("{log}/{entry}/retry");
    let again = || call(&r.app, "POST", &retry, None);
    assert_eq!(again().await.0, StatusCode::CONFLICT);
    assert!(r.claims().await.is_empty());
    // A catalog correction may preserve the row ids and the file path.
    sqlx::query("UPDATE titles SET tmdb_id=604 WHERE tmdb_id=603")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(again().await.0, StatusCode::CONFLICT);
    let (_, remapped) = call(&r.app, "GET", &log, None).await;
    assert!(remapped["entries"][0].get("retryEntry").is_none());
    sqlx::query("UPDATE titles SET tmdb_id=603 WHERE tmdb_id=604")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE copies SET engine_file_id=458 WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();
    let (_, remapped) = call(&r.app, "GET", &log, None).await;
    assert!(remapped["entries"][0].get("retryEntry").is_none());
    sqlx::query("UPDATE copies SET engine_file_id=457 WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE copies SET size_bytes=size_bytes-1 WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();

    let active = store::rule(pool, rule).await.unwrap().unwrap();
    let bytes = std::fs::read(&other).unwrap();
    for change in ["file", "flow", "edition"] {
        let changed = ChangedAfterPlan {
            starter: &starter,
            change,
        };
        let result = rules::retry_import(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            &active,
            entry.parse().unwrap(),
            true,
            &outbox,
            ACTOR,
            &changed,
        )
        .await;
        assert!(
            matches!(result, Ok(None) | Err(rules::RequestRunError::Changed)),
            "{change}: {result:?}"
        );
        assert!(r.claims().await.is_empty());
        assert_eq!(r.rule_runs().await, 0);
        assert_eq!(store::rule_log(pool, rule, 10).await.unwrap().len(), 1);
        if change == "file" {
            std::fs::write(&other, &bytes).unwrap();
        }
        if change == "flow" {
            sqlx::query("UPDATE processing_flows SET removed_at=NULL,removed_by=NULL WHERE key=$1")
                .bind(&active.flow)
                .execute(pool)
                .await
                .unwrap();
        }
        if change == "edition" {
            sqlx::query(
                "UPDATE copies SET edition_label='Theatrical',edition_marked=false WHERE id=$1",
            )
            .bind(copy)
            .execute(pool)
            .await
            .unwrap();
        }
    }
    // Neither a runs-only key nor an owner can skip a required check.
    let key = key_with(
        &r.st,
        "Starts",
        vec![Grant::only(Area::Processing, &[(SINGULARR, &["runs"])])],
    )
    .await;
    assert_eq!(
        call_as(
            &r.app,
            ("authorization", key.as_str()),
            "POST",
            &retry,
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let limited = key_with(
        &r.st,
        "No manager",
        vec![Grant::only(
            Area::Processing,
            &[(SINGULARR, &["runs"]), ("tdarr", &["enqueue"])],
        )],
    )
    .await;
    let (status, problem) = call_as(
        &r.app,
        ("authorization", limited.as_str()),
        "POST",
        &retry,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert!(r.claims().await.is_empty());
    let protect = "/api/v1/processing/protections/movie-603";
    assert_eq!(
        call(&r.app, "PUT", protect, Some(json!({}))).await.0,
        StatusCode::OK
    );
    assert_eq!(again().await.0, StatusCode::CONFLICT);
    assert_eq!(
        call(&r.app, "DELETE", protect, None).await.0,
        StatusCode::NO_CONTENT
    );
    sqlx::query("UPDATE copies SET relative_path='new.mkv' WHERE id=$1")
        .bind(copy)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(again().await.0, StatusCode::CONFLICT);
    sqlx::query("UPDATE copies SET relative_path=$2 WHERE id=$1")
        .bind(copy)
        .bind(NAME)
        .execute(pool)
        .await
        .unwrap();
    assert!(r.claims().await.is_empty());
    assert_eq!(r.rule_runs().await, 0);
    let (a, b) = tokio::join!(again(), again());
    let mut codes = [a.0.as_u16(), b.0.as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 409], "{a:?} {b:?}");
    assert_eq!(r.claims().await, vec![other]);
    assert_eq!(r.rule_runs().await, 1);
    assert_eq!(store::rules_cursor(pool).await.unwrap(), cursor);
    let (_, updated) = call(&r.app, "GET", &log, None).await;
    let history = updated["entries"].as_array().unwrap();
    assert_eq!(history.len(), 2, "{updated}");
    assert_eq!(history[0]["event"], row["event"]);
    assert_eq!(history[0]["outcome"], "queued");
    assert_eq!(history[1]["outcome"], "held");
    let (_, first_page) = call(&r.app, "GET", &format!("{log}?limit=1"), None).await;
    let boundary = first_page["nextBefore"].as_str().unwrap();
    let (_, second_page) = call(
        &r.app,
        "GET",
        &format!("{log}?limit=1&before={boundary}"),
        None,
    )
    .await;
    assert_eq!(first_page["entries"][0], history[0]);
    assert_eq!(second_page["entries"][0], history[1]);
    assert!(second_page.get("nextBefore").is_none());
    assert!(history.iter().all(|e| e.get("retryEntry").is_none()));
    assert_eq!(again().await.0, StatusCode::CONFLICT);

    // A new hold from a different import cannot be replayed under an edited rule.
    let first = r.copy_at(&r.place.source()).await;
    sqlx::query("UPDATE copies SET size_bytes=size_bytes+1 WHERE id=$1")
        .bind(first)
        .execute(pool)
        .await
        .unwrap();
    r.import(first).await;
    assert_eq!(pass().await.unwrap().sent, 0);
    let (_, fresh) = call(&r.app, "GET", &log, None).await;
    let stale = fresh["entries"][0]["retryEntry"].as_str().unwrap();
    sqlx::query("UPDATE processing_rules SET version=version+1 WHERE id=$1")
        .bind(rule)
        .execute(pool)
        .await
        .unwrap();
    let (status, error) = call(&r.app, "POST", &format!("{log}/{stale}/retry"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(r.rule_runs().await, 1);
    r.done().await;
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

/// A language chosen for a run is an ISO 639-2 code of the list, as a saved flow's is: a hostile
/// one is refused at its field, no run starts and nothing reaches a `run.json`. A code of the
/// list starts the run and reaches its `run.json`.
#[tokio::test]
async fn a_hostile_chosen_language_is_refused_at_its_field_and_never_reaches_run_json() {
    let Some(t) = TestDb::new("controller_chosen").await else {
        return;
    };
    let place = Place::new("chosen");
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
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(&place.at("flows")))
        .await
        .unwrap();
    st.engines
        .access
        .set(&st.pool, &st.journal, ACTOR, "tdarr", Access::Act)
        .await
        .unwrap();
    let acts = acts_runtime(&st);
    let app = routes::router(st.clone());
    let (status, applied) = call(
        &app,
        "POST",
        "/api/v1/processing/flows/convert-hevc/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    let start = |language: &str| {
        json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc", "service": "tdarr",
               "settings": {"audio": {"languages": {"original_and": [language]}}}})
    };
    for hostile in ["; rm -rf /", "-i http://x", "../", "'", "\"", "\n"] {
        let (status, refused) = call(
            &app,
            "POST",
            "/api/v1/processing/runs",
            Some(start(hostile)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{hostile:?}: {refused}");
        let detail = refused["detail"].as_str().unwrap();
        assert!(detail.contains("`languages`"), "{hostile:?}: {detail}");
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_runs WHERE controller")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    // A pass stages nothing: no run.json anywhere.
    fn run_jsons(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |entries| {
            entries
                .flatten()
                .map(|e| {
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        run_jsons(&e.path())
                    } else {
                        usize::from(e.file_name() == "run.json")
                    }
                })
                .sum()
        })
    }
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
    assert_eq!(done.staged, 0);
    assert_eq!(run_jsons(&place.top), 0);

    // A code of the list starts the run and reaches its run.json.
    let (status, started) = call(&app, "POST", "/api/v1/processing/runs", Some(start("ger"))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    let done = runs::pass(&deps, &tdarr).await.unwrap();
    assert_eq!(done.staged, 1);
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    let folder = run.run_folder.unwrap();
    let doc: Value =
        serde_json::from_slice(&std::fs::read(format!("{folder}/run.json")).unwrap()).unwrap();
    let audio = doc["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "audio")
        .cloned()
        .unwrap();
    assert_eq!(
        audio["settings"]["languages"],
        json!({"original_and": ["ger"]})
    );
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
                trial: false,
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
                variant: None,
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
            let tdarr = st.engines.processor("tdarr").unwrap().clone();
            runs::retry(&deps, Some(&tdarr), &id, ACTOR).await.unwrap();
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
        !Path::new(&place.at("media/bridge/_discard")).exists(),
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

    // No sweep takes that output. The owner removes it, and nobody else.
    let source_bytes = std::fs::read(place.source()).unwrap();
    let url = format!("/api/v1/processing/runs/{refused}");
    let remove = format!("{url}/remove-files");
    let grants = vec![singularr::core::model::Grant::whole(
        singularr::core::model::Area::Processing,
    )];
    let key = key_with(&st, "Runs", grants).await;
    let (status, denied) = call_as(&app, ("authorization", &key), "POST", &remove, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    // A placement half done, or an act on its way, still needs the files.
    for (set, back, why) in [
        (
            "failure = 'place'",
            "failure = NULL",
            "did not finish placing",
        ),
        ("act_id = $2", "act_id = NULL", "still on its way"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE processing_runs SET {set} WHERE id = $1 AND $2::bigint IS NOT NULL"
        )))
        .bind(&refused)
        .bind(placement)
        .execute(&st.pool)
        .await
        .unwrap();
        let (_, now) = call(&app, "GET", &url, None).await;
        assert_eq!(now["controller"]["canRemoveFiles"], false, "{now}");
        let (status, no) = call(&app, "POST", &remove, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{no}");
        assert!(no["detail"].as_str().unwrap().contains(why), "{no}");
        assert_eq!(std::fs::read(&output).unwrap(), retained_bytes);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE processing_runs SET {back} WHERE id = $1"
        )))
        .bind(&refused)
        .execute(&st.pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE processing_runs SET state = 'failed', failure = 'verify' WHERE id = $1")
        .bind(&refused)
        .execute(&st.pool)
        .await
        .unwrap();
    let (_, now) = call(&app, "GET", &url, None).await;
    assert_eq!(now["controller"]["canRemoveFiles"], true, "{now}");
    let (status, given) = call(&app, "POST", &remove, None).await;
    assert_eq!(status, StatusCode::OK, "{given}");
    assert!(!Path::new(&folder).exists(), "the output went with it");
    assert_eq!(std::fs::read(place.source()).unwrap(), source_bytes);
    let (_, after) = call(&app, "GET", &url, None).await;
    assert_eq!(after["controller"]["canRemoveFiles"], false, "{after}");
    assert_eq!(after["controller"]["canRetry"], false, "{after}");
    let (status, _) = call(&app, "POST", &remove, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let again = runs::retry(&deps, None, &refused, ACTOR).await.unwrap_err();
    assert!(again.to_string().contains("were removed"), "{again}");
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

/// A movie run handing back, as `inserted_run` makes it, with Radarr holding the source and
/// `import-file` allowed: the state, the deps and the run's id, folder and output.
async fn movie_hand_back(
    t: &TestDb,
    place: &Place,
    hex: &str,
    name: Option<&str>,
) -> (Arc<FakeTdarr>, AppState, RunsDeps, String, String, String) {
    movie_hand_back_in(t, place, hex, name, true).await
}

/// [`movie_hand_back`] with the placement worker's socket configured or not (`worker`).
async fn movie_hand_back_in(
    t: &TestDb,
    place: &Place,
    hex: &str,
    name: Option<&str>,
    worker: bool,
) -> (Arc<FakeTdarr>, AppState, RunsDeps, String, String, String) {
    movie_hand_back_with(t, place, hex, name, worker, NAMED).await
}

/// [`movie_hand_back_in`] through this flow.
async fn movie_hand_back_with(
    t: &TestDb,
    place: &Place,
    hex: &str,
    name: Option<&str>,
    worker: bool,
    flow: &str,
) -> (Arc<FakeTdarr>, AppState, RunsDeps, String, String, String) {
    write_flows(place);
    let fake = Arc::new(FakeTdarr::default());
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&place.source(), size)]);
    let st = state_with(
        &t.pool,
        Journal::new(),
        &fake,
        &place.at("flows"),
        true,
        worker,
    );
    let deps = deps_of(&st, place);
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
    let frame = json!({"integration": "radarr", "type": "radarr", "movie": MOVIE, "file": 456});
    let (id, folder, output) = inserted_run(
        &st,
        place,
        hex,
        flow,
        frame,
        name,
        name.map(|_| "SHH"),
        None,
    )
    .await;
    (fake, st, deps, id, folder, output)
}

/// The name the earlier hand-back gave the movie's output.
const EARLIER_NAME: &str = "Film (2001) [Bluray-1080p]-[SHH]";

/// An earlier hand-back's import of the movie's output as it left it: the output named in the run
/// folder, Radarr's manual import act in `state` (with the command Radarr answered, when it
/// answered), the run handing back with it, and Radarr's command 90 in `command` status. Answers
/// the act, the named output and its bytes.
async fn earlier_import(
    st: &AppState,
    fake: &FakeTdarr,
    id: &str,
    folder: &str,
    output: &str,
    state_word: &str,
    command: Option<i64>,
) -> (i64, String, Vec<u8>) {
    let named = format!("{folder}/work/{EARLIER_NAME}.mkv");
    std::fs::rename(output, &named).unwrap();
    let bytes = std::fs::read(&named).unwrap();
    let print = runs::fingerprint(Path::new(&named), bytes.len() as u64).unwrap();
    let request = json!({"run": id, "title": MOVIE, "kind": "movie",
        "name": format!("{EARLIER_NAME}.mkv"), "mode": "copy", "size": bytes.len(),
        "fingerprint": print, "manager_name": "Radarr",
        "file": {"path": named, "movieId": MOVIE, "quality": {"quality": {"id": 7}}}});
    fake.arr.commands.lock().unwrap().insert(
        90,
        json!({"id": 90, "name": "ManualImport", "status": "queued",
               "body": {"name": "ManualImport", "importMode": "copy",
                        "files": [{"path": named, "movieId": MOVIE}]}}),
    );
    let result = command.map(|c| json!({"command": c}));
    let act: i64 = sqlx::query_scalar(
        "INSERT INTO acts(integration, kind, action, idempotency_key, open_key, request_hash,
          request, state, result, actor) VALUES('radarr', 'manager', 'import-file', $1, $2,
          'fixture', $3, $4, $5, 'fixture') RETURNING id",
    )
    .bind(format!("handback:{id}:import"))
    .bind(format!("import-file:radarr:{MOVIE}"))
    .bind(&request)
    .bind(state_word)
    .bind(result.as_ref())
    .fetch_one(&st.pool)
    .await
    .unwrap();
    let mut conn = st.pool.acquire().await.unwrap();
    store::set_run_act(&mut conn, id, Some(act)).await.unwrap();
    store::set_handback(
        &mut conn,
        id,
        &json!({"output": {"path": named, "name": format!("{EARLIER_NAME}.mkv"),
                           "size": bytes.len(), "fingerprint": print},
                "import": {"act": act, "mode": "copy"}}),
    )
    .await
    .unwrap();
    (act, named, bytes)
}

async fn hand_back_of(st: &AppState, id: &str) -> Value {
    store::papers(&st.pool, id)
        .await
        .unwrap()
        .unwrap()
        .handback
        .unwrap()
}

/// The run an earlier import's withdrawal refused for a new plan, and its closing event.
async fn refused_for_a_new_plan(st: &AppState, id: &str, why: &str) {
    let run = wait_for(&st.pool, id, "refused").await;
    assert_eq!(
        (run.failure.as_deref(), run.detail.as_deref()),
        (Some("plan"), Some(why))
    );
    let closed: Value = sqlx::query_scalar(
        "SELECT body FROM events WHERE kind = 'processing_run_closed' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&st.pool)
    .await
    .unwrap();
    assert_eq!(closed["state"], json!("refused"));
}

/// An import an earlier hand-back made and did not send yet is never sent: the placement worker
/// places files now (r4 finding 1). Its run is refused for a new plan.
#[tokio::test]
async fn an_earlier_import_not_sent_yet_is_never_sent() {
    use singularr::processing::handback::EARLIER_NOT_SENT;
    let Some(t) = TestDb::new("earlier_pending").await else {
        return;
    };
    let place = Place::new("earlier-pending");
    assert!(make_movie(&place.source()));
    let (fake, st, _deps, id, folder, output) =
        movie_hand_back(&t, &place, "0000e101", Some(EARLIER_NAME)).await;
    let (act, _, _) = earlier_import(&st, &fake, &id, &folder, &output, "pending", None).await;
    st.outbox().send(act).await.unwrap();
    let a = wait_act(&st.pool, act, "failed").await;
    assert_eq!(a.error.as_deref(), Some(EARLIER_NOT_SENT));
    assert!(fake.arr.posts.lock().unwrap().is_empty(), "nothing sent");
    refused_for_a_new_plan(&st, &id, EARLIER_NOT_SENT).await;
    t.drop_db().await;
}

/// An earlier import waiting in Radarr's queue while an upgrade of the title arrived (r4 finding
/// 1): its output leaves the path the command names before the act fails, and the run is refused
/// for a new plan, in the journal and on the run. Radarr runs the queued import at last: it finds
/// nothing, and the upgrade stays.
#[tokio::test]
async fn an_earlier_import_waiting_behind_an_upgrade_is_withdrawn() {
    use singularr::processing::handback::{WITHDRAWN, WITHDRAWN_NEW_PLAN};
    let Some(t) = TestDb::new("earlier_newer").await else {
        return;
    };
    let place = Place::new("earlier-newer");
    assert!(make_movie(&place.source()));
    let (fake, st, _deps, id, folder, output) =
        movie_hand_back(&t, &place, "0000e102", Some(EARLIER_NAME)).await;
    let (act, named, bytes) =
        earlier_import(&st, &fake, &id, &folder, &output, "sent", Some(90)).await;
    let newer = format!("{}/Film (2001) [Remux-1080p].mkv", place.movie_folder());
    std::fs::write(&newer, b"a newer download").unwrap();
    fake.arr.files.lock().unwrap().insert(
        MOVIE,
        vec![json!({"id": 900, "path": newer, "relativePath": "x", "size": 16})],
    );
    let attempts = outbox::act(&st.pool, act).await.unwrap().unwrap().attempts;
    st.outbox().confirm(act, attempts, 1).await.unwrap();
    let a = wait_act(&st.pool, act, "failed").await;
    assert_eq!(a.error.as_deref(), Some(WITHDRAWN));
    refused_for_a_new_plan(&st, &id, WITHDRAWN_NEW_PLAN).await;
    let withdrawn = format!("{named}.withdrawn");
    assert!(!Path::new(&named).exists(), "the commanded path is empty");
    assert_eq!(std::fs::read(&withdrawn).unwrap(), bytes);
    let hb = hand_back_of(&st, &id).await;
    assert_eq!(hb["output"]["path"], json!(withdrawn));
    assert_eq!(hb["output"]["withdrawn"], json!([named]));
    assert_eq!(hb["kept"]["output"], json!(withdrawn));
    let closed: Value = sqlx::query_scalar(
        "SELECT body FROM events WHERE kind = 'processing_run_closed' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&st.pool)
    .await
    .unwrap();
    assert_eq!(closed["withdrawn"], json!([named]));
    fake.arr.run_import(90, &place.movie_folder());
    assert_eq!(fake.arr.commands.lock().unwrap()[&90]["status"], "failed");
    assert_eq!(std::fs::read(&newer).unwrap(), b"a newer download");
    t.drop_db().await;
}

/// An earlier import still queued while the title holds its source (r4 finding 1, the variant):
/// every queued one is withdrawn at the first hand-back pass after the upgrade, whatever the title
/// holds, so it cannot run after an upgrade arrives. Radarr runs it later: it finds nothing.
#[tokio::test]
async fn an_earlier_import_still_queued_is_withdrawn_at_the_first_pass() {
    use singularr::processing::handback::WITHDRAWN_NEW_PLAN;
    let Some(t) = TestDb::new("earlier_queued").await else {
        return;
    };
    let place = Place::new("earlier-queued");
    assert!(make_movie(&place.source()));
    let source = std::fs::read(place.source()).unwrap();
    let (fake, st, deps, id, folder, output) =
        movie_hand_back(&t, &place, "0000e103", Some(EARLIER_NAME)).await;
    let (_act, named, bytes) =
        earlier_import(&st, &fake, &id, &folder, &output, "sent", Some(90)).await;
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    refused_for_a_new_plan(&st, &id, WITHDRAWN_NEW_PLAN).await;
    assert!(!Path::new(&named).exists());
    assert_eq!(std::fs::read(format!("{named}.withdrawn")).unwrap(), bytes);
    fake.arr.run_import(90, &place.movie_folder());
    assert_eq!(fake.arr.commands.lock().unwrap()[&90]["status"], "failed");
    assert_eq!(
        std::fs::read(place.source()).unwrap(),
        source,
        "the source stays"
    );
    t.drop_db().await;
}

/// An earlier import Radarr no longer reports, unknown since its send: the hand-back pass withdraws
/// its output and refuses the run for a new plan.
#[tokio::test]
async fn an_earlier_import_the_manager_no_longer_reports_is_withdrawn() {
    use singularr::processing::handback::WITHDRAWN_NEW_PLAN;
    let Some(t) = TestDb::new("earlier_unreported").await else {
        return;
    };
    let place = Place::new("earlier-unreported");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, folder, output) =
        movie_hand_back(&t, &place, "0000e104", Some(EARLIER_NAME)).await;
    let (act, named, bytes) =
        earlier_import(&st, &fake, &id, &folder, &output, "unknown", Some(404)).await;
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    wait_act(&st.pool, act, "failed").await;
    refused_for_a_new_plan(&st, &id, WITHDRAWN_NEW_PLAN).await;
    assert!(!Path::new(&named).exists());
    let withdrawn = format!("{named}.withdrawn");
    assert_eq!(std::fs::read(&withdrawn).unwrap(), bytes);
    assert_eq!(
        hand_back_of(&st, &id).await["output"]["path"],
        json!(withdrawn)
    );
    t.drop_db().await;
}

/// No person's word settles a hand-back's import act, whatever route or caller asks (r4 finding 7,
/// r3 finding 8): only the read of the file's size and fingerprint does.
#[tokio::test]
async fn no_person_s_word_settles_a_hand_back_import() {
    let Some(t) = TestDb::new("import_by_hand").await else {
        return;
    };
    let place = Place::new("import-by-hand");
    assert!(make_movie(&place.source()));
    let (_fake, st, _deps, id, _, _) =
        movie_hand_back(&t, &place, "0000e107", Some(EARLIER_NAME)).await;
    for phase in ["place", "rescan"] {
        let act: i64 = sqlx::query_scalar(
            "INSERT INTO acts(integration, kind, action, idempotency_key, request_hash, request,
              state, result, actor) VALUES('radarr', 'manager', 'import-file', $1, 'fixture', $2,
              'unknown', '{}', 'fixture') RETURNING id",
        )
        .bind(format!("handback:{id}:{phase}"))
        .bind(json!({"run": id, "phase": phase, "title": MOVIE}))
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert!(
            st.outbox()
                .done_by_hand(act, ACTOR)
                .await
                .unwrap()
                .is_none()
        );
        assert!(st.outbox().not_sent(act, ACTOR).await.unwrap().is_none());
        assert_eq!(
            outbox::act(&st.pool, act).await.unwrap().unwrap().state,
            "unknown"
        );
    }
    t.drop_db().await;
}

/// A queued earlier import that Radarr starts while its output leaves the commanded path: the
/// command is read again after the withdrawal, and a command that runs keeps the act open.
#[tokio::test]
async fn an_earlier_import_that_starts_meanwhile_stays_open() {
    let Some(t) = TestDb::new("earlier_started").await else {
        return;
    };
    let place = Place::new("earlier-started");
    assert!(make_movie(&place.source()));
    let (fake, st, _deps, id, folder, output) =
        movie_hand_back(&t, &place, "0000e105", Some(EARLIER_NAME)).await;
    let (act, named, _) = earlier_import(&st, &fake, &id, &folder, &output, "sent", Some(90)).await;
    // Queued at the first read, started at the read after the withdrawal.
    fake.arr
        .scripts
        .lock()
        .unwrap()
        .insert(90, vec!["queued", "started"]);
    let attempts = outbox::act(&st.pool, act).await.unwrap().unwrap().attempts;
    st.outbox().confirm(act, attempts, 1).await.unwrap();
    assert!(!Path::new(&named).exists(), "the commanded path is empty");
    assert_eq!(
        outbox::act(&st.pool, act).await.unwrap().unwrap().state,
        "sent",
        "a command that runs is waited for"
    );
    assert_eq!(
        store::one(&st.pool, &id).await.unwrap().unwrap().state,
        "handing_back"
    );
    t.drop_db().await;
}

/// An earlier import the earlier hand-back failed while its command still waited in Radarr's
/// queue (r4 finding 1 as it was): the first hand-back pass after the upgrade reads the command
/// and takes the output off the path it names, once, with the journal saying so. Radarr runs it
/// later: it finds nothing.
#[tokio::test]
async fn an_earlier_import_failed_while_queued_is_withdrawn_after_the_upgrade() {
    let Some(t) = TestDb::new("earlier_settled").await else {
        return;
    };
    let place = Place::new("earlier-settled");
    assert!(make_movie(&place.source()));
    let source = std::fs::read(place.source()).unwrap();
    let (fake, st, deps, id, folder, output) =
        movie_hand_back(&t, &place, "0000e106", Some(EARLIER_NAME)).await;
    let (act, named, bytes) =
        earlier_import(&st, &fake, &id, &folder, &output, "failed", Some(90)).await;
    sqlx::query(
        "UPDATE processing_runs SET state = 'refused', failure = 'identity', act_id = NULL,
            finished_at = now() WHERE id = $1",
    )
    .bind(&id)
    .execute(&st.pool)
    .await
    .unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    assert!(!Path::new(&named).exists(), "the commanded path is empty");
    assert_eq!(std::fs::read(format!("{named}.withdrawn")).unwrap(), bytes);
    let hb = hand_back_of(&st, &id).await;
    assert_eq!(hb["earlier"]["acts"][act.to_string()], json!("withdrawn"));
    let changed: Value = sqlx::query_scalar(
        "SELECT body FROM events WHERE kind = 'processing_run_changed' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&st.pool)
    .await
    .unwrap();
    assert_eq!(changed["withdrawn"], json!([named]));
    // Checked once: a later pass reads nothing more of it.
    fake.arr.scripts.lock().unwrap().insert(90, vec!["started"]);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    assert_eq!(fake.arr.scripts.lock().unwrap()[&90], vec!["started"]);
    fake.arr.commands.lock().unwrap().get_mut(&90).unwrap()["status"] = json!("queued");
    fake.arr.run_import(90, &place.movie_folder());
    assert_eq!(fake.arr.commands.lock().unwrap()[&90]["status"], "failed");
    assert_eq!(std::fs::read(place.source()).unwrap(), source);
    t.drop_db().await;
}

/// Tdarr does not answer its worker list while a run is in it: the runs pass goes on to the
/// hand-back pass and the sweep, so an earlier import still queued is withdrawn all the same (S1,
/// r4 finding 12). No placement worker is configured.
#[tokio::test]
async fn an_earlier_import_is_withdrawn_while_tdarr_does_not_answer() {
    use singularr::processing::handback::WITHDRAWN_NEW_PLAN;
    let Some(t) = TestDb::new("earlier_tdarr_down").await else {
        return;
    };
    let place = Place::new("earlier-tdarr-down");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, folder, output) =
        movie_hand_back_in(&t, &place, "0000e108", Some(EARLIER_NAME), false).await;
    let (_act, named, bytes) =
        earlier_import(&st, &fake, &id, &folder, &output, "sent", Some(90)).await;
    // Another movie's run is in Tdarr, and Tdarr does not answer.
    let other = Place::new("earlier-tdarr-down-other");
    assert!(make_movie(&other.source()));
    let frame = json!({"integration": "radarr", "type": "radarr", "movie": 604, "file": 457});
    let (in_tdarr, _, _) =
        inserted_run(&st, &other, "0000e109", NAMED, frame, None, None, None).await;
    sqlx::query("UPDATE processing_runs SET state = 'waiting' WHERE id = $1")
        .bind(&in_tdarr)
        .execute(&st.pool)
        .await
        .unwrap();
    *fake.nodes_down.lock().unwrap() = true;
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    refused_for_a_new_plan(&st, &id, WITHDRAWN_NEW_PLAN).await;
    assert!(!Path::new(&named).exists(), "the commanded path is empty");
    assert_eq!(std::fs::read(format!("{named}.withdrawn")).unwrap(), bytes);
    assert_eq!(
        store::one(&st.pool, &in_tdarr)
            .await
            .unwrap()
            .unwrap()
            .state,
        "waiting",
        "the run in Tdarr waits for the next pass"
    );
    t.drop_db().await;
}

/// Earlier imports their run's record no longer names: the earlier hand-back's Retry emptied its
/// `import` before their commands ran. The check after the upgrade finds every import of the run
/// by the run's own id and withdraws each (S1). No placement worker is configured.
#[tokio::test]
async fn earlier_imports_the_record_no_longer_names_are_withdrawn() {
    let Some(t) = TestDb::new("earlier_unnamed").await else {
        return;
    };
    let place = Place::new("earlier-unnamed");
    assert!(make_movie(&place.source()));
    let source = std::fs::read(place.source()).unwrap();
    let (fake, st, deps, id, folder, output) =
        movie_hand_back_in(&t, &place, "0000e10a", Some(EARLIER_NAME), false).await;
    let (first, named, bytes) =
        earlier_import(&st, &fake, &id, &folder, &output, "failed", Some(90)).await;
    // A second import of the same run, with its own file and command.
    let other = format!("{folder}/work/{EARLIER_NAME} (2).mkv");
    std::fs::copy(&named, &other).unwrap();
    let mut request = outbox::act(&st.pool, first).await.unwrap().unwrap().request;
    request["file"]["path"] = json!(other);
    fake.arr.commands.lock().unwrap().insert(
        91,
        json!({"id": 91, "name": "ManualImport", "status": "queued",
               "body": {"name": "ManualImport", "importMode": "copy",
                        "files": [{"path": other, "movieId": MOVIE}]}}),
    );
    let second: i64 = sqlx::query_scalar(
        "INSERT INTO acts(integration, kind, action, idempotency_key, request_hash, request,
          state, result, actor) VALUES('radarr', 'manager', 'import-file', $1, 'fixture', $2,
          'failed', $3, 'fixture') RETURNING id",
    )
    .bind(format!("handback:{id}:import:2"))
    .bind(&request)
    .bind(json!({"command": 91}))
    .fetch_one(&st.pool)
    .await
    .unwrap();
    // The earlier Retry emptied the record's reference, and the run failed again since.
    sqlx::query(
        "UPDATE processing_runs SET state = 'failed', failure = 'import', act_id = NULL,
            finished_at = now(), handback = jsonb_set(handback, '{import}', 'null')
          WHERE id = $1",
    )
    .bind(&id)
    .execute(&st.pool)
    .await
    .unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let hb = hand_back_of(&st, &id).await;
    for (act, path) in [(first, &named), (second, &other)] {
        assert!(!Path::new(path).exists(), "{path} is withdrawn");
        assert_eq!(std::fs::read(format!("{path}.withdrawn")).unwrap(), bytes);
        assert_eq!(hb["earlier"]["acts"][act.to_string()], json!("withdrawn"));
    }
    for command in [90, 91] {
        fake.arr.run_import(command, &place.movie_folder());
        assert_eq!(
            fake.arr.commands.lock().unwrap()[&command]["status"],
            "failed"
        );
    }
    assert_eq!(std::fs::read(place.source()).unwrap(), source);
    t.drop_db().await;
}

/// A cut between the moment the hand-back records the output's final name and the placement's
/// act (r4 finding 6): Sonarr does not answer the season's episodes for a run planned before the
/// plan read its map of the file. The name, size and fingerprint are recorded first and the output
/// stays where result.json names it, so the next pass finds it and queues its placement.
#[tokio::test]
async fn an_output_named_before_a_cut_is_found_by_the_next_pass() {
    let Some(t) = TestDb::new("named_cut").await else {
        return;
    };
    let place = Place::new("named-cut");
    assert!(make_movie(&place.source()));
    write_flows(&place);
    let fake = Arc::new(FakeTdarr::default());
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr.files.lock().unwrap().insert(
        SERIES,
        vec![json!({"id": 501, "path": place.source(), "size": size,
                    "quality": {"quality": {"id": 7, "name": "Bluray-1080p"}}})],
    );
    *fake.arr.episodes.lock().unwrap() = vec![
        json!({"id": 1797, "seriesId": SERIES, "seasonNumber": 2, "episodeNumber": 1, "episodeFileId": 501}),
    ];
    let st = state(&t.pool, Journal::new(), &fake, &place.at("flows"));
    let deps = deps_of(&st, &place);
    st.engines
        .access
        .set_actions(
            &st.pool,
            &st.journal,
            ACTOR,
            "sonarr",
            &[("import-file".to_owned(), Access::Act)],
        )
        .await
        .unwrap();
    let frame = json!({"integration": "sonarr", "type": "sonarr", "series": SERIES, "file": 501,
                       "season": 2, "episodes": [1]});
    let name = "Show - S02E01 [Bluray-1080p]-[SHH]";
    let (id, _folder, output) = inserted_run(
        &st,
        &place,
        "0000f006",
        NAMED,
        frame,
        Some(name),
        Some("SHH"),
        None,
    )
    .await;
    let bytes = std::fs::read(&output).unwrap();
    let print = runs::fingerprint(Path::new(&output), bytes.len() as u64).unwrap();
    *fake.arr.season_down.lock().unwrap() = true;
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!((run.state.as_str(), run.act_id), ("handing_back", None));
    let hb = store::papers(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .handback
        .unwrap();
    assert_eq!(hb["output"]["name"], json!(format!("{name}.mkv")));
    assert_eq!(hb["output"]["fingerprint"], json!(print));
    assert_eq!(
        std::fs::read(&output).unwrap(),
        bytes,
        "the output stays where result.json names it"
    );
    *fake.arr.season_down.lock().unwrap() = false;
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    let act = outbox::act(&st.pool, run.act_id.expect("the placement is queued"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(act.request["name"], json!(format!("{name}.mkv")));
    assert_eq!(act.request["size"], json!(bytes.len()));
    assert_eq!(act.request["fingerprint"], json!(print));
    assert_eq!(act.request["file"]["episodeIds"], json!([1797]));
    t.drop_db().await;
}

/// The movie in the catalog with Radarr holding it, the flows written and recorded (Convert to
/// HEVC, and `extra` beside it), Tdarr's access, and `flow` applied through the outbox: what a
/// start needs. The acts runtime stops once the apply settled; later acts go by hand. With a
/// controller file of its own (`extra`), which names no launcher, Tdarr has the step runner.
async fn applied(
    t: &TestDb,
    place: &Place,
    extra: Option<(&str, &str)>,
    flow: &str,
    worker: bool,
) -> (Arc<FakeTdarr>, AppState, axum::Router, RunsDeps) {
    assert!(make_movie(&place.source()));
    write_flows(place);
    if let Some((file, toml)) = extra {
        std::fs::write(place.top.join("flows").join(file), toml).unwrap();
    }
    catalog(&t.pool, place).await;
    let fake = Arc::new(FakeTdarr::default());
    let size = std::fs::metadata(place.source()).unwrap().len();
    fake.arr
        .files
        .lock()
        .unwrap()
        .insert(MOVIE, vec![source_record(&place.source(), size)]);
    fake.worker(None);
    let journal = Journal::new();
    let st = state_with(
        &t.pool,
        journal.clone(),
        &fake,
        &place.at("flows"),
        true,
        worker,
    );
    flows::record_pinned(&t.pool, &journal, &flows::read_folder(&place.at("flows")))
        .await
        .unwrap();
    if extra.is_some_and(|(file, _)| file == "_controller.toml") {
        *fake.step_runner.lock().unwrap() = Some("1.0.0".to_string());
        let worker = st.engines.processor("tdarr").unwrap();
        worker.read_setup().await.unwrap();
    }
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
        &format!("/api/v1/processing/flows/{flow}/apply"),
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    for _ in 0..150 {
        let open: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE state <> 'confirmed'")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        if open == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    acts.stop().await;
    let deps = deps_of(&st, place);
    (fake, st, app, deps)
}

/// A synthetic native Apply and owner action. No service is asked to process the file.
#[tokio::test]
async fn desktop_trial_is_explicit_owner_only_and_compares_the_matching_current_copy() {
    use singularr::core::model::{Area, Grant, SINGULARR};
    use singularr::processing::handback;
    use singularr_core::flow::native;

    let Some(t) = TestDb::new("desktop_trial").await else {
        return;
    };
    let place = Place::new("desktop-trial");
    let flow_key = "convert-hevc";
    let text = FLOW.replace("codec = \"opus\"", "codec = \"copy\"");
    let extra = ("convert-hevc.toml", text.as_str());
    let (fake, st, app, deps) = applied(&t, &place, Some(extra), flow_key, true).await;
    let ask = json!({"title":"movie-603","file":NAME,"flow":flow_key,"service":"tdarr"});
    let plans = "/api/v1/processing/plans";
    let starts = "/api/v1/processing/runs";
    let mut trial = ask.clone();
    trial["trial"] = json!(true);

    // Even a compatible flow cannot run a trial on a toolkit Apply or fall through to a bridge.
    let (_, view) = call(&app, "POST", plans, Some(ask.clone())).await;
    assert_eq!(view["canTrial"], false, "{view}");
    for service in [json!("tdarr"), Value::Null, json!("other")] {
        let mut body = trial.clone();
        body["service"] = service;
        let (status, reply) = call(&app, "POST", starts, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    }

    // Replace the fixture's single toolkit graph with the native plugins for the same steps.
    let config = place.top.join("flows/_controller.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text.replace("launcher = \"/toolkit/run\"", "")).unwrap();
    let folder = flows::read_folder(&place.at("flows"));
    let flow = &folder.flows[0].1;
    let variants = native::variants(flow);
    assert_eq!(variants.len(), 1);
    let nodes = native::graph(flow, variants[0].as_ref()).unwrap();
    let plugins: Vec<_> = native::graph_nodes(&nodes)
        .into_iter()
        .map(|(name, inputs)| json!({"pluginName":name,"inputsDB":inputs}))
        .collect();
    sqlx::query("UPDATE processing_flow_applies SET flow = jsonb_set(flow, '{flowPlugins}', $1) WHERE key = $2 AND state = 'applied'")
        .bind(json!(plugins)).bind(flow_key).execute(&t.pool).await.unwrap();
    let key = key_with(
        &st,
        "Runs",
        vec![Grant::only(
            Area::Processing,
            &[(SINGULARR, &["runs"]), ("tdarr", &["enqueue"])],
        )],
    )
    .await;
    let who = ("authorization", key.as_str());
    let (status, view) = call_as(&app, who, "POST", plans, Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["canTrial"], false);
    let (status, _) = call_as(&app, who, "POST", starts, Some(trial.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_runs")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    for (url, body) in [(plans, &ask), (starts, &ask), (starts, &trial)] {
        let mut spaced = body.clone();
        spaced["file"] = json!(format!(" {NAME}"));
        let (status, error) = call(&app, "POST", url, Some(spaced)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    }
    // A basename is insufficient when several files of the same title share it.
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held, size_bytes, edition_key)
         SELECT title_id, library_id, engine, engine_title_id, 999,
                'Other/' || relative_path, release_name, name_source, parsed, held, size_bytes, 'other'
         FROM copies WHERE engine_file_id = 456",
    )
    .execute(&t.pool).await.unwrap();
    for (url, body) in [(plans, &ask), (starts, &ask), (starts, &trial)] {
        let (status, duplicate) = call(&app, "POST", url, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{duplicate}");
        assert!(
            duplicate["detail"]
                .as_str()
                .unwrap()
                .contains("More than one"),
            "{duplicate}"
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_runs")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    sqlx::query("DELETE FROM copies WHERE engine_file_id = 999")
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, view) = call(&app, "POST", plans, Some(ask)).await;
    assert_eq!(view["canTrial"], true, "{view}");
    let (status, started) = call(&app, "POST", starts, Some(trial)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    assert_eq!(started["run"]["trial"], true);
    let id = started["run"]["id"].as_str().unwrap();
    let url = format!("{starts}/{id}");
    for (method, path) in [
        ("GET", url.clone()),
        ("POST", format!("{url}/cancel")),
        ("POST", format!("{url}/retry")),
    ] {
        let (status, reply) = call_as(&app, who, method, &path, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    }
    let (_, queued) = call(&app, "GET", &url, None).await;
    assert_eq!(queued["trial"], true, "{queued}");
    assert_eq!(queued["controller"]["comparison"]["verified"], false);

    let original = std::fs::read(place.source()).unwrap();
    let run = store::one(&t.pool, id).await.unwrap().unwrap();
    assert!(
        runs::stage(&deps, &run, &folder.controller.unwrap().roots)
            .await
            .unwrap()
    );
    // The same narrowed grant cannot read or settle the worker act to bypass the trial check.
    let action: i64 = sqlx::query_scalar(
        "INSERT INTO acts(integration, kind, action, idempotency_key, request_hash, request, state, actor)
         VALUES ('tdarr', 'worker', 'enqueue', $1, 'fixture', $2, 'unknown', 'fixture') RETURNING id",
    )
    .bind(id)
    .bind(json!({"run":id, "trial":true}))
    .fetch_one(&t.pool).await.unwrap();
    store::set_run_act(&mut t.pool.acquire().await.unwrap(), id, Some(action))
        .await
        .unwrap();
    let act = format!("/api/v1/acts/{action}");
    for (method, suffix) in [
        ("GET", ""),
        ("POST", "/not-sent"),
        ("POST", "/done"),
        ("POST", "/cancel"),
    ] {
        let (status, reply) = call_as(&app, who, method, &format!("{act}{suffix}"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    }
    let (status, reply) = call(&app, "GET", &act, None).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["state"], "unknown");
    let held = store::one(&t.pool, id).await.unwrap().unwrap();
    assert_eq!(held.state, "staged");
    assert_eq!(held.act_id, Some(action));
    store::set_run_act(&mut t.pool.acquire().await.unwrap(), id, None)
        .await
        .unwrap();
    let input = run.queue_path.as_deref().unwrap();
    let output = runs::native_output(Path::new(input), "mkv").unwrap();
    std::fs::write(&output, &original).unwrap();
    fake.record(input, run.library.as_deref().unwrap(), "Not required", None);
    let waiting = store::move_run(
        &mut t.pool.acquire().await.unwrap(),
        id,
        &["staged"],
        "waiting",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    runs::follow(&deps, st.engines.processor("tdarr").unwrap(), &waiting, &[])
        .await
        .unwrap();
    handback::pass(&deps_of(&st, &place), "tdarr")
        .await
        .unwrap();

    // A later library scan saw a different file of the same edition.
    sqlx::query("UPDATE copies SET engine_file_id = 789, relative_path = 'Current.mkv', size_bytes = 123456, media_info = $1")
        .bind(json!({"runTime":"01:02:03","videoCodec":"AV1","audioCodec":"Opus"}))
        .execute(&t.pool).await.unwrap();
    let app = routes::router(st.clone());
    let (status, detail) = call(&app, "GET", &url, None).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let c = &detail["controller"];
    assert_eq!(c["run"]["trial"], true);
    assert_eq!(c["canRetry"], false);
    let comparison = &c["comparison"];
    assert_eq!(comparison["verified"], true, "{detail}");
    for file in ["source", "output"] {
        assert_eq!(comparison[file]["bytes"], original.len());
        assert_eq!(comparison[file]["streams"].as_array().unwrap().len(), 2);
        assert!(comparison[file]["seconds"].as_f64().unwrap() > 0.0);
    }
    assert_eq!(comparison["current"]["name"], "Current.mkv");
    assert_eq!(comparison["current"]["seconds"], 3723.0);
    assert_eq!(comparison["current"]["bytes"], 123456);
    assert_eq!(
        comparison["current"]["streams"],
        json!(["Video AV1", "Audio Opus"])
    );
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held, size_bytes, edition_key)
         SELECT title_id, library_id, engine, engine_title_id, 790,
                'Another.mkv', release_name, name_source, parsed, held, size_bytes, edition_key
         FROM copies WHERE engine_file_id = 789",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (_, detail) = call(&app, "GET", &url, None).await;
    let current = &detail["controller"]["comparison"]["current"];
    assert!(current["name"].is_null());
    assert!(current["note"].as_str().unwrap().contains("Several"));
    sqlx::query("UPDATE processing_runs SET handback = handback #- '{verified,content,sha256}' WHERE id = $1")
        .bind(id).execute(&t.pool).await.unwrap();
    let (_, detail) = call(&app, "GET", &url, None).await;
    assert_eq!(detail["controller"]["comparison"]["verified"], false);
    sqlx::query("UPDATE copies SET edition_key = 'other'")
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE processing_runs SET handback = '{}' WHERE id = $1")
        .bind(id)
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, detail) = call(&app, "GET", &url, None).await;
    let comparison = &detail["controller"]["comparison"];
    assert_eq!(comparison["verified"], false);
    assert!(comparison["current"]["name"].is_null());
    assert!(
        comparison["current"]["note"]
            .as_str()
            .unwrap()
            .contains("No matching")
    );
    assert_eq!(std::fs::read(place.source()).unwrap(), original);
    assert_eq!(std::fs::read(output).unwrap(), original);
    // A failed retained trial obeys the same protection as a conversion.
    sqlx::query("UPDATE processing_runs SET state='failed', failure='verify' WHERE id=$1")
        .bind(id)
        .execute(&t.pool)
        .await
        .unwrap();
    let mark = "/api/v1/processing/protections/movie-603";
    assert_eq!(
        call(&app, "PUT", mark, Some(json!({}))).await.0,
        StatusCode::OK
    );
    let (_, detail) = call(&app, "GET", &url, None).await;
    assert_eq!(detail["controller"]["canRetry"], false);
    assert_eq!(
        detail["controller"]["retryBlocked"],
        "Protected from processing"
    );
    let (status, reply) = call(&app, "POST", &format!("{url}/retry"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["detail"], "Protected from processing");
    assert_eq!(
        call(&app, "DELETE", mark, None).await.0,
        StatusCode::NO_CONTENT
    );

    // Sonarr mapped both episodes to a file whose name lists only the first.
    let shows = place.at("media/shows/Show (2020)");
    std::fs::create_dir_all(&shows).unwrap();
    let file = format!("{shows}/{SHOW}");
    assert!(make_movie(&file));
    show_catalog(&t.pool, &shows).await;
    *fake.arr.episodes.lock().unwrap() = vec![
        json!({"id":1797,"seriesId":SERIES,"seasonNumber":2,"episodeNumber":1,"episodeFileId":501}),
        json!({"id":1798,"seriesId":SERIES,"seasonNumber":2,"episodeNumber":2,"episodeFileId":501}),
    ];
    let ask = json!({"title":"show-1396","file":SHOW,"flow":flow_key,"service":"tdarr"});
    let mut trial = ask.clone();
    trial["trial"] = json!(true);
    let (status, shared) = call(&app, "POST", starts, Some(trial)).await;
    assert_eq!(status, StatusCode::CREATED, "{shared}");
    let shared_id = shared["run"]["id"].as_str().unwrap();
    let frame = store::papers(&t.pool, shared_id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap();
    assert_eq!(frame["frame"]["trial_source"]["episodes"], json!([1, 2]));
    let url = format!("{starts}/{shared_id}");
    let (_, detail) = call(&app, "GET", &url, None).await;
    assert!(detail["controller"]["comparison"]["current"]["name"].is_null());
    sqlx::query("UPDATE copies SET episode_numbers = '{1,2}' WHERE engine = 'sonarr'")
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, detail) = call(&app, "GET", &url, None).await;
    assert_eq!(detail["controller"]["comparison"]["current"]["name"], SHOW);
    sqlx::query("UPDATE copies SET episode_numbers = '{}' WHERE engine = 'sonarr'")
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, detail) = call(&app, "GET", &url, None).await;
    assert!(detail["controller"]["comparison"]["current"]["name"].is_null());
    t.drop_db().await;
}

/// Queue and stage real synthetic media. Only the native worker's completion is simulated.
#[tokio::test]
async fn native_trials_keep_their_files_across_verification_retry_restart_and_cleanup() {
    use singularr::processing::handback;
    use singularr_core::flow::run::{hold_native, plan};

    let Some(t) = TestDb::new("native_trial").await else {
        return;
    };
    let place = Place::new("native-trial");
    let source = place.source();
    if !make_movie(&source) {
        t.drop_db().await;
        return;
    }
    let original = std::fs::read(&source).unwrap();
    let size = original.len() as u64;
    let fp = runs::fingerprint(Path::new(&source), size).unwrap();
    write_flows(&place);
    let file = place.top.join("flows/_controller.toml");
    let config = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, config.replace("launcher = \"/toolkit/run\"", "")).unwrap();
    let text = FLOW.replace("codec = \"opus\"", "codec = \"copy\"");
    std::fs::write(place.top.join("flows/convert-hevc.toml"), text).unwrap();
    let fake = Arc::new(FakeTdarr::default());
    fake.worker(None);
    let st = state(&t.pool, Journal::new(), &fake, &place.at("flows"));
    let tdarr = st.engines.processor("tdarr").unwrap();
    let deps = deps_of(&st, &place);
    let folder = flows::read_folder(&place.at("flows"));
    let flow = &folder.flows[0].1;
    assert!(flow.native());
    let roots = &folder.controller.as_ref().unwrap().roots;
    let mut prepared = plan(flow, &movie_facts(), &Default::default()).unwrap();
    hold_native(&mut prepared, &movie_facts());
    let ask = runs::Ask {
        service: "tdarr",
        flow_key: &flow.key,
        flow_name: &flow.name,
        flow_version: 1,
        steps_hash: &flow.steps_hash(),
        class: runs::HAND,
        trial: Some(&singularr::catalog::store::TrialSource {
            library: "movies".into(),
            engine: "radarr".into(),
            engine_title: 123,
            edition: String::new(),
            season: None,
            episodes: vec![],
        }),
        plan: &prepared,
        chosen: &json!({}),
        source_path: &source,
        source_size: size as i64,
        planned_print: Some(&fp),
        root: &roots[0],
        title_id: None,
        season: None,
        episode: None,
        manager: None,
        original_language: None,
        actor: ACTOR,
    };
    let mut kept = Vec::new();
    for case in [
        "ok", "missing", "bad", "swapped", "alias", "size", "cancel", "pending", "stale", "normal",
    ] {
        let mut request = ask.clone();
        if case == "normal" {
            request.trial = None;
        }
        let runs::Started::Queued(queued) =
            runs::start(&t.pool, &st.journal, &request).await.unwrap()
        else {
            panic!("trial did not queue");
        };
        let id = &queued.id;
        assert_eq!(queued.trial, request.trial.is_some());
        assert!(runs::stage(&deps, &queued, roots).await.unwrap());
        let input = queued.queue_path.as_deref().unwrap();
        let output = runs::native_output(Path::new(input), "mkv").unwrap();
        let bytes = if case == "bad" {
            b"incomplete encode".to_vec()
        } else {
            original.clone()
        };
        std::fs::write(&output, &bytes).unwrap();
        fake.record(
            input,
            queued.library.as_deref().unwrap(),
            "Not required",
            None,
        );
        let waiting = store::move_run(
            &mut t.pool.acquire().await.unwrap(),
            id,
            &["staged"],
            "waiting",
            None,
        )
        .await
        .unwrap()
        .unwrap();
        if case == "ok" {
            // Neither the queue record nor the native output fallback can speak for another library.
            fake.record(input, "other", "Not required", None);
            fake.record(output.to_str().unwrap(), "", "Not required", None);
            runs::follow(&deps, tdarr, &waiting, &[]).await.unwrap();
            assert_eq!(
                store::one(&t.pool, id).await.unwrap().unwrap().state,
                "waiting"
            );
            assert!(
                store::papers(&t.pool, id)
                    .await
                    .unwrap()
                    .unwrap()
                    .result
                    .is_none()
            );
            fake.record(
                output.to_str().unwrap(),
                queued.library.as_deref().unwrap(),
                "Not required",
                None,
            );
        }
        if case == "stale" {
            store::cancel_asked(&mut t.pool.acquire().await.unwrap(), id)
                .await
                .unwrap();
        }
        runs::follow(&deps, tdarr, &waiting, &[]).await.unwrap();
        let run = store::one(&t.pool, id).await.unwrap().unwrap();
        if case == "stale" {
            assert_eq!(run.state, "waiting");
            runs::pass(&deps_of(&st, &place), tdarr).await.unwrap();
            assert_eq!(
                store::one(&t.pool, id).await.unwrap().unwrap().state,
                "cancelled"
            );
            kept.push((output, bytes));
            continue;
        }
        if case == "normal" {
            assert!(!run.trial);
            assert_eq!(run.state, "handing_back");
            break;
        }
        assert_eq!(run.state, "verifying", "{:?}", run.detail);
        assert!(matches!(
            runs::start(&t.pool, &st.journal, &request).await.unwrap(),
            runs::Started::Held { .. }
        ));
        if case == "missing" {
            sqlx::query("UPDATE processing_run_steps SET evidence = NULL WHERE run = $1 AND kind = 'verify'")
                .bind(id).execute(&t.pool).await.unwrap();
        }
        if case == "cancel" {
            runs::cancel(&deps, tdarr, id, ACTOR).await.unwrap();
        }
        if case == "pending" {
            store::cancel_asked(&mut t.pool.acquire().await.unwrap(), id)
                .await
                .unwrap();
            runs::pass(&deps_of(&st, &place), tdarr).await.unwrap();
        }
        if case == "swapped" {
            let replacement = output.with_extension("other");
            std::fs::write(&replacement, &original).unwrap();
            std::fs::rename(&replacement, &output).unwrap();
        }
        if case == "alias" {
            std::fs::hard_link(&output, output.with_extension("alias")).unwrap();
        }
        if case == "size" {
            sqlx::query("UPDATE processing_runs SET output_size = output_size + 1 WHERE id = $1")
                .bind(id)
                .execute(&t.pool)
                .await
                .unwrap();
        }
        // A fresh scheduler only has the persisted trial flag and result.
        let restarted = deps_of(&st, &place);
        handback::pass(&restarted, "tdarr").await.unwrap();
        let mut after = store::one(&t.pool, id).await.unwrap().unwrap();
        assert!(after.trial);
        if matches!(case, "missing" | "bad" | "swapped" | "alias" | "size") {
            assert_eq!(after.state, "failed", "{:?}", after.detail);
            assert_eq!(after.failure.as_deref(), Some("verify"));
            assert!(after.detail.is_some());
            if case == "missing" {
                sqlx::query("UPDATE processing_run_steps SET evidence = '{\"ok\":true}' WHERE run = $1 AND kind = 'verify'")
                    .bind(id).execute(&t.pool).await.unwrap();
            }
            if case == "swapped" {
                assert!(
                    after
                        .detail
                        .as_deref()
                        .unwrap()
                        .contains("changed after encoding")
                );
            }
            if case == "missing" {
                sqlx::query("INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, raw, source_path)
                             VALUES ('other:job', 'other', 'job', 'flow', 'working', now(), '{}', $1)")
                    .bind(&source).execute(&t.pool).await.unwrap();
                assert!(runs::retry(&restarted, None, id, ACTOR).await.is_err());
                sqlx::query("UPDATE processing_runs SET state = 'failed' WHERE id = 'other:job'")
                    .execute(&t.pool)
                    .await
                    .unwrap();
            }
            let again = runs::retry(&restarted, None, id, ACTOR).await.unwrap();
            assert_eq!(again.state, "verifying");
            assert!(again.trial && !again.record_first);
            handback::pass(&deps_of(&st, &place), "tdarr")
                .await
                .unwrap();
            after = store::one(&t.pool, id).await.unwrap().unwrap();
        }
        let expected = match case {
            "cancel" | "pending" => "cancelled",
            "bad" | "swapped" | "alias" | "size" => "failed",
            _ => "checked",
        };
        assert_eq!(after.state, expected, "{:?}", after.detail);
        let papers = store::papers(&t.pool, id).await.unwrap().unwrap();
        let hb = papers.handback.unwrap_or_default();
        assert_eq!(hb["verified"]["content"].is_object(), expected == "checked");
        if expected == "checked" {
            assert_eq!(hb["verified"]["bytes"], bytes.len());
            assert!(hb["verified"]["video_seconds"].as_f64().unwrap() > 0.0);
            assert_eq!(hb["verified"]["tracks"].as_array().unwrap().len(), 2);
        }
        assert!(hb["import"].is_null());
        runs::close(&restarted, &after).await.unwrap();
        sqlx::query("UPDATE processing_runs SET updated_at = now() - interval '15 years', finished_at = now() - interval '15 years' WHERE id = $1")
            .bind(id).execute(&t.pool).await.unwrap();
        let swept = runs::pass(&restarted, tdarr).await.unwrap();
        assert_eq!(swept.cleared, 0);
        assert!(
            store::one(&t.pool, id)
                .await
                .unwrap()
                .unwrap()
                .folder_removed_at
                .is_none()
        );
        kept.push((output, bytes));
    }
    assert_eq!(std::fs::read(&source).unwrap(), original);
    for (output, bytes) in kept {
        assert_eq!(std::fs::read(output).unwrap(), bytes);
    }
    let acts: i64 = sqlx::query_scalar("SELECT count(*) FROM acts")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(acts, 0);
    t.drop_db().await;
}

#[tokio::test]
async fn removing_the_launcher_holds_a_toolkit_apply_even_if_the_flow_can_run_natively() {
    use singularr::processing::triggers;

    let Some(t) = TestDb::new("removed_launcher").await else {
        return;
    };
    let place = Place::new("removed-launcher");
    let key = "convert-hevc";
    let text = FLOW.replace("codec = \"opus\"", "codec = \"copy\"");
    let extra = ("convert-hevc.toml", text.as_str());
    let (_, st, app, _) = applied(&t, &place, Some(extra), key, true).await;
    let dir = place.at("flows");
    let folder = flows::setup(Some(&dir), &st.settings, true).await;
    assert!(folder.flows[0].1.native());
    assert!(
        triggers::ready(
            &t.pool,
            flows::Origin::File,
            Some(&folder),
            &st.engines,
            key
        )
        .await
        .unwrap()
        .is_ok()
    );
    let path = place.top.join("flows/_controller.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("launcher = \"/toolkit/run\"", "")).unwrap();
    let folder = flows::setup(Some(&dir), &st.settings, true).await;
    assert_eq!(
        triggers::ready(
            &t.pool,
            flows::Origin::File,
            Some(&folder),
            &st.engines,
            key
        )
        .await
        .unwrap()
        .unwrap_err(),
        triggers::NEEDS_APPLY
    );
    let mut ask = json!({"title":"movie-603","file":NAME,"flow":key,"service":"tdarr"});
    for settings in [json!({}), json!({"audio":{"codec":"opus"}})] {
        ask["settings"] = settings;
        let (status, plan) =
            call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        assert_eq!(plan["canRun"], false, "{plan}");
        assert_eq!(plan["why"], triggers::NEEDS_APPLY);
        let (status, _) = call(&app, "POST", "/api/v1/processing/runs", Some(ask.clone())).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_runs WHERE controller")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    t.drop_db().await;
}

#[tokio::test]
async fn a_changed_flow_holds_the_staged_run_until_the_same_graph_is_back() {
    let Some(t) = TestDb::new("changed_flow").await else {
        return;
    };
    let place = Place::new("changed-flow");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let start =
        json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc", "service": "tdarr"});
    let (status, started) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap();
    let worker = st.engines.processor("tdarr").unwrap().clone();
    let (key, original) = {
        let docs = fake.docs.lock().unwrap();
        let (key, doc) = docs
            .iter()
            .find(|((_, id), _)| id == "singularr-convert-hevc")
            .unwrap();
        (key.clone(), doc.clone())
    };
    let mut edit = original.clone();
    edit["flowPlugins"][0]["fpEnabled"] = json!(false);
    let put = |doc: &Value| {
        fake.docs.lock().unwrap().insert(key.clone(), doc.clone());
    };

    // Changed before staging. The next pass must not queue another attempt while held.
    put(&edit);
    for _ in 0..2 {
        runs::pass(&deps, &worker).await.unwrap();
        let held = store::one(&st.pool, id).await.unwrap().unwrap();
        assert_eq!(held.state, "staged");
        assert_eq!(held.detail.as_deref(), Some("Changed in Tdarr"));
        assert!(held.act_id.is_none());
    }
    let (status, detail) = call(&app, "GET", &format!("/api/v1/processing/runs/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["detail"], "Changed in Tdarr");
    assert_eq!(detail["controller"]["run"]["flow"], "convert-hevc");

    // The original graph is back but the library now points at a different owned flow.
    // Rechecking cannot issue a new act or take the only available worker slot.
    put(&original);
    let staged = store::one(&st.pool, id).await.unwrap().unwrap();
    let library = staged.library.as_deref().unwrap();
    let (lib_key, lib) = {
        let docs = fake.docs.lock().unwrap();
        let (k, doc) = docs.iter().find(|((_, id), _)| id == library).unwrap();
        (k.clone(), doc.clone())
    };
    let mut remapped = lib.clone();
    remapped["flowId"] = json!("singularr-other");
    fake.docs.lock().unwrap().insert(lib_key.clone(), remapped);
    let mut limits = runs::QueueSettings::of(&deps.settings);
    limits.all = 1;
    for _ in 0..2 {
        runs::pass(&deps, &worker).await.unwrap();
        let held = store::one(&st.pool, id).await.unwrap().unwrap();
        assert_eq!(held.detail.as_deref(), Some("Changed in Tdarr"));
        assert!(held.act_id.is_none());
        let mut other = held.clone();
        other.id = "tdarr:other".into();
        other.flow = "singularr-other".into();
        other.state = "queued".into();
        other.detail = None;
        assert_eq!(runs::admit(&[held, other], &limits, 1), ["tdarr:other"]);
    }
    fake.docs.lock().unwrap().insert(lib_key, lib);

    // The worker holds a launcher. A saved native run cannot use it, even
    // with matching graph IDs and step kinds. Check both sides of the outbox.
    let saved = store::papers(&st.pool, id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap();
    assert!(!runs::native_plan(&saved));
    let mut native = saved.clone();
    native["frame"]["native"] = json!(true);
    let set_plan = |value: Value| {
        sqlx::query("UPDATE processing_runs SET plan=$2 WHERE id=$1")
            .bind(id)
            .bind(value)
    };
    set_plan(native.clone()).execute(&st.pool).await.unwrap();
    runs::pass(&deps, &worker).await.unwrap();
    let held = store::one(&st.pool, id).await.unwrap().unwrap();
    assert!(held.act_id.is_none());
    assert_eq!(held.detail.as_deref(), Some("Changed in Tdarr"));
    set_plan(saved.clone()).execute(&st.pool).await.unwrap();
    runs::pass(&deps, &worker).await.unwrap();
    let waiting = store::one(&st.pool, id).await.unwrap().unwrap();
    set_plan(native).execute(&st.pool).await.unwrap();
    st.outbox().send(waiting.act_id.unwrap()).await.unwrap();
    assert!(fake.paths("scan").is_empty());
    set_plan(saved).execute(&st.pool).await.unwrap();

    // Changed after the pass but before delivery. Never scan the file with the edited graph.
    put(&original);
    runs::pass(&deps, &worker).await.unwrap();
    let ready = store::one(&st.pool, id).await.unwrap().unwrap();
    put(&edit);
    st.outbox().send(ready.act_id.unwrap()).await.unwrap();
    let held = store::one(&st.pool, id).await.unwrap().unwrap();
    assert_eq!(held.state, "staged");
    assert_eq!(held.detail.as_deref(), Some("Changed in Tdarr"));
    assert!(held.act_id.is_none());
    assert!(fake.paths("scan").is_empty());

    // A failed read, before or during delivery, must never be taken for a successful check.
    put(&original);
    runs::pass(&deps, &worker).await.unwrap();
    let pending = store::one(&st.pool, id).await.unwrap().unwrap();
    *fake.flow_read_down.lock().unwrap() = true;
    st.outbox().send(pending.act_id.unwrap()).await.unwrap();
    for _ in 0..2 {
        let held = store::one(&st.pool, id).await.unwrap().unwrap();
        assert_eq!(held.state, "staged");
        assert_eq!(
            held.detail.as_deref(),
            Some("Could not check the flow in Tdarr")
        );
        assert!(held.act_id.is_none());
        runs::pass(&deps, &worker).await.unwrap();
    }
    assert!(fake.paths("scan").is_empty());
    *fake.flow_read_down.lock().unwrap() = false;

    // Missing is held too. Restoring the original lets the existing run proceed exactly once.
    fake.docs.lock().unwrap().remove(&key);
    runs::pass(&deps, &worker).await.unwrap();
    assert!(
        store::one(&st.pool, id)
            .await
            .unwrap()
            .unwrap()
            .act_id
            .is_none()
    );
    put(&original);
    runs::pass(&deps, &worker).await.unwrap();
    let ready = store::one(&st.pool, id).await.unwrap().unwrap();
    assert!(ready.detail.is_none());
    st.outbox().send(ready.act_id.unwrap()).await.unwrap();
    assert_eq!(fake.paths("scan"), [ready.queue_path.unwrap()]);
    t.drop_db().await;
}

/// A run of Convert to HEVC started and staged, its enqueue sent, Tdarr writing the file's record
/// later than the enqueue's last read: the enqueue unknown, its key held, a read of it still
/// queued. Answers the run, its queue path and the enqueue's act.
async fn late_enqueue(
    fake: &FakeTdarr,
    st: &AppState,
    app: &axum::Router,
    deps: &RunsDeps,
) -> (String, String, i64) {
    *fake.late.lock().unwrap() = true;
    let start =
        json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc", "service": "tdarr"});
    let (status, started) = call(app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(deps, &tdarr).await.unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "staged");
    let enqueue = run.act_id.unwrap();
    st.outbox().send(enqueue).await.unwrap();
    let sent = wait_act(&st.pool, enqueue, "sent").await;
    st.outbox()
        .confirm(enqueue, sent.attempts, outbox::READS)
        .await
        .unwrap();
    wait_act(&st.pool, enqueue, "unknown").await;
    (id, run.queue_path.unwrap(), enqueue)
}

/// The enqueue's reads are over, then the owner marks it not sent: the run fails.
async fn marked_not_sent(st: &AppState, app: &axum::Router, id: &str, enqueue: i64) {
    sqlx::query("DELETE FROM jobs WHERE (payload->>'act')::bigint = $1")
        .bind(enqueue)
        .execute(&st.pool)
        .await
        .unwrap();
    let (status, settled) = call(
        app,
        "POST",
        &format!("/api/v1/acts/{enqueue}/not-sent"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{settled}");
    let run = wait_for(&st.pool, id, "failed").await;
    assert_eq!(run.failure.as_deref(), Some("enqueue"));
}

/// A file Tdarr records after the enqueue's last read: the next runs pass adopts the record, and
/// the run waits in Tdarr (r4 finding 25).
#[tokio::test]
async fn a_late_tdarr_record_is_adopted_by_the_next_pass() {
    let Some(t) = TestDb::new("late_adopted").await else {
        return;
    };
    let place = Place::new("late-adopted");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let (id, queue_path, enqueue) = late_enqueue(&fake, &st, &app, &deps).await;
    fake.record(&queue_path, "singularr-convert-hevc-plex", "Queued", None);
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    wait_act(&st.pool, enqueue, "confirmed").await;
    wait_for(&st.pool, &id, "waiting").await;
    assert_eq!(fake.paths("scan").len(), 1, "queued once");
    t.drop_db().await;
}

/// No person's word settles an unknown enqueue while a read of it is queued or running (r3
/// finding 8), whatever the caller; once its reads are over, Mark not sent fails the run.
#[tokio::test]
async fn a_hand_waits_for_the_enqueue_s_reads() {
    let Some(t) = TestDb::new("late_hand").await else {
        return;
    };
    let place = Place::new("late-hand");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let (id, _queue_path, enqueue) = late_enqueue(&fake, &st, &app, &deps).await;
    for endpoint in ["not-sent", "done"] {
        let (status, why) = call(
            &app,
            "POST",
            &format!("/api/v1/acts/{enqueue}/{endpoint}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{why}");
        assert_eq!(why["title"], json!("Still checking"));
    }
    assert!(
        st.outbox()
            .not_sent(enqueue, ACTOR)
            .await
            .unwrap()
            .is_none(),
        "the delivery holds it, whatever the caller"
    );
    marked_not_sent(&st, &app, &id, enqueue).await;
    t.drop_db().await;
}

/// A title can be protected between failure and Retry. A cached offer of Retry
/// gives neither the owner nor a key a way to override today's protection.
#[tokio::test]
async fn a_protected_title_cannot_be_retried_until_cleared() {
    use singularr::core::model::{Area, Grant, SINGULARR};
    use singularr::processing::protections;
    let Some(t) = TestDb::new("retry_protected").await else {
        return;
    };
    let place = Place::new("retry-protected");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let (id, _, enqueue) = late_enqueue(&fake, &st, &app, &deps).await;
    marked_not_sent(&st, &app, &id, enqueue).await;
    let path = format!("/api/v1/processing/runs/{id}");
    let retry = format!("{path}/retry");
    let key = key_with(
        &st,
        "Retry",
        vec![Grant::only(
            Area::Processing,
            &[
                (SINGULARR, &["runs"]),
                ("tdarr", &["enqueue", "record-remove"]),
                ("radarr", &["import-file", "edit"]),
            ],
        )],
    )
    .await;
    let who = ("authorization", key.as_str());
    let (_, detail) = call(&app, "GET", &path, None).await;
    assert_eq!(detail["controller"]["canRetry"], true, "{detail}");
    assert!(detail["controller"].get("retryBlocked").is_none());
    let (_, granted) = call_as(&app, who, "GET", &path, None).await;
    assert_eq!(granted["controller"]["canRetry"], true, "{granted}");
    let limited = key_with(
        &st,
        "Runs without worker access",
        vec![Grant::only(Area::Processing, &[(SINGULARR, &["runs"])])],
    )
    .await;
    let (_, restricted) = call_as(&app, ("authorization", &limited), "GET", &path, None).await;
    assert_eq!(restricted["controller"]["canRetry"], false, "{restricted}");
    assert!(
        restricted["controller"]["retryBlocked"]
            .as_str()
            .unwrap()
            .contains("access")
    );
    for access in [Access::Read, Access::Act] {
        st.engines
            .access
            .set_actions(
                &st.pool,
                &st.journal,
                ACTOR,
                "tdarr",
                &[("record-remove".to_string(), access)],
            )
            .await
            .unwrap();
        let (_, detail) = call(&app, "GET", &path, None).await;
        assert_eq!(
            detail["controller"]["canRetry"],
            access == Access::Act,
            "{detail}"
        );
    }
    let mark = "/api/v1/processing/protections/movie-603";
    let (status, _) = call(&app, "PUT", mark, Some(json!({"reason":"Hold this title"}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = call(&app, "GET", &path, None).await;
    assert_eq!(detail["controller"]["canRetry"], false);
    assert_eq!(detail["controller"]["retryBlocked"], protections::PROTECTED);
    let saved = store::one(&t.pool, &id).await.unwrap().unwrap();
    for (status, reply) in [
        call(&app, "POST", &retry, None).await,
        call_as(&app, who, "POST", &retry, None).await,
    ] {
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
        assert_eq!(reply["detail"], protections::PROTECTED, "{reply}");
    }
    assert_eq!(store::one(&t.pool, &id).await.unwrap().unwrap(), saved);
    assert!(fake.paths("removeOne").is_empty());
    assert_eq!(fake.paths("scan").len(), 1);

    // An older plan with no saved key and no direct catalog link still names
    // the manager record. Check both the desktop offer and a direct retry.
    sqlx::query("UPDATE processing_runs SET title_id=NULL,plan=plan #- '{frame,protection_title}' WHERE id=$1")
        .bind(&id)
        .execute(&t.pool)
        .await
        .unwrap();
    let (status, reply) = call(&app, "POST", &retry, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    let (_, detail) = call(&app, "GET", &path, None).await;
    assert_eq!(detail["controller"]["retryBlocked"], protections::PROTECTED);
    let (status, _) = call(&app, "DELETE", mark, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, reply) = call_as(&app, who, "POST", &retry, None).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["state"], "queued");
    t.drop_db().await;
}

/// Another writer cannot insert the first protection after the last check
/// but before the run commits. Try a real insert from a second connection at
/// the journal fence, with no timing assumption about the two transactions.
#[tokio::test]
async fn a_retry_serializes_the_first_protection_through_commit() {
    struct AtCommit(PgPool);
    #[async_trait::async_trait]
    impl singularr::core::journal::Fence for AtCommit {
        async fn check(&self, _: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
            let mut other = self.0.begin().await?;
            sqlx::query("SET LOCAL lock_timeout = '100ms'")
                .execute(&mut *other)
                .await?;
            let error = sqlx::query("INSERT INTO processing_protections (kind, tmdb_id, set_by) VALUES ('movie',603,'owner')")
                .execute(&mut *other).await.expect_err("a protection cannot overtake the retry");
            assert_eq!(
                error.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("55P03")
            );
            other.rollback().await
        }
    }
    let Some(t) = TestDb::new("retry_protection_locked").await else {
        return;
    };
    let place = Place::new("retry-protection-locked");
    let (fake, st, app, mut deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let (id, _, enqueue) = late_enqueue(&fake, &st, &app, &deps).await;
    marked_not_sent(&st, &app, &id, enqueue).await;
    deps.journal = deps.journal.fenced(Arc::new(AtCommit(t.pool.clone())));
    let run = runs::retry(&deps, st.engines.processor("tdarr"), &id, ACTOR)
        .await
        .unwrap();
    assert_eq!(run.state, "queued");
    t.drop_db().await;
}

/// Tdarr records a file marked not sent, and a worker takes it: Retry is refused while the worker
/// is on it (r4 finding 25, r3 finding 3), and goes once it left.
#[tokio::test]
async fn a_retry_waits_while_a_tdarr_worker_is_on_the_file() {
    let Some(t) = TestDb::new("late_retry").await else {
        return;
    };
    let place = Place::new("late-retry");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let (id, queue_path, enqueue) = late_enqueue(&fake, &st, &app, &deps).await;
    marked_not_sent(&st, &app, &id, enqueue).await;
    fake.record(
        &queue_path,
        "singularr-convert-hevc-plex",
        "Processing",
        Some("F7"),
    );
    fake.worker(Some((&queue_path, "F7")));
    let retry = format!("/api/v1/processing/runs/{id}/retry");
    let (status, refused) = call(&app, "POST", &retry, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["detail"], json!("A worker is on the file"));
    assert_eq!(
        store::one(&st.pool, &id).await.unwrap().unwrap().state,
        "failed"
    );
    fake.worker(None);
    let (status, retried) = call(&app, "POST", &retry, None).await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    t.drop_db().await;
}

/// A worker takes the file between a retry and the removal of Tdarr's record: the removal keeps
/// the record and fails the run, and the file is queued once.
#[tokio::test]
async fn a_record_removal_waits_while_a_tdarr_worker_is_on_the_file() {
    let Some(t) = TestDb::new("late_removal").await else {
        return;
    };
    let place = Place::new("late-removal");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let (id, queue_path, enqueue) = late_enqueue(&fake, &st, &app, &deps).await;
    marked_not_sent(&st, &app, &id, enqueue).await;
    fake.record(
        &queue_path,
        "singularr-convert-hevc-plex",
        "Queued",
        Some("F7"),
    );
    let (status, retried) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/retry"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    let removal = store::one(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .act_id
        .unwrap();
    assert_eq!(
        outbox::act(&st.pool, removal)
            .await
            .unwrap()
            .unwrap()
            .action,
        "record-remove"
    );
    fake.worker(Some((&queue_path, "F7")));
    st.outbox().send(removal).await.unwrap();
    let a = wait_act(&st.pool, removal, "failed").await;
    assert_eq!(a.error_class.as_deref(), Some("in_use"));
    wait_for(&st.pool, &id, "failed").await;
    assert!(fake.has_record(&queue_path), "the worker's record stays");
    assert!(fake.paths("removeOne").is_empty());
    assert_eq!(fake.paths("scan").len(), 1, "the file was queued once");
    t.drop_db().await;
}

/// The stage holds a run to the source the plan read (r4 finding 3): bytes of the source changed
/// after the start fail the stage before anything goes to Tdarr.
#[tokio::test]
async fn a_source_changed_after_the_start_fails_the_stage() {
    let Some(t) = TestDb::new("stage_print").await else {
        return;
    };
    let place = Place::new("stage-print");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let start =
        json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc", "service": "tdarr"});
    let (status, started) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    let mut bytes = std::fs::read(place.source()).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    std::fs::write(place.source(), &bytes).unwrap();
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = wait_for(&st.pool, &id, "failed").await;
    assert_eq!(
        run.detail.as_deref(),
        Some("Source changed. Review the file and start a new run.")
    );
    assert!(fake.paths("scan").is_empty(), "nothing went to Tdarr");
    t.drop_db().await;
}

/// The stage holds a run to the manager's file the plan read (r4 finding 3): another file of the
/// title in Radarr fails the stage, even with the same bytes at the path.
#[tokio::test]
async fn a_manager_file_changed_after_the_start_fails_the_stage() {
    let Some(t) = TestDb::new("stage_identity").await else {
        return;
    };
    let place = Place::new("stage-identity");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", true).await;
    let start =
        json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc", "service": "tdarr"});
    let (status, started) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    fake.arr.files.lock().unwrap().get_mut(&MOVIE).unwrap()[0]["id"] = json!(999);
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    runs::pass(&deps, &tdarr).await.unwrap();
    let run = wait_for(&st.pool, &id, "failed").await;
    assert_eq!(
        run.detail.as_deref(),
        Some("Manager source changed or unavailable. Review a new plan.")
    );
    assert!(fake.paths("scan").is_empty(), "nothing went to Tdarr");
    t.drop_db().await;
}

/// The sweep reads a failed run whose folder it may remove; the owner's Retry takes the run's row
/// meanwhile (r4 finding 20). The close waits for the row and reads it again: the run is queued
/// again and keeps its folder.
#[tokio::test]
async fn a_sweep_racing_a_retry_keeps_the_run_folder() {
    let Some(t) = TestDb::new("sweep_race").await else {
        return;
    };
    let place = Place::new("sweep-race");
    assert!(make_movie(&place.source()));
    let (_fake, st, deps, id, folder, _) = movie_hand_back(&t, &place, "0000f020", None).await;
    // A run that failed in Tdarr a month ago, with no output: one the sweep removes.
    sqlx::query(
        "UPDATE processing_runs SET state = 'failed', failure = 'step', handback = NULL,
            result = NULL, output_path = NULL, result_path = NULL,
            finished_at = now() - interval '30 days', updated_at = now() - interval '30 days'
          WHERE id = $1",
    )
    .bind(&id)
    .execute(&st.pool)
    .await
    .unwrap();
    let failed = store::one(&st.pool, &id).await.unwrap().unwrap();
    let mut retry = st.pool.begin().await.unwrap();
    store::requeue_run(&mut retry, &id, ACTOR)
        .await
        .unwrap()
        .expect("the retry takes the run");
    let commit = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(Path::new(&folder).is_dir());
        retry.commit().await.unwrap();
    };
    let (closed, ()) = tokio::join!(runs::close(&deps, &failed), commit);
    closed.unwrap();
    assert!(
        Path::new(&folder).join("work").is_dir(),
        "the retried run keeps its folder"
    );
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "queued");
    assert!(run.folder_removed_at.is_none());
    t.drop_db().await;
}

/// Main's movie edition guard holds in the hand-back: a final filename that lost the edition the
/// plan approved is not placed.
#[tokio::test]
async fn a_final_filename_without_the_approved_edition_is_not_placed() {
    let Some(t) = TestDb::new("edition_guard").await else {
        return;
    };
    let place = Place::new("edition-guard");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) = movie_hand_back(
        &t,
        &place,
        "0000f00e",
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
    )
    .await;
    sqlx::query(
        "UPDATE processing_runs SET plan = jsonb_set(jsonb_set(plan,
            '{output,naming,facts,editions}', '[\"Director''s Cut\"]'),
            '{output,naming,facts,kind}', '\"movie\"') WHERE id = $1",
    )
    .bind(&id)
    .execute(&st.pool)
    .await
    .unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "failed");
    assert_eq!(
        run.detail.as_deref(),
        Some("The final filename lost the approved movie edition. Review a new plan.")
    );
    assert!(run.act_id.is_none());
    assert!(Path::new(&output).is_file());
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    t.drop_db().await;
}

/// The plan refuses a name the manager reads no quality from (r4 finding 9): nothing is encoded
/// for a name that a rescan would record as Unknown.
#[tokio::test]
async fn the_plan_refuses_a_name_that_gives_the_manager_no_quality() {
    let Some(t) = TestDb::new("plan_quality").await else {
        return;
    };
    let place = Place::new("plan-quality");
    let (fake, _st, app, _deps) = applied(
        &t,
        &place,
        Some(("convert-named.toml", NAMED)),
        "convert-named",
        true,
    )
    .await;
    // Every name the flow gives holds "HUSH": Radarr reads Unknown from each.
    *fake.arr.unknown.lock().unwrap() = Some("HUSH".to_string());
    let ask = json!({"title": "movie-603", "file": NAME, "flow": "convert-named"});
    let why = "Radarr reads no quality in the output name. Planned: Bluray-1080p. Add {quality} to the flow's name.";
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["canRun"], json!(false), "{plan}");
    assert_eq!(plan["why"], json!(why), "{plan}");
    let mut start = ask;
    start["service"] = json!("tdarr");
    let (status, refused) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["detail"], json!(why));
    assert!(fake.paths("scan").is_empty(), "nothing went to Tdarr");
    t.drop_db().await;
}

/// A run planned before the plan held its name to the quality, with a name Radarr reads no quality
/// from: its hand-back places nothing and refuses it for a new plan (its recorded name cannot
/// change on Retry).
#[tokio::test]
async fn an_old_run_whose_name_gives_no_quality_needs_a_new_plan() {
    let Some(t) = TestDb::new("old_quality").await else {
        return;
    };
    let place = Place::new("old-quality");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, _) =
        movie_hand_back(&t, &place, "0000f009", Some("Film (2001) [x]-[SHH]")).await;
    *fake.arr.unknown.lock().unwrap() = Some("[x]".to_string());
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        (
            run.state.as_str(),
            run.failure.as_deref(),
            run.detail.as_deref()
        ),
        (
            "refused",
            Some("plan"),
            Some(
                "Radarr reads no quality in the output name. Planned: Bluray-1080p. Review a new plan."
            )
        )
    );
    assert!(run.act_id.is_none());
    t.drop_db().await;
}

/// A movie handed back and placed by the worker, its rescan sent: the placement act, the rescan.
async fn placed(st: &AppState, deps: &RunsDeps, fake: &FakeTdarr, id: &str) -> (i64, outbox::Act) {
    singularr::processing::handback::pass(deps, "tdarr")
        .await
        .unwrap();
    let placement = store::one(&st.pool, id)
        .await
        .unwrap()
        .unwrap()
        .act_id
        .expect("the placement is queued");
    st.outbox().send(placement).await.unwrap();
    let scan = rescan_for(st, deps, placement, true).await;
    fake.arr.finish_scan(&scan);
    (placement, scan)
}

/// After the rescan the run settles only once Radarr's record of the placed file holds the planned
/// quality (r4 finding 9): another one keeps it waiting with why.
#[tokio::test]
async fn a_rescan_that_records_another_quality_keeps_the_run_waiting() {
    let Some(t) = TestDb::new("rescan_quality").await else {
        return;
    };
    let place = Place::new("rescan-quality");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, _) = movie_hand_back(
        &t,
        &place,
        "0000f00a",
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
    )
    .await;
    let (_, scan) = placed(&st, &deps, &fake, &id).await;
    fake.arr.files.lock().unwrap().get_mut(&MOVIE).unwrap()[0]["quality"] =
        json!({"quality": {"id": 0, "name": "Unknown"}});
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    assert_eq!(
        outbox::act(&st.pool, scan.id).await.unwrap().unwrap().state,
        "sent"
    );
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.detail.as_deref()),
        (
            "handing_back",
            Some("Radarr recorded Unknown. Planned: Bluray-1080p")
        )
    );
    fake.arr.files.lock().unwrap().get_mut(&MOVIE).unwrap()[0]["quality"] =
        json!({"quality": {"id": 7, "name": "Bluray-1080p"}});
    st.outbox().confirm(scan.id, 1, 2).await.unwrap();
    wait_for(&st.pool, &id, "imported").await;
    t.drop_db().await;
}

/// A manager's file date or permission setting changes the placed file's times and mode: the
/// receipt binds its inode, length and print, so the rescan's confirmation still closes the run.
#[tokio::test]
async fn a_placed_file_whose_times_and_mode_change_still_closes() {
    use std::os::unix::fs::PermissionsExt;
    let Some(t) = TestDb::new("placed_times").await else {
        return;
    };
    let place = Place::new("placed-times");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, _) = movie_hand_back(
        &t,
        &place,
        "0000f00f",
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
    )
    .await;
    let (_, scan) = placed(&st, &deps, &fake, &id).await;
    let destination = scan.request["writer"]["destination"].as_str().unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    std::fs::File::options()
        .write(true)
        .open(destination)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_accessed(old)
                .set_modified(old),
        )
        .unwrap();
    std::fs::set_permissions(destination, std::fs::Permissions::from_mode(0o600)).unwrap();
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    wait_for(&st.pool, &id, "imported").await;
    t.drop_db().await;
}

/// A run waiting for the placement worker (none is configured) verifies its output once: the next
/// passes take the verification from the run's record while the output's device, inode, length
/// and modification time stay, and verify again once one of them changed.
#[tokio::test]
async fn a_waiting_run_verifies_its_output_again_only_once_it_changed() {
    use singularr::processing::handback::NEEDS_WRITER;
    let Some(t) = TestDb::new("verified_once").await else {
        return;
    };
    let place = Place::new("verified-once");
    assert!(make_movie(&place.source()));
    let (_fake, st, deps, id, _, output) = movie_hand_back_in(
        &t,
        &place,
        "0000f00b",
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
        false,
    )
    .await;
    let waiting = || async {
        let run = store::one(&st.pool, &id).await.unwrap().unwrap();
        (run.state, run.detail)
    };
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let wait = ("handing_back".to_string(), Some(NEEDS_WRITER.to_string()));
    assert_eq!(waiting().await, wait);
    let verified = hand_back_of(&st, &id).await["verified"].clone();
    assert!(verified["content"]["sha256"].is_string(), "{verified}");
    // The verify step's record taken back: a verification now fails the run.
    sqlx::query("UPDATE processing_run_steps SET evidence = $2 WHERE run = $1 AND kind = 'verify'")
        .bind(&id)
        .bind(json!({"ok": false}))
        .execute(&st.pool)
        .await
        .unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    assert_eq!(waiting().await, wait, "the output is not verified again");
    assert_eq!(hand_back_of(&st, &id).await["verified"], verified);
    // Its modification time changes: verified again, which now fails.
    std::fs::File::options()
        .write(true)
        .open(&output)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
        .unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    assert_eq!(
        waiting().await,
        (
            "failed".to_string(),
            Some("Output verification did not finish".to_string())
        )
    );
    t.drop_db().await;
}

/// The original the worker keeps: on the queue with its size, released once the owner's retention
/// passed since the close and the title still has the placed file, then gone from the queue.
#[tokio::test]
async fn the_original_is_released_once_the_retention_passed() {
    let Some(t) = TestDb::new("released").await else {
        return;
    };
    let place = Place::new("released");
    assert!(make_movie(&place.source()));
    let size = std::fs::metadata(place.source()).unwrap().len();
    let (fake, st, deps, id, _, _) = movie_hand_back(
        &t,
        &place,
        "0000f010",
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
    )
    .await;
    let (placement, scan) = placed(&st, &deps, &fake, &id).await;
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    wait_for(&st.pool, &id, "imported").await;
    let app = routes::router(st.clone());
    let (_, queue) = call(&app, "GET", "/api/v1/processing/queue", None).await;
    assert_eq!(
        queue["retained"],
        json!({"files": 1, "bytes": size, "keep": 0})
    );
    let release = singularr::processing::handback::release_retained;
    assert_eq!(release(&deps).await.unwrap(), 0, "no retention set");
    st.settings.remember(
        singularr_platform::settings::INSTANCE,
        singularr::processing::handback::KEEP_ORIGINALS,
        json!(86_400),
    );
    assert_eq!(
        release(&deps).await.unwrap(),
        0,
        "the retention has not passed"
    );
    sqlx::query("UPDATE processing_runs SET finished_at = now() - interval '2 days' WHERE id = $1")
        .bind(&id)
        .execute(&st.pool)
        .await
        .unwrap();
    let writer = outbox::act(&st.pool, placement).await.unwrap().unwrap();
    let journal = Path::new(&place.at("media/movies"))
        .join(".singularr-recovery")
        .join(writer.request["writer"]["id"].as_str().unwrap());
    assert!(journal.join("original").is_file());
    assert_eq!(release(&deps).await.unwrap(), 1);
    assert!(
        !journal.join("original").exists(),
        "the original is released"
    );
    let destination = writer.request["writer"]["destination"].as_str().unwrap();
    assert_eq!(
        singularr_platform::placement::Content::read(&std::fs::File::open(destination).unwrap())
            .unwrap(),
        serde_json::from_value(writer.request["writer"]["output"].clone()).unwrap(),
        "the library keeps the placed file"
    );
    assert_eq!(
        hand_back_of(&st, &id).await["released"]["bytes"],
        json!(size)
    );
    assert_eq!(release(&deps).await.unwrap(), 0, "released once");
    let (_, queue) = call(&app, "GET", "/api/v1/processing/queue", None).await;
    assert_eq!(queue["retained"]["files"], json!(0));
    t.drop_db().await;
}

/// A placement whose run did not close imported or placed keeps its original whatever the time:
/// only a confirmed replacement may release it (S5).
#[tokio::test]
async fn a_failed_or_refused_run_keeps_its_retained_original() {
    let Some(t) = TestDb::new("kept_unconfirmed").await else {
        return;
    };
    let place = Place::new("kept-unconfirmed");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, _) = movie_hand_back(
        &t,
        &place,
        "0000f011",
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
    )
    .await;
    let (placement, _) = placed(&st, &deps, &fake, &id).await;
    let writer = outbox::act(&st.pool, placement).await.unwrap().unwrap();
    let original = Path::new(&place.at("media/movies"))
        .join(".singularr-recovery")
        .join(writer.request["writer"]["id"].as_str().unwrap())
        .join("original");
    st.settings.remember(
        singularr_platform::settings::INSTANCE,
        singularr::processing::handback::KEEP_ORIGINALS,
        json!(3_600),
    );
    for state in ["failed", "refused"] {
        sqlx::query(
            "UPDATE processing_runs SET state = $2, act_id = NULL,
                finished_at = now() - interval '30 days' WHERE id = $1",
        )
        .bind(&id)
        .bind(state)
        .execute(&st.pool)
        .await
        .unwrap();
        assert_eq!(
            singularr::processing::handback::release_retained(&deps)
                .await
                .unwrap(),
            0
        );
        assert!(original.is_file(), "a {state} run keeps its original");
        assert!(hand_back_of(&st, &id).await.get("released").is_none());
    }
    t.drop_db().await;
}

/// Closed runs whose placement left an original, inserted as the hand-back leaves them: the
/// placement act (a placement the worker never made unless `placement` is given), the manager's
/// record of each placed path. Each run closed a second after the one before, a month ago.
async fn retained_runs(
    st: &AppState,
    place: &Place,
    fake: &FakeTdarr,
    first: usize,
    count: usize,
    mode: &str,
    listed: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    for n in first..first + count {
        let frame = json!({"integration": "radarr", "type": "radarr", "movie": MOVIE, "file": 456});
        let (id, _, _) = inserted_run(
            st,
            place,
            &format!("{n:08x}"),
            NAMED,
            frame,
            None,
            None,
            None,
        )
        .await;
        let destination = format!("{}/Placed {n}.mkv", place.movie_folder());
        let writer = json!({"mode": mode, "id": uuid::Uuid::new_v4(),
            "original": place.source(), "destination": destination,
            "staged": format!("{}/staged-{n}.mkv", place.queue()),
            "expected": {"bytes": 1, "sha256": "00"}, "output": {"bytes": 1, "sha256": "00"}});
        let act: i64 = sqlx::query_scalar(
            "INSERT INTO acts(integration, kind, action, idempotency_key, request_hash, request,
              state, result, actor) VALUES('radarr', 'manager', 'import-file', $1, 'fixture', $2,
              'confirmed', '{}', 'fixture') RETURNING id",
        )
        .bind(format!("handback:{id}:place"))
        .bind(json!({"run": id, "phase": "place", "writer": writer}))
        .fetch_one(&st.pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE processing_runs SET state = 'imported', act_id = NULL,
                finished_at = now() - interval '30 days' + make_interval(secs => $2),
                handback = $3 WHERE id = $1",
        )
        .bind(&id)
        .bind(n as f64)
        .bind(json!({"writer_act": act, "retained": {"bytes": 1},
                     "import": {"act": act, "file": {"path": destination}}}))
        .execute(&st.pool)
        .await
        .unwrap();
        if listed {
            fake.arr
                .files
                .lock()
                .unwrap()
                .entry(MOVIE)
                .or_default()
                .push(json!({"id": 1000 + n, "path": destination, "size": 1}));
        }
        out.push(id);
    }
    out
}

/// Twenty-one releases the worker cannot answer: each pass asks the longest unasked first, so the
/// twenty-first is asked at the second pass (S4).
#[tokio::test]
async fn releases_the_worker_cannot_answer_do_not_starve_the_next() {
    let Some(t) = TestDb::new("release_order").await else {
        return;
    };
    let place = Place::new("release-order");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, _, _, _) = movie_hand_back(&t, &place, "0000f100", None).await;
    sqlx::query("UPDATE processing_runs SET state = 'failed', finished_at = now()")
        .execute(&st.pool)
        .await
        .unwrap();
    let ids = retained_runs(&st, &place, &fake, 0x200, 21, "replace", true).await;
    st.settings.remember(
        singularr_platform::settings::INSTANCE,
        singularr::processing::handback::KEEP_ORIGINALS,
        json!(3_600),
    );
    std::fs::rename(place.at("ipc/writer.sock"), place.at("ipc/offline.sock")).unwrap();
    let release = singularr::processing::handback::release_retained;
    assert_eq!(release(&deps).await.unwrap(), 0);
    let last = ids.last().unwrap();
    assert!(hand_back_of(&st, last).await.get("release_tried").is_none());
    assert_eq!(release(&deps).await.unwrap(), 0);
    assert!(
        hand_back_of(&st, last).await.get("release_tried").is_some(),
        "the twenty-first is asked at the second pass"
    );
    for id in &ids {
        assert!(hand_back_of(&st, id).await.get("released").is_none());
    }
    std::fs::rename(place.at("ipc/offline.sock"), place.at("ipc/writer.sock")).unwrap();
    t.drop_db().await;
}

/// A placement the worker has no record of (its journal removed by hand) is held with why and not
/// asked again (S4).
#[tokio::test]
async fn a_placement_the_worker_has_no_record_of_is_held() {
    let Some(t) = TestDb::new("release_absent").await else {
        return;
    };
    let place = Place::new("release-absent");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, _, _, _) = movie_hand_back(&t, &place, "0000f300", None).await;
    sqlx::query("UPDATE processing_runs SET state = 'failed', finished_at = now()")
        .execute(&st.pool)
        .await
        .unwrap();
    let ids = retained_runs(&st, &place, &fake, 0x300, 1, "replace", true).await;
    st.settings.remember(
        singularr_platform::settings::INSTANCE,
        singularr::processing::handback::KEEP_ORIGINALS,
        json!(3_600),
    );
    let release = singularr::processing::handback::release_retained;
    assert_eq!(release(&deps).await.unwrap(), 0);
    assert_eq!(
        hand_back_of(&st, &ids[0]).await["released"]["held"],
        json!("The placement worker has no record of this placement")
    );
    t.drop_db().await;
}

/// One closed run with a retained original, `mode` its placement's, the placed path listed by
/// Radarr or not, the retention passed: what the release recorded on it, null when nothing. None
/// only without a test database, where the test skips.
async fn one_release(test: &str, hex: usize, mode: &str, listed: bool) -> Option<Value> {
    let t = TestDb::new(test).await?;
    let place = Place::new(&test.replace('_', "-"));
    assert!(make_movie(&place.source()));
    let (fake, st, deps, _, _, _) = movie_hand_back(&t, &place, "0000f400", None).await;
    sqlx::query("UPDATE processing_runs SET state = 'failed', finished_at = now()")
        .execute(&st.pool)
        .await
        .unwrap();
    let ids = retained_runs(&st, &place, &fake, hex, 1, mode, listed).await;
    st.settings.remember(
        singularr_platform::settings::INSTANCE,
        singularr::processing::handback::KEEP_ORIGINALS,
        json!(3_600),
    );
    assert_eq!(
        singularr::processing::handback::release_retained(&deps)
            .await
            .unwrap(),
        0
    );
    let released = hand_back_of(&st, &ids[0]).await["released"].clone();
    t.drop_db().await;
    Some(released)
}

/// A folder move's original is never released: the title's folder holds no file after the move
/// (N1).
#[tokio::test]
async fn a_folder_move_keeps_its_original() {
    let Some(released) = one_release("release_moved", 0x400, "move_to_folder", true).await else {
        return;
    };
    assert_eq!(released["held"], json!("A folder move keeps its original"));
}

/// The original of a run whose title no longer has a file at the placed path is never released
/// (N1).
#[tokio::test]
async fn a_title_without_the_placed_file_keeps_its_original() {
    let Some(released) = one_release("release_unlisted", 0x410, "replace", false).await else {
        return;
    };
    assert_eq!(
        released["held"],
        json!("Radarr has no file of the title at the placed path")
    );
}

/// A picture of a source's minute, as ffmpeg's test source makes it.
fn make_clip(path: &str, seconds: u32) -> bool {
    if !Path::new(FFMPEG).is_file() {
        return make_movie(path);
    }
    std::process::Command::new(FFMPEG)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!("testsrc2=size=64x48:rate=5:duration={seconds}"))
        .args(["-c:v", "ffv1", "-an", path])
        .status()
        .is_ok_and(|s| s.success())
}

/// The output's running time is held to the source's within 0.1% (at least 0.1 s, at most 2 s):
/// an output a second short of a source's minute is not placed.
#[tokio::test]
async fn an_output_a_second_short_of_its_source_s_minute_is_not_placed() {
    let Some(t) = TestDb::new("short_by_a_second").await else {
        return;
    };
    let place = Place::new("short-by-a-second");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) = movie_hand_back(&t, &place, "0000f00b", None).await;
    assert!(make_clip(&output, 59));
    let size = std::fs::metadata(&output).unwrap().len() as i64;
    sqlx::query(
        "UPDATE processing_runs SET plan = jsonb_set(plan, '{frame,source_video_seconds}', '60'),
            result = jsonb_set(result, '{output,size}', to_jsonb($2::bigint)), output_size = $2
          WHERE id = $1",
    )
    .bind(&id)
    .bind(size)
    .execute(&st.pool)
    .await
    .unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "failed");
    assert_eq!(
        run.detail.as_deref(),
        Some("Output running time differs from the source")
    );
    assert!(run.act_id.is_none());
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    t.drop_db().await;
}

/// An output a second longer than its source's minute is not placed either: the bound holds both
/// ways.
#[tokio::test]
async fn an_output_a_second_longer_than_its_source_s_minute_is_not_placed() {
    let Some(t) = TestDb::new("long_by_a_second").await else {
        return;
    };
    let place = Place::new("long-by-a-second");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) = movie_hand_back(&t, &place, "0000f00c", None).await;
    assert!(make_clip(&output, 61));
    let size = std::fs::metadata(&output).unwrap().len() as i64;
    sqlx::query(
        "UPDATE processing_runs SET plan = jsonb_set(plan, '{frame,source_video_seconds}', '60'),
            result = jsonb_set(result, '{output,size}', to_jsonb($2::bigint)), output_size = $2
          WHERE id = $1",
    )
    .bind(&id)
    .bind(size)
    .execute(&st.pool)
    .await
    .unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.detail.as_deref()),
        (
            "failed",
            Some("Output running time differs from the source")
        )
    );
    assert!(run.act_id.is_none());
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    t.drop_db().await;
}

/// A missing title file is recovered only after the earlier import's command ended: one still
/// queued at Radarr blocks the recovery (r4 findings 1 and 2), and the output stays.
#[tokio::test]
async fn a_queued_earlier_command_blocks_the_recovery_of_a_missing_file() {
    let Some(t) = TestDb::new("recovery_queued").await else {
        return;
    };
    let place = Place::new("recovery-queued");
    assert!(make_movie(&place.source()));
    write_flows(&place);
    let fake = Arc::new(FakeTdarr::default());
    fake.arr
        .commands
        .lock()
        .unwrap()
        .insert(87, json!({"id": 87, "status": "queued"}));
    fake.arr.files.lock().unwrap().insert(MOVIE, Vec::new());
    fake.arr
        .movies
        .lock()
        .unwrap()
        .insert(MOVIE, json!({"id": MOVIE, "path": place.movie_folder()}));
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
    let frame = json!({"integration": "radarr", "type": "radarr", "movie": MOVIE, "file": 456});
    let (id, _, output) =
        inserted_run(&st, &place, "0000a006", NAMED, frame, None, None, None).await;
    let bytes = std::fs::read(&output).unwrap();
    let request = json!({"run": id, "title": MOVIE, "size": bytes.len(),
        "fingerprint": runs::fingerprint(Path::new(&output), bytes.len() as u64).unwrap()});
    let prior: i64 = sqlx::query_scalar(
        "INSERT INTO acts(integration, kind, action, idempotency_key, request_hash, request,
          state, result, actor) VALUES('radarr','manager','import-file',$1,'fixture',$2,
          'failed',$3,'fixture') RETURNING id",
    )
    .bind(&id)
    .bind(request)
    .bind(json!({"command": 87}))
    .fetch_one(&st.pool)
    .await
    .unwrap();
    store::set_handback(
        &mut st.pool.acquire().await.unwrap(),
        &id,
        &json!({"previous_imports": [prior]}),
    )
    .await
    .unwrap();
    std::fs::remove_file(place.source()).unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "refused", "{:?}", run.detail);
    assert!(run.act_id.is_none(), "nothing is placed");
    assert_eq!(std::fs::read(&output).unwrap(), bytes, "the output stays");
    t.drop_db().await;
}

/// A retry of a failed hand-back reads the manager alone: it goes on an installation whose Tdarr
/// is not configured (N2).
#[tokio::test]
async fn a_hand_back_retry_needs_no_worker() {
    let Some(t) = TestDb::new("retry_no_worker").await else {
        return;
    };
    let place = Place::new("retry-no-worker");
    assert!(make_movie(&place.source()));
    write_flows(&place);
    let fake = Arc::new(FakeTdarr::default());
    let st = state_with(
        &t.pool,
        Journal::new(),
        &fake,
        &place.at("flows"),
        false,
        true,
    );
    assert!(st.engines.processor("tdarr").is_none());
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
    let frame = json!({"integration": "radarr", "type": "radarr", "movie": MOVIE, "file": 456});
    let (id, _, _) = inserted_run(&st, &place, "0000f500", NAMED, frame, None, None, None).await;
    sqlx::query(
        "UPDATE processing_runs SET state = 'failed', failure = 'import', finished_at = now(),
            plan=jsonb_set(plan, '{frame,protection_title}', to_jsonb('movie-603'::text))
          WHERE id = $1",
    )
    .bind(&id)
    .execute(&st.pool)
    .await
    .unwrap();
    let app = routes::router(st.clone());
    use singularr::processing::protections;
    protections::set(&t.pool, &st.journal, "movie", 603, None, ACTOR)
        .await
        .unwrap();
    let (status, reply) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/retry"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["detail"], protections::PROTECTED);
    assert!(
        protections::clear(&t.pool, &st.journal, "movie", 603, &[], ACTOR)
            .await
            .unwrap()
    );
    let (status, retried) = call(
        &app,
        "POST",
        &format!("/api/v1/processing/runs/{id}/retry"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["state"], json!("handing_back"));
    t.drop_db().await;
}

/// An installation without the library placement worker (the home compose file starts none):
/// every flow that replaces or moves a file says it needs the worker, its plan cannot run and a
/// start is refused; a run that reaches its hand-back waits with why, and nothing is placed or
/// imported.
#[tokio::test]
async fn an_installation_without_the_placement_worker_replaces_nothing() {
    use singularr::api::processing_runs::CONNECT_WRITER;
    use singularr::processing::handback::NEEDS_WRITER;
    let Some(t) = TestDb::new("no_writer").await else {
        return;
    };
    let place = Place::new("no-writer");
    let (fake, st, app, deps) = applied(&t, &place, None, "convert-hevc", false).await;
    assert!(st.engines.placement_socket.is_none());
    let asked = format!(
        "/api/v1/processing/options?title=movie-603&file={}&service=tdarr",
        singularr::core::outbound::encode_component(NAME)
    );
    let (status, options) = call(&app, "GET", &asked, None).await;
    assert_eq!(status, StatusCode::OK, "{options}");
    let option = options["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["flow"] == "convert-hevc")
        .cloned()
        .unwrap();
    assert_eq!(
        (&option["wouldSend"], &option["reason"], &option["why"]),
        (
            &json!(false),
            &json!("placement_worker"),
            &json!(CONNECT_WRITER)
        ),
        "{option}"
    );
    let ask = json!({"title": "movie-603", "file": NAME, "flow": "convert-hevc"});
    let (status, plan) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (&plan["canRun"], &plan["why"]),
        (&json!(false), &json!(CONNECT_WRITER))
    );
    let mut start = ask;
    start["service"] = json!("tdarr");
    let (status, refused) = call(&app, "POST", "/api/v1/processing/runs", Some(start)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["detail"], json!(CONNECT_WRITER));
    assert!(fake.paths("scan").is_empty(), "nothing went to Tdarr");
    // A run started while the worker was there reaches its hand-back: it waits, and nothing goes.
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
    let frame = json!({"integration": "radarr", "type": "radarr", "movie": MOVIE, "file": 456});
    let (id, _, output) = inserted_run(
        &st,
        &place,
        "0000f600",
        NAMED,
        frame,
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
        Some("SHH"),
        None,
    )
    .await;
    let source = std::fs::read(place.source()).unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.detail.as_deref(), run.act_id),
        ("handing_back", Some(NEEDS_WRITER), None)
    );
    assert!(
        fake.arr.posts.lock().unwrap().is_empty(),
        "nothing imported"
    );
    assert_eq!(std::fs::read(place.source()).unwrap(), source);
    assert!(Path::new(&output).is_file());
    t.drop_db().await;
}

// Verify at the hand-back (#254, S5) ------------------------------------------------------------

/// NAMED with these checks on its verify step, beside its health check: the checks Singularr makes
/// at the hand-back.
fn verified_flow(checks: &str) -> String {
    let health = "kind = \"verify\"\nhealth = \"quick\"\n";
    assert!(NAMED.contains(health));
    NAMED.replace(health, &format!("{health}{checks}\n"))
}

/// Every check, each bound loose enough for an output made as the source is: tracks within 0.1 s,
/// the video covering 90% of the source's, a size of 5% to 300% of the source's.
const EVERY_CHECK: &str =
    "tracks_agree = 0.1\nvideo_coverage = 0.9\nsize = { min_share = 0.05, max_share = 3.0 }";

/// The verify step among the run's steps: video, audio, join, verify, result.
const VERIFY_STEP: i32 = 3;

/// A picture of `video` seconds and a sound in English of `audio` seconds, as ffmpeg's test
/// sources make them.
fn make_av(path: &str, video: f64, audio: f64) -> bool {
    std::process::Command::new(FFMPEG)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!("testsrc2=size=320x240:rate=25:duration={video}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "sine=frequency=1000:sample_rate=48000:duration={audio}"
        ))
        .args([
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
            path,
        ])
        .status()
        .is_ok_and(|s| s.success())
}

/// A movie run handing back through NAMED with these verify checks, as `movie_hand_back` makes it,
/// with the source's tracks recorded as its stage records them.
async fn verify_hand_back(
    t: &TestDb,
    place: &Place,
    hex: &str,
    checks: &str,
) -> (Arc<FakeTdarr>, AppState, RunsDeps, String, String, String) {
    verify_hand_back_through(t, place, hex, &verified_flow(checks)).await
}

/// [`verify_hand_back`] through this flow.
async fn verify_hand_back_through(
    t: &TestDb,
    place: &Place,
    hex: &str,
    flow: &str,
) -> (Arc<FakeTdarr>, AppState, RunsDeps, String, String, String) {
    let made = movie_hand_back_with(
        t,
        place,
        hex,
        Some("Film (2001) [Bluray-1080p]-[SHH]"),
        true,
        flow,
    )
    .await;
    let probe = singularr::core::media::probe(Path::new(&place.source()))
        .await
        .unwrap();
    let tracks = singularr::processing::handback::tracks_of(&probe);
    assert_eq!(tracks.len(), 2, "{tracks:?}");
    sqlx::query(
        "UPDATE processing_runs SET plan = jsonb_set(plan, '{frame,source_tracks}', $2) WHERE id = $1",
    )
    .bind(&made.3)
    .bind(json!(tracks))
    .execute(&made.1.pool)
    .await
    .unwrap();
    made
}

/// The run's output replaced: its size as the toolkit's result names it.
async fn output_replaced(st: &AppState, id: &str, output: &str) {
    let size = std::fs::metadata(output).unwrap().len() as i64;
    sqlx::query(
        "UPDATE processing_runs SET result = jsonb_set(result, '{output,size}', to_jsonb($2::bigint)),
            output_size = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(size)
    .execute(&st.pool)
    .await
    .unwrap();
}

/// The files of a run before its hand-back: the output's bytes, the source's bytes and digest.
struct Before {
    output: Vec<u8>,
    source: Vec<u8>,
    digest: singularr_platform::placement::Content,
}

fn before(place: &Place, output: &str) -> Before {
    Before {
        output: std::fs::read(output).unwrap(),
        source: std::fs::read(place.source()).unwrap(),
        digest: singularr_platform::placement::Content::read(
            &std::fs::File::open(place.source()).unwrap(),
        )
        .unwrap(),
    }
}

/// The run failed at its verify step with why: nothing sent to Radarr, its output kept as it was
/// (a kept output), the source as it was, its digest the same. Answers the hand-back's checks as
/// the verify step's evidence holds them, the node's own record beside them.
async fn failed_at_verify(
    st: &AppState,
    fake: &FakeTdarr,
    id: &str,
    place: &Place,
    output: &str,
    was: &Before,
    why: &str,
) -> Value {
    let run = store::one(&st.pool, id).await.unwrap().unwrap();
    assert_eq!(
        (
            run.state.as_str(),
            run.failure.as_deref(),
            run.failed_step,
            run.detail.as_deref()
        ),
        ("failed", Some("verify"), Some(VERIFY_STEP), Some(why))
    );
    assert!(run.act_id.is_none());
    assert!(
        fake.arr.posts.lock().unwrap().is_empty(),
        "nothing imported"
    );
    assert_eq!(
        std::fs::read(output).unwrap(),
        was.output,
        "the output is kept"
    );
    assert_eq!(hand_back_of(st, id).await["kept"]["output"], json!(output));
    assert_eq!(store::kept_outputs(&st.pool).await.unwrap().0, 1);
    assert_eq!(std::fs::read(place.source()).unwrap(), was.source);
    assert_eq!(
        singularr_platform::placement::Content::read(&std::fs::File::open(place.source()).unwrap())
            .unwrap(),
        was.digest,
        "the source's digest is unchanged"
    );
    let step = store::steps_of(&st.pool, id)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.index == VERIFY_STEP)
        .unwrap();
    assert_eq!(step.state, "failed");
    let evidence = step.evidence.unwrap();
    assert_eq!(evidence["ok"], json!(true), "the node's record stays");
    assert_eq!(evidence["handback"]["ok"], json!(false), "{evidence}");
    evidence["handback"]["checks"].clone()
}

/// One check of the hand-back's, by its setting.
fn check_of<'a>(checks: &'a Value, id: &str) -> &'a Value {
    checks
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == id)
        .unwrap_or_else(|| panic!("no {id} in {checks}"))
}

/// A copied duration tag must not hide an audio track that stops halfway through the video.
#[tokio::test]
async fn a_full_duration_tag_cannot_hide_short_audio_packets() {
    let Some(t) = TestDb::new("verify_tagged_audio").await else {
        return;
    };
    let place = Place::new("verify-tagged-audio");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) =
        verify_hand_back(&t, &place, "0000f70d", EVERY_CHECK).await;
    assert!(make_av(&output, 1.0, 0.5));
    let mut bytes = std::fs::read(&output).unwrap();
    let short = b"00:00:00.500000000";
    let start = bytes
        .windows(short.len())
        .position(|s| s == short)
        .expect("Matroska audio duration");
    bytes[start..start + short.len()].copy_from_slice(b"00:00:01.000000000");
    std::fs::write(&output, bytes).unwrap();
    output_replaced(&st, &id, &output).await;
    let probe = singularr::core::media::probe(Path::new(&output))
        .await
        .unwrap();
    let tags = singularr::processing::handback::tracks_of(&probe);
    assert_eq!(tags.len(), 2);
    assert!(tags.iter().all(|t| t.seconds == Some(1.0)), "{tags:?}");
    let was = before(&place, &output);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let checks = failed_at_verify(
        &st,
        &fake,
        &id,
        &place,
        &output,
        &was,
        "Output tracks differ from the plan",
    )
    .await;
    let tracks = check_of(&checks, "tracks_agree");
    assert_eq!(tracks["ok"], false);
    assert!(
        (tracks["value"].as_f64().unwrap() - 0.5).abs() < 0.02,
        "{tracks}"
    );
    assert_eq!(check_of(&checks, "video_coverage")["ok"], true);
    t.drop_db().await;
}

/// The source has two audio tracks. The output keeps only English. Check the original
/// and a separately requested language, both using the saved plan and the source tags.
#[tokio::test]
async fn a_missing_selected_language_keeps_the_output_for_review() {
    for (hex, original, choice) in [
        ("0000f70e", "fre", r#""original""#),
        ("0000f70f", "eng", r#"{ original_and = ["fre"] }"#),
    ] {
        let Some(t) = TestDb::new(&format!("verify_lang_{hex}")).await else {
            return;
        };
        let place = Place::new(&format!("verify-lang-{hex}"));
        let src = place.source();
        assert!(
            std::process::Command::new(FFMPEG)
                .args([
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
                    "-map",
                    "1:a",
                    "-c:v",
                    "ffv1",
                    "-c:a",
                    "flac",
                    "-metadata:s:a:0",
                    "language=eng",
                    "-metadata:s:a:1",
                    "language=fra",
                    &src
                ])
                .status()
                .unwrap()
                .success()
        );
        let flow = verified_flow(EVERY_CHECK).replace(
            "kind = \"audio\"",
            &format!("kind = \"audio\"\nlanguages = {choice}"),
        );
        let (fake, st, deps, id, _, output) = movie_hand_back_with(
            &t,
            &place,
            hex,
            Some("Film (2001) [Bluray-1080p]-[SHH]"),
            true,
            &flow,
        )
        .await;
        let measured = singularr::core::media::measure_tracks(
            &std::fs::File::open(&src).unwrap(),
            Path::new(&src),
        )
        .await
        .unwrap();
        assert_eq!(measured.audio_seconds.len(), 2);
        assert!(
            measured
                .audio_seconds
                .values()
                .all(|s| (*s - 1.0).abs() < 0.01)
        );
        let tracks = singularr::processing::handback::tracks_of(&measured.probe);
        assert_eq!(tracks.len(), 3);
        sqlx::query(
            "UPDATE processing_runs SET plan = jsonb_set(jsonb_set(plan, '{frame,source_tracks}', $2),
                '{frame,original_language}', to_jsonb($3::text)) WHERE id = $1",
        ).bind(&id).bind(json!(tracks)).bind(original).execute(&st.pool).await.unwrap();
        let was = before(&place, &output);
        singularr::processing::handback::pass(&deps, "tdarr")
            .await
            .unwrap();
        let checks = failed_at_verify(
            &st,
            &fake,
            &id,
            &place,
            &output,
            &was,
            "Output tracks differ from the plan",
        )
        .await;
        let tracks = check_of(&checks, "tracks_agree");
        assert_eq!(tracks["ok"], false);
        assert!(
            tracks["detail"].as_str().unwrap().contains("selected"),
            "{tracks}"
        );
        t.drop_db().await;
    }
}

/// An output whose sound ends half a second before its picture, past the flow's 0.1 s, places
/// nothing: the run fails at Verify with the value and the bound.
#[tokio::test]
async fn an_output_whose_audio_is_short_past_the_tolerance_is_not_placed() {
    let Some(t) = TestDb::new("verify_tracks").await else {
        return;
    };
    let place = Place::new("verify-tracks");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) =
        verify_hand_back(&t, &place, "0000f701", EVERY_CHECK).await;
    assert!(make_av(&output, 1.0, 0.5));
    output_replaced(&st, &id, &output).await;
    let was = before(&place, &output);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let checks = failed_at_verify(
        &st,
        &fake,
        &id,
        &place,
        &output,
        &was,
        "Output tracks differ from the plan",
    )
    .await;
    let tracks = check_of(&checks, "tracks_agree");
    assert_eq!(
        (&tracks["ok"], &tracks["unit"], &tracks["bound"]),
        (&json!(false), &json!("seconds"), &json!({"at_most": 0.1})),
        "{tracks}"
    );
    let short = tracks["value"].as_f64().unwrap();
    assert!((short - 0.5).abs() < 0.05, "{tracks}");
    // The other checks are made too, and pass.
    assert_eq!(check_of(&checks, "video_coverage")["ok"], json!(true));
    assert_eq!(check_of(&checks, "size")["ok"], json!(true));
    t.drop_db().await;
}

/// An output cut short, half a second of the source's second, is under the flow's video coverage
/// of 90%: the run fails at Verify with the value and the bound.
#[tokio::test]
async fn an_output_cut_short_under_its_video_coverage_is_not_placed() {
    let Some(t) = TestDb::new("verify_coverage").await else {
        return;
    };
    let place = Place::new("verify-coverage");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) =
        verify_hand_back(&t, &place, "0000f702", EVERY_CHECK).await;
    assert!(make_av(&output, 0.5, 0.5));
    output_replaced(&st, &id, &output).await;
    let was = before(&place, &output);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let checks = failed_at_verify(
        &st,
        &fake,
        &id,
        &place,
        &output,
        &was,
        "Output video covers less of the source than the flow allows",
    )
    .await;
    let coverage = check_of(&checks, "video_coverage");
    assert_eq!(
        (&coverage["ok"], &coverage["unit"], &coverage["bound"]),
        (&json!(false), &json!("share"), &json!({"at_least": 0.9})),
        "{coverage}"
    );
    let share = coverage["value"].as_f64().unwrap();
    assert!((share - 0.5).abs() < 0.05, "{coverage}");
    assert_eq!(check_of(&checks, "tracks_agree")["ok"], json!(true));
    t.drop_db().await;
}

/// An output as large as its source is over a size share of at most half the source's: the run
/// fails at Verify with the value and the bound.
#[tokio::test]
async fn an_output_over_its_size_share_is_not_placed() {
    let Some(t) = TestDb::new("verify_size").await else {
        return;
    };
    let place = Place::new("verify-size");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) =
        verify_hand_back(&t, &place, "0000f703", "size = { max_share = 0.5 }").await;
    let was = before(&place, &output);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let checks = failed_at_verify(
        &st,
        &fake,
        &id,
        &place,
        &output,
        &was,
        "Output size is outside the flow's bounds",
    )
    .await;
    let size = check_of(&checks, "size");
    assert_eq!(
        (&size["ok"], &size["unit"], &size["bound"]),
        (&json!(false), &json!("share"), &json!({"at_most": 0.5})),
        "{size}"
    );
    let source = std::fs::metadata(place.source()).unwrap().len() as f64;
    let share = size["value"].as_f64().unwrap();
    assert!(
        (share - was.output.len() as f64 / source).abs() < 1e-9,
        "{size}"
    );
    assert_eq!(checks.as_array().unwrap().len(), 1, "the step's own checks");
    t.drop_db().await;
}

/// An output within every bound places as before, the three values in its verify step's evidence.
#[tokio::test]
async fn an_output_within_every_bound_places_with_its_checks_in_the_evidence() {
    let Some(t) = TestDb::new("verify_within").await else {
        return;
    };
    let place = Place::new("verify-within");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, _) = verify_hand_back(&t, &place, "0000f704", EVERY_CHECK).await;
    let (_, scan) = placed(&st, &deps, &fake, &id).await;
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    wait_for(&st.pool, &id, "imported").await;
    let step = store::steps_of(&st.pool, &id)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.index == VERIFY_STEP)
        .unwrap();
    assert_eq!(step.state, "done");
    let evidence = step.evidence.unwrap();
    assert_eq!(evidence["handback"]["ok"], json!(true), "{evidence}");
    let checks = &evidence["handback"]["checks"];
    for id in ["tracks_agree", "video_coverage", "size"] {
        let c = check_of(checks, id);
        assert_eq!(c["ok"], json!(true), "{c}");
        assert!(c["value"].as_f64().is_some(), "{c}");
        assert!(c["bound"].is_object(), "{c}");
    }
    assert!(
        (check_of(checks, "video_coverage")["value"]
            .as_f64()
            .unwrap()
            - 1.0)
            .abs()
            < 0.05
    );
    t.drop_db().await;
}

#[tokio::test]
async fn an_empty_output_fails_before_verification() {
    let Some(t) = TestDb::new("empty_before_verify").await else {
        return;
    };
    let place = Place::new("empty-before-verify");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) =
        verify_hand_back(&t, &place, "0000f70c", EVERY_CHECK).await;
    std::fs::write(&output, []).unwrap();
    let original = std::fs::read(place.source()).unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    assert_eq!(run.state, "failed");
    assert_eq!(run.failure.as_deref(), Some("import"));
    assert_eq!(run.detail.as_deref(), Some("No output in the run folder"));
    assert!(run.act_id.is_none());
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(place.source()).unwrap(), original);
    t.drop_db().await;
}

/// Verification is a local retry. A corrected output must pass every check before placement.
#[tokio::test]
async fn a_retry_verifies_the_corrected_output_before_placement() {
    let Some(t) = TestDb::new("retry_verified_output").await else {
        return;
    };
    let place = Place::new("retry-verified-output");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) =
        verify_hand_back(&t, &place, "0000f70a", EVERY_CHECK).await;
    let good = std::fs::read(&output).unwrap();
    // Damage the file in place. Its recorded size and the worker result stay unchanged.
    std::fs::write(&output, vec![0; good.len()]).unwrap();
    let was = before(&place, &output);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let first = failed_at_verify(
        &st,
        &fake,
        &id,
        &place,
        &output,
        &was,
        "Output video could not be measured",
    )
    .await;
    assert_eq!(check_of(&first, "tracks_agree")["ok"], false);

    runs::retry(&deps, None, &id, ACTOR).await.unwrap();
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    failed_at_verify(
        &st,
        &fake,
        &id,
        &place,
        &output,
        &was,
        "Output video could not be measured",
    )
    .await;

    std::fs::write(&output, &good).unwrap();
    let again = runs::retry(&deps, None, &id, ACTOR).await.unwrap();
    assert_eq!(again.state, "handing_back");
    assert!(again.act_id.is_none());
    assert!(fake.arr.posts.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(place.source()).unwrap(), was.source);
    let (_, scan) = placed(&st, &deps, &fake, &id).await;
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    wait_for(&st.pool, &id, "imported").await;
    let step = store::steps_of(&st.pool, &id)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.index == VERIFY_STEP)
        .unwrap();
    assert_eq!(step.state, "done");
    let evidence = step.evidence.unwrap();
    assert_eq!(evidence["ok"], true);
    assert_eq!(evidence["handback"]["ok"], true);
    for check in ["tracks_agree", "video_coverage", "size"] {
        assert_eq!(check_of(&evidence["handback"]["checks"], check)["ok"], true);
    }
    assert_eq!(store::kept_outputs(&st.pool).await.unwrap().0, 0);
    t.drop_db().await;
}

/// The class alone protects the directory if older run records lost their output paths.
#[tokio::test]
async fn a_verification_failure_with_missing_paths_is_never_swept() {
    let Some(t) = TestDb::new("verify_missing_paths").await else {
        return;
    };
    let place = Place::new("verify-missing-paths");
    assert!(make_movie(&place.source()));
    let (_, st, deps, id, _, output) = movie_hand_back(&t, &place, "0000f70b", None).await;
    let kept = std::fs::read(&output).unwrap();
    sqlx::query(
        "UPDATE processing_runs SET state = 'failed', failure = 'verify', handback = NULL,
            result = NULL, output_path = NULL, result_path = NULL,
            finished_at = now() - interval '30 days', updated_at = now() - interval '30 days'
          WHERE id = $1",
    )
    .bind(&id)
    .execute(&st.pool)
    .await
    .unwrap();
    let run = store::one(&st.pool, &id).await.unwrap().unwrap();
    let now = chrono::Utc::now();
    let leftovers = store::controller_leftovers(&st.pool, now, now, 10)
        .await
        .unwrap();
    assert!(leftovers.iter().all(|r| r.id != id));
    runs::close(&deps, &run).await.unwrap();
    assert_eq!(std::fs::read(output).unwrap(), kept);
    assert!(
        store::one(&st.pool, &id)
            .await
            .unwrap()
            .unwrap()
            .folder_removed_at
            .is_none()
    );
    t.drop_db().await;
}

/// An output whose probe cannot be read, a file that is no media or the first 4 KiB of a movie,
/// fails Verify: no check passes for lack of a value. (An empty output is no output: the hand-back
/// fails before its verification, `No output in the run folder`, as it did.)
#[tokio::test]
async fn an_output_that_cannot_be_probed_fails_verify() {
    for (hex, cut) in [("0000f705", None), ("0000f706", Some(4096usize))] {
        let label = cut.map_or_else(|| "nomedia".to_string(), |c| c.to_string());
        let Some(t) = TestDb::new(&format!("verify_unread_{label}")).await else {
            return;
        };
        let place = Place::new(&format!("verify-unread-{label}"));
        assert!(make_movie(&place.source()));
        let (fake, st, deps, id, _, output) = verify_hand_back(&t, &place, hex, EVERY_CHECK).await;
        let bytes = std::fs::read(&output).unwrap();
        let written = match cut {
            Some(cut) => bytes[..cut].to_vec(),
            None => b"no media here\n".repeat(512),
        };
        std::fs::write(&output, written).unwrap();
        output_replaced(&st, &id, &output).await;
        let was = before(&place, &output);
        singularr::processing::handback::pass(&deps, "tdarr")
            .await
            .unwrap();
        let checks = failed_at_verify(
            &st,
            &fake,
            &id,
            &place,
            &output,
            &was,
            "Output video could not be measured",
        )
        .await;
        for id in ["tracks_agree", "video_coverage"] {
            let c = check_of(&checks, id);
            assert_eq!(
                (&c["ok"], &c["value"]),
                (&json!(false), &Value::Null),
                "{label}: {c}"
            );
        }
        t.drop_db().await;
    }
}

/// Hostile bounds a save refuses, in a stored plan all the same (a negative tolerance, a coverage
/// above 1, a negative least size), fail the run at Verify rather than passing it.
#[tokio::test]
async fn a_stored_bound_out_of_range_fails_the_run() {
    let Some(t) = TestDb::new("verify_hostile").await else {
        return;
    };
    let place = Place::new("verify-hostile");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, output) =
        verify_hand_back(&t, &place, "0000f707", EVERY_CHECK).await;
    sqlx::query(
        "UPDATE processing_runs SET plan = jsonb_set(jsonb_set(jsonb_set(plan,
            '{steps,3,settings,tracks_agree}', '-1'),
            '{steps,3,settings,video_coverage}', '1.5'),
            '{steps,3,settings,size}', '{\"min_share\": -1}') WHERE id = $1",
    )
    .bind(&id)
    .execute(&st.pool)
    .await
    .unwrap();
    let was = before(&place, &output);
    singularr::processing::handback::pass(&deps, "tdarr")
        .await
        .unwrap();
    let checks = failed_at_verify(
        &st,
        &fake,
        &id,
        &place,
        &output,
        &was,
        "The flow's track tolerance is out of range",
    )
    .await;
    for id in ["tracks_agree", "video_coverage", "size"] {
        let c = check_of(&checks, id);
        assert_eq!(
            (&c["ok"], &c["value"]),
            (&json!(false), &Value::Null),
            "{c}"
        );
    }
    t.drop_db().await;
}

/// A run staged before Singularr made the checks gave them to its node in run.json, and its node
/// passed them: that verdict holds, and the hand-back does not verify them again to another. The
/// same output on a run staged since fails the size share
/// (`an_output_over_its_size_share_is_not_placed`).
#[tokio::test]
async fn a_run_its_node_verified_is_not_verified_again() {
    let Some(t) = TestDb::new("verify_in_flight").await else {
        return;
    };
    let place = Place::new("verify-in-flight");
    assert!(make_movie(&place.source()));
    let (fake, st, deps, id, _, _) =
        verify_hand_back(&t, &place, "0000f708", "size = { max_share = 0.5 }").await;
    // run.json as a stage before this wrote it: every step with its settings as planned.
    let plan = store::papers(&st.pool, &id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap();
    let steps: Vec<Value> = plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| json!({"kind": s["kind"], "settings": s["settings"]}))
        .collect();
    assert_eq!(
        steps[VERIFY_STEP as usize]["settings"]["size"],
        json!({"max_share": 0.5})
    );
    sqlx::query(
        "UPDATE processing_runs SET run_json = jsonb_set(run_json, '{steps}', $2) WHERE id = $1",
    )
    .bind(&id)
    .bind(json!(steps))
    .execute(&st.pool)
    .await
    .unwrap();
    let (_, scan) = placed(&st, &deps, &fake, &id).await;
    st.outbox().confirm(scan.id, 1, 1).await.unwrap();
    wait_for(&st.pool, &id, "imported").await;
    let step = store::steps_of(&st.pool, &id)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.index == VERIFY_STEP)
        .unwrap();
    assert_eq!(step.state, "done");
    assert!(
        step.evidence.unwrap().get("handback").is_none(),
        "no check made again"
    );
    t.drop_db().await;
}

/// NAMED with these checks on its verify step and no health check: the stage gives the node
/// nothing of the step (`"settings": {}` in run.json), every check of it Singularr's.
fn checks_only_flow(checks: &str) -> String {
    let health = "kind = \"verify\"\nhealth = \"quick\"\n";
    assert!(NAMED.contains(health));
    NAMED.replace(health, &format!("kind = \"verify\"\n{checks}\n"))
}

/// run.json's steps as the stage writes them: each step's settings for the node
/// (`node_settings`), a verify step's without the checks Singularr makes at the hand-back.
async fn staged_steps(st: &AppState, id: &str) -> Vec<Value> {
    use singularr_core::flow::run::{PlannedStep, node_settings};
    let plan = store::papers(&st.pool, id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap();
    let steps: Vec<Value> = plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let s: PlannedStep = serde_json::from_value(s.clone()).unwrap();
            json!({"kind": s.kind.id(), "settings": node_settings(s.kind, &s.settings)})
        })
        .collect();
    sqlx::query(
        "UPDATE processing_runs SET run_json = jsonb_set(run_json, '{steps}', $2) WHERE id = $1",
    )
    .bind(id)
    .bind(json!(steps))
    .execute(&st.pool)
    .await
    .unwrap();
    steps
}

/// A verify step without a health check: the stage gives the node nothing of it, and the node may
/// write no record for it, or one that says it skipped the step. Singularr makes every check of it
/// at the hand-back and the run places, the step done with the checks in its evidence (review 1 of
/// #294, finding 2). A record of the node's that failed the step still fails the run.
#[tokio::test]
async fn a_verify_step_the_node_was_given_nothing_of_is_verified_by_singularr_and_placed() {
    for (hex, label, state, node) in [
        ("0000f709", "none", "waiting", None),
        (
            "0000f70a",
            "skipped",
            "skipped",
            Some(json!({"ok": true, "skipped": true})),
        ),
        ("0000f70b", "failed", "failed", Some(json!({"ok": false}))),
        ("0000f711", "array", "failed", Some(json!([true]))),
        ("0000f712", "scalar", "failed", Some(json!(true))),
        (
            "0000f713",
            "missing",
            "failed",
            Some(json!({"reason":"no verdict"})),
        ),
        ("0000f714", "empty", "failed", Some(json!({}))),
        (
            "0000f715",
            "prior",
            "failed",
            Some(json!({"handback":{"ok":false,"at":"2026-12-18T12:00:00Z","checks":[]}})),
        ),
    ] {
        let Some(t) = TestDb::new(&format!("verify_bare_{label}")).await else {
            return;
        };
        let place = Place::new(&format!("verify-bare-{label}"));
        assert!(make_movie(&place.source()));
        let (fake, st, deps, id, _, _) =
            verify_hand_back_through(&t, &place, hex, &checks_only_flow(EVERY_CHECK)).await;
        let steps = staged_steps(&st, &id).await;
        assert_eq!(
            steps[VERIFY_STEP as usize],
            json!({"kind": "verify", "settings": {}})
        );
        // The node's record of the step: none, skipped or failed.
        sqlx::query(
            "UPDATE processing_run_steps SET state = $3, evidence = $4 WHERE run = $1 AND index = $2",
        )
        .bind(&id)
        .bind(VERIFY_STEP)
        .bind(state)
        .bind(node.clone())
        .execute(&st.pool)
        .await
        .unwrap();
        singularr::processing::handback::pass(&deps, "tdarr")
            .await
            .unwrap();
        let run = store::one(&st.pool, &id).await.unwrap().unwrap();
        if state == "failed" && label != "prior" {
            assert!(run.act_id.is_none());
            assert_eq!(
                (run.state.as_str(), run.detail.as_deref()),
                ("failed", Some("Output verification did not finish"))
            );
            assert!(
                fake.arr.posts.lock().unwrap().is_empty(),
                "nothing imported"
            );
            t.drop_db().await;
            continue;
        }
        let placement = run
            .act_id
            .unwrap_or_else(|| panic!("{label}: not placed: {} {:?}", run.state, run.detail));
        st.outbox().send(placement).await.unwrap();
        let scan = rescan_for(&st, &deps, placement, true).await;
        fake.arr.finish_scan(&scan);
        st.outbox().confirm(scan.id, 1, 1).await.unwrap();
        wait_for(&st.pool, &id, "imported").await;
        let step = store::steps_of(&st.pool, &id)
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.index == VERIFY_STEP)
            .unwrap();
        assert_eq!(step.state, "done", "{label}");
        let evidence = step.evidence.unwrap();
        assert_eq!(
            evidence["handback"]["ok"],
            json!(true),
            "{label}: {evidence}"
        );
        for c in ["tracks_agree", "video_coverage", "size"] {
            let c = check_of(&evidence["handback"]["checks"], c);
            assert_eq!(c["ok"], json!(true), "{label}: {c}");
        }
        assert_eq!(
            evidence.get("skipped"),
            node.as_ref().and_then(|n| n.get("skipped")),
            "{label}: the node's record stays"
        );
        t.drop_db().await;
    }
}
