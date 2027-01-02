//! Database-backed tests of the guide catalog: the migration, the pass over recorded answers
//! of GitHub and over a folder, what each failure leaves behind, the job, the routes that read
//! the catalog.
//!
//! Like `db.rs`, they run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may
//! create databases on. Without one each test names the variable and passes. Each test makes a
//! database of its own and drops it afterwards. GitHub is recorded answers: the listing and the files of the pinned
//! copy under `third_party/trash-guides`, the commit under `tests/fixtures/guides`, sent through
//! the real outbound allowlist. No test calls GitHub.
#![cfg(feature = "ssr")]

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use futures::future::BoxFuture;
use reqwest::Url;
use serde_json::{Value, json};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::core::auth::{self, Caller};
use singularr::core::config::Config;
use singularr::core::journal::{Fence, Journal};
use singularr::core::model::{Area, Grant, NewApiKey};
use singularr::core::outbound::recorded::Recorded;
use singularr::core::outbound::{Method, OutRequest, OutResponse, Outbound, Transport};
use singularr::core::runtime::{self, LeaseError, Runtime, Schedule, Timing};
use singularr::core::{db, store as core_store};
use singularr::engines::service::{EngineSet, allowlist};
use singularr::guides::pass::pass;
use singularr::guides::{self, GuideDeps, Guides, GuidesJob, Reads, store};
use singularr::homemovies::service::HomeMovies;
use singularr::lifecycle::jobs as runtime_jobs;
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::policy::{ActivePolicy, PolicyCell};
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use singularr_core::guide::layout::{self, Limits};
use singularr_core::guide::{App, Kind, blob, path_key};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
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

/// The commit the pinned copy is at. Two made up ones follow it.
const C1: &str = "7316a2b6b9b81dd228512cfcd2a4de8698c7250a";
const C2: &str = "c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2";
const C3: &str = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";

const AMZN: &str = "docs/json/radarr/cf/amzn.json";
const AMZN_SHOWS: &str = "docs/json/sonarr/cf/amzn.json";
const AMZN_TEXT: &str = "includes/cf-descriptions/amzn.md";

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The pinned copy of the guide.
fn copy() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../third_party/trash-guides")
}

/// What GitHub holds at one commit: the listing as its API answers it and the files the
/// catalog reads.
#[derive(Clone)]
struct Upstream {
    commit: String,
    tree: Value,
    files: BTreeMap<String, Vec<u8>>,
}

/// GitHub at the pinned commit.
fn pinned() -> Upstream {
    let root = copy();
    let text = |path: &str| {
        std::fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    };
    let listing = text("listing.json");
    let files = layout::github_tree(listing.as_bytes()).unwrap();
    let metadata = layout::metadata(text(layout::METADATA).as_bytes(), &Limits::DEFAULT).unwrap();
    let files = layout::wanted(&metadata, &files, &Limits::DEFAULT)
        .unwrap()
        .files
        .into_iter()
        .map(|file| {
            let bytes = std::fs::read(root.join(&file.path)).unwrap();
            (file.path, bytes)
        })
        .collect();
    Upstream {
        commit: C1.to_string(),
        tree: serde_json::from_str(&listing).unwrap(),
        files,
    }
}

impl Upstream {
    /// The same files at another commit.
    fn at(&self, commit: &str) -> Upstream {
        Upstream {
            commit: commit.to_string(),
            ..self.clone()
        }
    }

    /// A file with these bytes: a new one, or in place of the one at its path.
    fn put(&mut self, path: &str, bytes: &[u8]) {
        let id = blob::id(bytes);
        let entry = json!({
            "path": path, "mode": "100644", "type": "blob", "sha": id, "size": bytes.len(),
            "url": format!("https://api.github.com/repos/TRaSH-Guides/Guides/git/blobs/{id}"),
        });
        let tree = self.tree["tree"].as_array_mut().unwrap();
        match tree.iter_mut().find(|e| e["path"] == path) {
            Some(there) => *there = entry,
            None => tree.push(entry),
        }
        self.files.insert(path.to_string(), bytes.to_vec());
    }

    fn remove(&mut self, path: &str) {
        self.tree["tree"]
            .as_array_mut()
            .unwrap()
            .retain(|e| e["path"] != path);
        self.files.remove(path);
    }

    fn text(&self, path: &str) -> String {
        String::from_utf8(self.files[path].clone()).unwrap()
    }

    /// The file with one line more: other bytes, the same meaning.
    fn touch(&mut self, path: &str) {
        let mut bytes = self.files[path].clone();
        bytes.push(b'\n');
        self.put(path, &bytes);
    }
}

/// Record what GitHub answers for this commit: the branch with an `ETag`, the listing, the
/// files. `only` names the files that answer. Every file answers when it is none.
fn record(recorded: &Recorded, up: &Upstream, etag: &str, only: Option<&[&str]>) {
    let commit = fixture("guides/commit.json").replace(C1, &up.commit);
    recorded.answer_with(
        Method::Get,
        "/commits/master",
        200,
        &commit,
        &[("etag", etag)],
    );
    recorded.answer(
        Method::Get,
        &format!("/git/trees/{}", up.commit),
        200,
        &up.tree.to_string(),
    );
    for (path, bytes) in &up.files {
        if only.is_none_or(|paths| paths.contains(&path.as_str())) {
            recorded.answer_bytes(Method::Get, &format!("/{}/{path}", up.commit), 200, bytes);
        }
    }
}

fn env(extra: &[(&'static str, &'static str)]) -> BTreeMap<&'static str, &'static str> {
    let mut env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
    ]);
    env.extend(extra.iter().copied());
    env
}

/// What a pass needs over a test database, GitHub answering from `transport` through the real
/// allowlist of this configuration.
fn deps_on(
    pool: &PgPool,
    transport: Arc<dyn Transport>,
    extra: &[(&'static str, &'static str)],
    limits: Limits,
) -> GuideDeps {
    let env = env(extra);
    let config = Config::from(&env).unwrap();
    let allow = allowlist(&config).unwrap();
    GuideDeps {
        pool: pool.clone(),
        journal: Journal::new(),
        out: Outbound::with_transport(allow, transport),
        settings: Arc::new(Settings::new(&config, &env, None)),
        guides: Guides::default(),
        limits,
    }
}

fn deps_with(
    pool: &PgPool,
    recorded: &Arc<Recorded>,
    extra: &[(&'static str, &'static str)],
    limits: Limits,
) -> GuideDeps {
    deps_on(pool, recorded.clone(), extra, limits)
}

/// What a test hands the watch to run before a call.
type Hook = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// Recorded answers behind a watch. It counts the calls in flight. Before each call whose
/// address holds a given text it runs what a test hands it: a wait, a change of a setting.
struct Watched {
    inner: Arc<Recorded>,
    flying: AtomicUsize,
    most: AtomicUsize,
    before: Mutex<Option<(String, Hook)>>,
}

impl Watched {
    fn over(inner: &Arc<Recorded>) -> Arc<Watched> {
        Arc::new(Watched {
            inner: inner.clone(),
            flying: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            before: Mutex::new(None),
        })
    }

    /// Run `hook` before each call whose address holds `part`.
    fn before(&self, part: &str, hook: Hook) {
        *self.before.lock().unwrap() = Some((part.to_string(), hook));
    }

    /// No call is held up any more.
    fn free(&self) {
        *self.before.lock().unwrap() = None;
    }

    /// The most calls that were in flight at one moment.
    fn most(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Transport for Watched {
    fn sleeps(&self) -> bool {
        false
    }

    fn waited(&self, wait: Duration) {
        self.inner.waited(wait);
    }

    async fn send(&self, url: Url, req: &OutRequest) -> Result<OutResponse, String> {
        let hook = self
            .before
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(part, _)| url.as_str().contains(part.as_str()))
            .map(|(_, hook)| hook.clone());
        if let Some(hook) = hook {
            hook().await;
        }
        let now = self.flying.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        // A call takes a moment: calls sent together are in flight together.
        tokio::time::sleep(Duration::from_millis(2)).await;
        let answer = self.inner.send(url, req).await;
        self.flying.fetch_sub(1, Ordering::SeqCst);
        answer
    }
}

/// Take the source's row away, its items with it: a test that tries one commit several ways
/// starts each try with nothing remembered.
async fn forget(pool: &PgPool) {
    sqlx::query("DELETE FROM guide_sources")
        .execute(pool)
        .await
        .unwrap();
}

fn guide_deps(pool: &PgPool, recorded: &Arc<Recorded>) -> GuideDeps {
    deps_with(pool, recorded, &[], Limits::DEFAULT)
}

async fn blobs(pool: &PgPool) -> i64 {
    store::blob_count(pool).await.unwrap()
}

async fn items(pool: &PgPool) -> Vec<store::ItemRow> {
    store::items(pool, guides::SOURCE).await.unwrap()
}

async fn source(pool: &PgPool) -> store::SourceRow {
    store::source(pool, guides::SOURCE)
        .await
        .unwrap()
        .expect("the source has a row")
}

/// The bodies of the `guides_updated` events, oldest first.
async fn updates(pool: &PgPool) -> Vec<Value> {
    core_store::events_after(pool, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "guides_updated")
        .map(|e| {
            assert_eq!(
                (
                    e.subject_type.as_str(),
                    e.subject_id.as_str(),
                    e.actor.as_str()
                ),
                ("guide", "trash", "guides")
            );
            e.body
        })
        .collect()
}

fn header(call: &OutRequest, name: &str) -> Option<String> {
    call.headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

// The migration ------------------------------------------------------------------------------------

#[tokio::test]
async fn the_migration_makes_the_three_tables_with_their_checks() {
    let Some(t) = TestDb::new("guides_migration").await else {
        return;
    };
    let run = |sql: &'static str| {
        let pool = t.pool.clone();
        async move { sqlx::query(sql).execute(&pool).await }
    };
    run("INSERT INTO guide_sources (id, label, kind, location)
         VALUES ('trash', 'TRaSH Guides', 'github', 'TRaSH-Guides/Guides@master')")
    .await
    .unwrap();
    // A source is a GitHub repository or a folder.
    assert!(
        run("INSERT INTO guide_sources (id, label, kind, location)
             VALUES ('other', 'Other', 'ftp', 'somewhere')")
        .await
        .is_err()
    );
    // A blob is named by the git blob id of its bytes: forty hexadecimal digits, lower case.
    let blob_row = |sha: String, bytes: i32| {
        let pool = t.pool.clone();
        async move {
            sqlx::query("INSERT INTO guide_blobs (sha, body, bytes) VALUES ($1, '{}', $2)")
                .bind(sha)
                .bind(bytes)
                .execute(&pool)
                .await
        }
    };
    let sha = blob::id(b"{}");
    blob_row(sha.clone(), 2).await.unwrap();
    assert!(blob_row(sha.clone(), 2).await.is_err(), "a blob is one row");
    for bad in [
        "master",
        "",
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c539",
        "E69DE29BB2D1D6434B8B29AE775AD8C2E48C5391",
        "g69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
    ] {
        assert!(blob_row(bad.to_string(), 0).await.is_err(), "{bad}");
    }
    assert!(blob_row(blob::id(b"x"), -1).await.is_err());
    let item = |kind: &'static str, key: &'static str, blob: String| {
        let pool = t.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO guide_items (source, app, kind, key, name, path, blob, revision)
                 VALUES ('trash', 'radarr', $1, $2, 'A', 'docs/json/radarr/cf/a.json', $3, 'c1')",
            )
            .bind(kind)
            .bind(key)
            .bind(blob)
            .execute(&pool)
            .await
        }
    };
    item("custom_format", "aa", sha.clone()).await.unwrap();
    // An item is one row per source, app, kind and key.
    assert!(item("custom_format", "aa", sha.clone()).await.is_err());
    item("format_group", "aa", sha.clone()).await.unwrap();
    // A kind this build does not know, a blob that is not stored, a source that is not there.
    assert!(item("playlist", "bb", sha.clone()).await.is_err());
    assert!(
        item("custom_format", "cc", blob::id(b"never stored"))
            .await
            .is_err()
    );
    assert!(
        run(
            "INSERT INTO guide_items (source, app, kind, key, name, path, blob, revision)
             SELECT 'nowhere', 'radarr', 'naming', 'n', 'N', 'p', sha, 'c1' FROM guide_blobs"
        )
        .await
        .is_err()
    );
    // An item of which no text is held has no blob. It has its reason.
    let no_text = |problem: Option<&'static str>| {
        let pool = t.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO guide_items (source, app, kind, key, name, path, revision, problem)
                 VALUES ('trash', 'radarr', 'custom_format', 'docs/json/radarr/cf/a b.json',
                         'a b.json', 'docs/json/radarr/cf/a b.json', 'c1', $1)",
            )
            .bind(problem)
            .execute(&pool)
            .await
        }
    };
    assert!(no_text(None).await.is_err(), "no blob and no reason");
    no_text(Some("The file's name is not read")).await.unwrap();
    // A blob an item names stays.
    assert!(run("DELETE FROM guide_blobs").await.is_err());
    // A source's items go with it. The blobs stay.
    run("DELETE FROM guide_sources WHERE id = 'trash'")
        .await
        .unwrap();
    assert!(items(&t.pool).await.is_empty());
    assert_eq!(blobs(&t.pool).await, 1);
    t.drop_db().await;
}

// The pass over GitHub -----------------------------------------------------------------------------

#[tokio::test]
async fn a_first_pass_stores_every_file_and_a_second_asks_once_and_writes_nothing() {
    let Some(t) = TestDb::new("guides_first").await else {
        return;
    };
    let recorded = Recorded::new();
    let up = pinned();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);

    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b: 902 items"
    );
    assert_eq!(blobs(&t.pool).await, 904);
    let rows = items(&t.pool).await;
    let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for row in &rows {
        *counts
            .entry((row.app.as_str(), row.kind.as_str()))
            .or_default() += 1;
        assert_eq!(row.revision, C1);
        assert_eq!(row.problem, None, "{}", row.path);
    }
    let expected: BTreeMap<(&str, &str), usize> = [
        (("radarr", "custom_format"), 242),
        (("radarr", "format_group"), 40),
        (("radarr", "quality_profile"), 39),
        (("radarr", "profile_group"), 1),
        (("radarr", "size_table"), 4),
        (("radarr", "naming"), 1),
        (("radarr", "conflicts"), 1),
        (("sonarr", "custom_format"), 235),
        (("sonarr", "format_group"), 38),
        (("sonarr", "quality_profile"), 23),
        (("sonarr", "profile_group"), 1),
        (("sonarr", "size_table"), 2),
        (("sonarr", "naming"), 1),
        (("sonarr", "conflicts"), 1),
        (("shared", "description"), 273),
    ]
    .into_iter()
    .collect();
    assert_eq!(counts, expected);
    // Every stored body is the bytes of its blob id.
    let ids: Vec<String> = rows.iter().filter_map(|row| row.blob.clone()).collect();
    assert_eq!(ids.len(), rows.len(), "every item of the copy has its text");
    for (id, body) in store::bodies(&t.pool, &ids).await.unwrap() {
        assert_eq!(blob::id(body.as_bytes()), id);
    }

    let first = source(&t.pool).await;
    assert_eq!(
        (first.kind.as_str(), first.location.as_str()),
        ("github", "TRaSH-Guides/Guides@master")
    );
    assert_eq!(first.revision.as_deref(), Some(C1));
    assert_eq!(
        first.revised_at.map(|at| at.to_rfc3339()).as_deref(),
        Some("2026-11-26T10:54:57+00:00")
    );
    assert_eq!(first.etag.as_deref(), Some("W/\"one\""));
    assert!(first.license.as_deref().unwrap().starts_with("MIT License"));
    assert!(first.checked_at.is_some() && first.changed_at.is_some());
    assert_eq!(first.last_error, None);
    // The row names the readers that wrote the items and nothing they did not know.
    assert_eq!(
        (first.readers, first.failures, first.unread.as_deref()),
        (Some(guides::READERS), 0, None)
    );
    assert_eq!(
        (first.failed_revision.as_deref(), first.failed_readers),
        (None, None)
    );

    // What was asked: the branch, the listing of its commit, then each file once by that commit.
    let asked = recorded.urls_seen();
    assert_eq!(asked.len(), 906);
    assert_eq!(
        asked[0],
        "https://api.github.com/repos/TRaSH-Guides/Guides/commits/master"
    );
    assert_eq!(
        asked[1],
        format!("https://api.github.com/repos/TRaSH-Guides/Guides/git/trees/{C1}?recursive=1")
    );
    let raw = format!("https://raw.githubusercontent.com/TRaSH-Guides/Guides/{C1}/");
    assert_eq!(asked[2], format!("{raw}metadata.json"));
    let fetched: BTreeSet<&str> = asked[2..]
        .iter()
        .map(|url| url.strip_prefix(raw.as_str()).expect(url))
        .collect();
    let wanted: BTreeSet<&str> = up.files.keys().map(String::as_str).collect();
    assert_eq!(fetched, wanted);
    // Nothing about the installation goes along.
    for call in recorded.calls_sent() {
        assert_eq!(call.method, Method::Get);
        for name in ["authorization", "cookie", "if-none-match"] {
            assert_eq!(header(&call, name), None, "{name} on {}", call.url);
        }
    }

    // One event names the revision and what it brought.
    let events = updates(&t.pool).await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0],
        json!({"source": "trash", "label": "TRaSH Guides", "revision": C1, "previous": null,
               "items": 902, "added": 902, "changed": 0, "removed": 0, "refused": 0})
    );
    // The catalog in memory is that revision.
    let held = deps.guides.current();
    assert_eq!(held.catalog.len(), 902);
    assert_eq!(held.revision.as_deref(), Some(C1));
    assert_eq!(
        held.base.as_deref(),
        Some(format!("https://github.com/TRaSH-Guides/Guides/blob/{C1}/").as_str())
    );
    // The tables a page asks for are computed with the revision.
    assert_eq!(held.tables.formats(App::Radarr).len(), 242);
    assert_eq!(held.tables.summary[1].kinds[0].rows, 235);

    // The same commit again: the stored answer goes along, GitHub answers 304, nothing is
    // written.
    recorded.answer_once(Method::Get, "/commits/master", 304, "", &[]);
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b, no change"
    );
    let sent = recorded.calls_sent();
    assert_eq!(sent.len(), 907);
    assert_eq!(
        header(&sent[906], "if-none-match").as_deref(),
        Some("W/\"one\"")
    );
    let second = source(&t.pool).await;
    assert_eq!(second.changed_at, first.changed_at);
    assert!(second.checked_at >= first.checked_at);
    assert_eq!(updates(&t.pool).await.len(), 1);
    assert_eq!(blobs(&t.pool).await, 904);

    // GitHub answers in full with another ETag for the same commit: one call, the new ETag kept.
    record(&recorded, &up, "W/\"two\"", Some(&[]));
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b, no change"
    );
    assert_eq!(recorded.urls_seen().len(), 908);
    assert_eq!(source(&t.pool).await.etag.as_deref(), Some("W/\"two\""));

    // A new start reads the same catalog from the tables.
    let loaded = guides::load(&t.pool).await.unwrap();
    assert_eq!(loaded.catalog.len(), 902);
    assert_eq!(loaded.base, held.base);
    assert_eq!(loaded.revision, held.revision);
    assert_eq!(loaded.tables, held.tables);
    let keys = |catalog: &singularr_core::guide::catalog::Catalog| -> BTreeSet<String> {
        catalog
            .entries()
            .iter()
            .map(|e| format!("{:?} {:?} {} {:?}", e.app, e.kind, e.key, e.blob))
            .collect()
    };
    assert_eq!(keys(&loaded.catalog), keys(&held.catalog));

    // A process that holds no catalog asks without the stored answer and fetches what is
    // missing alone: nothing.
    let empty = GuideDeps {
        guides: Guides::default(),
        ..deps.clone()
    };
    assert_eq!(
        pass(&empty, &empty.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b: 902 items, 0 added, 0 changed, 0 removed"
    );
    let sent = recorded.calls_sent();
    assert_eq!(sent.len(), 910, "the branch and the listing, no file");
    assert_eq!(header(&sent[908], "if-none-match"), None);
    assert_eq!(empty.guides.current().catalog.len(), 902);
    assert_eq!(updates(&t.pool).await.len(), 1, "nothing changed: no event");
    t.drop_db().await;
}

/// The id of a custom format in its file.
fn trash_id(up: &Upstream, path: &str) -> String {
    let json: Value = serde_json::from_slice(&up.files[path]).unwrap();
    json["trash_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_new_commit_fetches_what_changed_alone() {
    let Some(t) = TestDb::new("guides_next").await else {
        return;
    };
    let recorded = Recorded::new();
    let up = pinned();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    let before = source(&t.pool).await;

    // Three files change, one is new, one is gone.
    let mut next = up.at(C2);
    for path in [AMZN, AMZN_SHOWS, AMZN_TEXT] {
        next.touch(path);
    }
    const NEW: &str = "docs/json/radarr/cf/amzn-again.json";
    let new_id = "0123456789abcdef0123456789abcdef";
    let again = next
        .text(AMZN)
        .replace(&trash_id(&up, AMZN), new_id)
        .replace("\"AMZN\"", "\"AMZN again\"");
    next.put(NEW, again.as_bytes());
    let gone = up
        .files
        .keys()
        .find(|path| path.starts_with("docs/json/radarr/cf/") && !path.contains("amzn"))
        .unwrap()
        .clone();
    let gone_id = trash_id(&up, &gone);
    next.remove(&gone);
    // Only the four files that are new to the catalog answer: a call for any other fails.
    record(
        &recorded,
        &next,
        "W/\"two\"",
        Some(&[AMZN, AMZN_SHOWS, AMZN_TEXT, NEW]),
    );
    let asked_before = recorded.urls_seen().len();
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at c2c2c2c: 902 items, 1 added, 3 changed, 1 removed"
    );
    let asked = recorded.urls_seen();
    assert_eq!(
        asked.len(),
        asked_before + 6,
        "two listing calls, four files"
    );
    let raw = format!("https://raw.githubusercontent.com/TRaSH-Guides/Guides/{C2}/");
    let files: BTreeSet<String> = asked[asked_before + 2..].iter().cloned().collect();
    let expected: BTreeSet<String> = [AMZN, AMZN_SHOWS, AMZN_TEXT, NEW]
        .iter()
        .map(|path| format!("{raw}{path}"))
        .collect();
    assert_eq!(files, expected);

    let events = updates(&t.pool).await;
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1],
        json!({"source": "trash", "label": "TRaSH Guides", "revision": C2, "previous": C1,
               "items": 902, "added": 1, "changed": 3, "removed": 1, "refused": 0})
    );
    let rows = items(&t.pool).await;
    assert_eq!(rows.len(), 902);
    assert!(
        rows.iter()
            .any(|row| row.key == new_id && row.name == "AMZN again")
    );
    // The item that left is gone. Its blob stays.
    assert!(
        !rows
            .iter()
            .any(|row| row.key == gone_id && row.app == "radarr")
    );
    assert_eq!(blobs(&t.pool).await, 908);
    assert_eq!(
        store::missing(&t.pool, &[blob::id(&up.files[&gone])])
            .await
            .unwrap(),
        Vec::<String>::new()
    );
    // An item keeps the revision at which this installation first held its file.
    let of = |revision: &str| rows.iter().filter(|row| row.revision == revision).count();
    assert_eq!((of(C1), of(C2)), (898, 4));
    let after = source(&t.pool).await;
    assert_eq!(after.revision.as_deref(), Some(C2));
    assert_eq!(after.etag.as_deref(), Some("W/\"two\""));
    assert!(after.changed_at > before.changed_at);
    // The catalog in memory moved with the commit.
    let held = deps.guides.current();
    assert!(
        held.catalog
            .get(Some(App::Radarr), Kind::CustomFormat, new_id)
            .is_some()
    );
    assert!(
        held.catalog
            .get(Some(App::Radarr), Kind::CustomFormat, &gone_id)
            .is_none()
    );
    assert!(
        held.base
            .as_deref()
            .unwrap()
            .ends_with(&format!("/blob/{C2}/"))
    );

    // A commit that changes no file the catalog reads moves the revision and is no event.
    let mut quiet = next.at(C3);
    quiet.put("README.md", b"changed\n");
    record(&recorded, &quiet, "W/\"three\"", Some(&[]));
    let asked_before = recorded.urls_seen().len();
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at c3c3c3c: 902 items, 0 added, 0 changed, 0 removed"
    );
    assert_eq!(recorded.urls_seen().len(), asked_before + 2);
    assert_eq!(updates(&t.pool).await.len(), 2);
    let quiet_source = source(&t.pool).await;
    assert_eq!(quiet_source.revision.as_deref(), Some(C3));
    assert_eq!(quiet_source.changed_at, after.changed_at);
    assert_eq!(blobs(&t.pool).await, 908);
    t.drop_db().await;
}

#[tokio::test]
async fn a_pass_that_fails_midway_keeps_the_old_catalog_and_the_next_fetches_the_rest() {
    let Some(t) = TestDb::new("guides_midway").await else {
        return;
    };
    let recorded = Recorded::new();
    let up = pinned();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    let rows_before = items(&t.pool).await;

    let mut next = up.at(C2);
    for path in [AMZN, AMZN_SHOWS, AMZN_TEXT] {
        next.touch(path);
    }
    record(&recorded, &next, "W/\"two\"", Some(&[AMZN, AMZN_SHOWS]));
    recorded.answer(Method::Get, &format!("/{C2}/{AMZN_TEXT}"), 500, "no");
    // The third file fails. Its call is held until the two others are stored: a file is
    // stored as it arrives, before the pass knows how it ends. A pass that kept its files to
    // store them at its end would leave this call waiting.
    let watched = Watched::over(&recorded);
    let pool = t.pool.clone();
    watched.before(
        &format!("/{C2}/{AMZN_TEXT}"),
        Arc::new(move || {
            let pool = pool.clone();
            Box::pin(async move {
                for _ in 0..400 {
                    if store::blob_count(&pool).await.unwrap() >= 906 {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
        }),
    );
    let slow = GuideDeps {
        guides: deps.guides.clone(),
        ..deps_on(&t.pool, watched.clone(), &[], Limits::DEFAULT)
    };
    let failure = pass(&slow, &slow.journal).await.unwrap_err();
    assert_eq!(
        failure.error,
        format!("GitHub answered 500 for {AMZN_TEXT} at c2c2c2c")
    );
    // A failure of the way there is no failure of the commit's own files: nothing is
    // remembered about the commit. The next run comes in an hour.
    assert_eq!(
        (failure.commit.as_deref(), failure.again),
        (None, Some(Duration::from_secs(3600)))
    );
    // The catalog is where it was: the rows, the revision, the answer about the branch, the
    // catalog in memory. The failure is on the source's row.
    assert_eq!(items(&t.pool).await, rows_before);
    let failed = source(&t.pool).await;
    assert_eq!(failed.revision.as_deref(), Some(C1));
    assert_eq!(failed.etag.as_deref(), Some("W/\"one\""));
    assert_eq!(failed.last_error.as_deref(), Some(failure.error.as_str()));
    assert_eq!((failed.failures, failed.failed_revision), (1, None));
    assert!(
        deps.guides
            .current()
            .base
            .as_deref()
            .unwrap()
            .ends_with(&format!("/blob/{C1}/"))
    );
    assert_eq!(updates(&t.pool).await.len(), 1);
    // The two files that arrived are stored.
    assert_eq!(blobs(&t.pool).await, 906);

    // The file answers now. The next pass fetches what is missing alone: that one file.
    recorded.answer_bytes(
        Method::Get,
        &format!("/{C2}/{AMZN_TEXT}"),
        200,
        &next.files[AMZN_TEXT],
    );
    let asked_before = recorded.urls_seen().len();
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at c2c2c2c: 902 items, 0 added, 3 changed, 0 removed"
    );
    assert_eq!(recorded.urls_seen().len() - asked_before, 3);
    assert_eq!(blobs(&t.pool).await, 907);
    let mended = source(&t.pool).await;
    assert_eq!(
        (
            mended.revision.as_deref(),
            mended.last_error,
            mended.failures
        ),
        (Some(C2), None, 0)
    );
    t.drop_db().await;
}

/// The files are fetched four at once: four calls are in flight together and never a fifth.
#[tokio::test]
async fn the_files_are_fetched_four_at_once() {
    let Some(t) = TestDb::new("guides_four").await else {
        return;
    };
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    let watched = Watched::over(&recorded);
    let deps = deps_on(&t.pool, watched.clone(), &[], Limits::DEFAULT);
    pass(&deps, &deps.journal).await.unwrap();
    assert_eq!(recorded.urls_seen().len(), 906);
    assert_eq!(watched.most(), 4);
    t.drop_db().await;
}

#[tokio::test]
async fn two_files_with_one_key_fail_the_pass() {
    let Some(t) = TestDb::new("guides_twice").await else {
        return;
    };
    let recorded = Recorded::new();
    let up = pinned();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    let rows_before = items(&t.pool).await;

    // A second file of the same app and kind that carries the id of another.
    let mut next = up.at(C2);
    const COPY: &str = "docs/json/radarr/cf/zz-copy.json";
    let copy = next.text(AMZN).replace("\"AMZN\"", "\"AMZN copy\"");
    next.put(COPY, copy.as_bytes());
    record(&recorded, &next, "W/\"two\"", None);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(
        failure.error,
        format!(
            "two files carry the key {}: {AMZN} and {COPY}",
            trash_id(&up, AMZN)
        )
    );
    assert_eq!(items(&t.pool).await, rows_before);
    let failed = source(&t.pool).await;
    assert_eq!(failed.revision.as_deref(), Some(C1));
    assert_eq!(failed.last_error.as_deref(), Some(failure.error.as_str()));
    assert_eq!(deps.guides.current().catalog.len(), 902);
    assert_eq!(updates(&t.pool).await.len(), 1);
    // The failure is in the commit's own files: the commit is remembered. The next run comes
    // in an hour.
    assert_eq!(
        (failure.commit.as_deref(), failure.again),
        (Some(C2), Some(Duration::from_secs(3600)))
    );
    assert_eq!(
        (
            failed.failures,
            failed.failed_revision.as_deref(),
            failed.failed_readers
        ),
        (1, Some(C2), Some(guides::READERS))
    );
    // While the branch stays at that commit a pass asks where the branch is and stops: one
    // call, the same words, the next run a day away.
    let asked = recorded.urls_seen().len();
    let again = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(recorded.urls_seen().len(), asked + 1);
    assert_eq!(
        (again.error.as_str(), again.again, again.commit.as_deref()),
        (
            failure.error.as_str(),
            Some(Duration::from_secs(86_400)),
            Some(C2)
        )
    );
    let stopped = source(&t.pool).await;
    assert_eq!(
        (stopped.failures, stopped.failed_revision.as_deref()),
        (2, Some(C2))
    );
    assert_eq!(
        header(&recorded.calls_sent()[asked], "if-none-match").as_deref(),
        Some("W/\"one\"")
    );
    // Readers of another version try the commit again: it may read for them.
    sqlx::query("UPDATE guide_sources SET failed_readers = failed_readers - 1")
        .execute(&t.pool)
        .await
        .unwrap();
    let asked = recorded.urls_seen().len();
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap_err().error,
        failure.error
    );
    assert_eq!(
        recorded.urls_seen().len(),
        asked + 2,
        "the branch and the listing"
    );
    // The same id in the other manager's folder is another item: no clash.
    let mut fine = up.at(C3);
    fine.put(
        "docs/json/sonarr/cf/zz-copy.json",
        fine.text(AMZN)
            .replace("\"AMZN\"", "\"AMZN for shows\"")
            .as_bytes(),
    );
    // The Sonarr folder holds its own AMZN under another id: the Radarr one's id is free there.
    assert_ne!(trash_id(&up, AMZN), trash_id(&up, AMZN_SHOWS));
    record(&recorded, &fine, "W/\"three\"", None);
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at c3c3c3c: 903 items, 1 added, 0 changed, 0 removed"
    );
    // A pass that reads forgets the failures before it.
    let mended = source(&t.pool).await;
    assert_eq!(
        (
            mended.failures,
            mended.failed_revision,
            mended.failed_readers,
            mended.last_error
        ),
        (0, None, None, None)
    );
    t.drop_db().await;
}

#[tokio::test]
async fn a_listing_over_a_limit_or_outside_the_layout_fails_before_the_files_are_fetched() {
    let Some(t) = TestDb::new("guides_limits").await else {
        return;
    };
    let up = pinned();
    // The pass over this upstream with these limits: its failure and the files it asked for.
    let failed = |up: Upstream, limits: Limits| {
        let pool = t.pool.clone();
        async move {
            // One commit is tried under several limits: nothing of the try before is
            // remembered.
            forget(&pool).await;
            let recorded = Recorded::new();
            record(&recorded, &up, "W/\"one\"", None);
            let deps = deps_with(&pool, &recorded, &[], limits);
            let failure = pass(&deps, &deps.journal).await.unwrap_err();
            assert_eq!(failure.commit.as_deref(), Some(C1), "{}", failure.error);
            let files: Vec<String> = recorded
                .urls_seen()
                .into_iter()
                .filter(|url| url.starts_with("https://raw.githubusercontent.com/"))
                .collect();
            assert!(deps.guides.current().catalog.is_empty());
            (failure.error, files)
        }
    };
    let only_metadata = |files: &[String]| {
        files.iter().all(|url| url.ends_with("/metadata.json")) && files.len() <= 1
    };

    let (error, files) = failed(
        up.clone(),
        Limits {
            files: 300,
            ..Limits::DEFAULT
        },
    )
    .await;
    assert_eq!(error, "904 files to read, the limit is 300");
    assert!(only_metadata(&files), "{files:?}");
    assert_eq!(
        source(&t.pool).await.last_error.as_deref(),
        Some("904 files to read, the limit is 300")
    );

    let (error, files) = failed(
        up.clone(),
        Limits {
            total_bytes: 1_000_000,
            ..Limits::DEFAULT
        },
    )
    .await;
    assert_eq!(
        error,
        "the files to read have 1319896 bytes in all, the limit is 1000000"
    );
    assert!(only_metadata(&files), "{files:?}");

    // `metadata.json` has a limit of its own. Its entry in the listing is checked first: no
    // file at all is fetched for an entry over the limit.
    let (error, files) = failed(
        up.clone(),
        Limits {
            metadata_bytes: 900,
            ..Limits::DEFAULT
        },
    )
    .await;
    assert_eq!(error, "metadata.json has 922 bytes, the limit is 900");
    assert!(files.is_empty(), "{files:?}");

    // A `metadata.json` that would empty the catalog: no path at all, a folder the listing
    // lacks. Each fails after that one file was read. No other file is fetched.
    let metadata = up.text("metadata.json");
    for (body, said) in [
        (
            r#"{ "json_paths": { "radarr": {}, "sonarr": {} } }"#.to_string(),
            "metadata.json names no path",
        ),
        (
            metadata.replace("docs/json/radarr/naming", "docs/json/radarr/names"),
            "metadata.json names a path that is no .json file and no folder of the listing: docs/json/radarr/names",
        ),
    ] {
        let mut other = up.clone();
        other.put("metadata.json", body.as_bytes());
        let (error, files) = failed(other, Limits::DEFAULT).await;
        assert_eq!(error, said);
        assert!(only_metadata(&files) && files.len() == 1, "{files:?}");
    }

    // A listing GitHub cut short is no listing of the commit.
    let mut cut = up.clone();
    cut.tree["truncated"] = json!(true);
    // A listing that does not read may be a fault of the way there. Nothing is remembered
    // about the commit.
    forget(&t.pool).await;
    let recorded = Recorded::new();
    record(&recorded, &cut, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(
        (failure.error.as_str(), failure.commit.as_deref()),
        (
            "GitHub's listing of 7316a2b does not read: The listing is truncated",
            None
        )
    );
    assert_eq!(recorded.urls_seen().len(), 2);

    // `metadata.json` names a folder outside the layout.
    let mut outside = up.clone();
    outside.put(
        "metadata.json",
        &up.text("metadata.json")
            .replace("docs/json/radarr/naming", "docs/Radarr")
            .into_bytes(),
    );
    let (error, files) = failed(outside, Limits::DEFAULT).await;
    assert_eq!(
        error,
        "metadata.json names a path outside docs/json: docs/Radarr"
    );
    assert!(only_metadata(&files), "{files:?}");

    // Whatever failed, no item was written and the source is at no revision.
    assert!(items(&t.pool).await.is_empty());
    assert_eq!(source(&t.pool).await.revision, None);
    assert!(updates(&t.pool).await.is_empty());
    t.drop_db().await;
}

#[tokio::test]
async fn a_file_is_checked_against_the_listing_and_read_as_text() {
    let Some(t) = TestDb::new("guides_bytes").await else {
        return;
    };
    let up = pinned();

    // Bytes that are not the ones the listing names: the pass fails. The files before it stay.
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    recorded.answer_bytes(Method::Get, &format!("/{C1}/{AMZN}"), 200, b"{}\n");
    let deps = guide_deps(&t.pool, &recorded);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(
        failure.error,
        format!("{AMZN} is not the file the listing names: its git blob id differs")
    );
    assert!(items(&t.pool).await.is_empty());
    assert_eq!(
        store::missing(&t.pool, &[blob::id(b"{}\n")]).await.unwrap(),
        [blob::id(b"{}\n")],
        "the wrong bytes are not stored"
    );

    // A catalog file that is no UTF-8 text is one item with that reason. Nothing of it is
    // stored. Every other file reads.
    let mut binary = up.clone();
    binary.put(AMZN, &[0xff, 0xfe, 0x00, 0x7b]);
    let recorded = Recorded::new();
    record(&recorded, &binary, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b: 902 items, 1 refused"
    );
    let rows = items(&t.pool).await;
    let refused = rows.iter().find(|row| row.path == AMZN).unwrap();
    assert_eq!(
        (
            refused.key.as_str(),
            refused.name.as_str(),
            refused.blob.as_deref(),
            refused.problem.as_deref()
        ),
        (
            path_key(AMZN).as_str(),
            "amzn",
            None,
            Some("Not UTF-8 text")
        )
    );
    assert_eq!(rows.iter().filter(|row| row.blob.is_none()).count(), 1);
    assert_eq!(blobs(&t.pool).await, 903);
    // A new start holds the same item by its row.
    let loaded = guides::load(&t.pool).await.unwrap();
    let entry = loaded
        .catalog
        .get(Some(App::Radarr), Kind::CustomFormat, &path_key(AMZN))
        .expect("the refused file is an item");
    assert_eq!(
        (entry.problem(), entry.blob.as_deref()),
        (Some("Not UTF-8 text"), None)
    );
    t.drop_db().await;
}

/// One bad file hides no other and fails no pass: a description that is no text, a file that
/// is no JSON, a name that holds a NUL, a file name outside the alphabet, an ending in other
/// letters, two names that share their first 200 letters. Each is one item with its reason,
/// under a key of its own.
#[tokio::test]
async fn one_bad_file_is_one_refused_item_and_the_pass_goes_on() {
    let Some(t) = TestDb::new("guides_bad_files").await else {
        return;
    };
    let up = pinned();
    let mut odd = up.clone();
    odd.put(AMZN_TEXT, &[0xff, 0xfe, 0x00]);
    odd.put(AMZN_SHOWS, b"{ nope");
    // A name with a NUL and a right-to-left override, as JSON writes them. PostgreSQL holds no
    // NUL in a text: the name must never reach a row.
    let named = up
        .text(AMZN)
        .replace("\"name\": \"AMZN\"", "\"name\": \"AM\\u0000ZN\\u202e\"");
    assert_ne!(named, up.text(AMZN));
    odd.put(AMZN, named.as_bytes());
    let spaced = "docs/json/radarr/cf/x265 (HD) copy.json";
    let shouted = "docs/json/radarr/cf/AMZN.JSON";
    let long_one = format!("docs/json/radarr/cf/{}1.json", "x".repeat(200));
    let long_two = format!("docs/json/radarr/cf/{}2.json", "x".repeat(200));
    for path in [spaced, shouted, long_one.as_str(), long_two.as_str()] {
        odd.put(path, b"{}");
    }
    let recorded = Recorded::new();
    record(&recorded, &odd, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b: 906 items, 7 refused"
    );
    // A file whose name is not read is never asked for.
    assert!(
        !recorded
            .urls_seen()
            .iter()
            .any(|url| url.contains("copy.json") || url.ends_with(".JSON") || url.contains("xxxx")),
        "an unread file was fetched"
    );
    let rows = items(&t.pool).await;
    let of = |path: &str| {
        let row = rows.iter().find(|row| row.path == path).unwrap();
        (
            row.key.clone(),
            row.name.clone(),
            row.blob.is_some(),
            row.problem.clone().unwrap_or_default(),
        )
    };
    let it = |key: &str, name: &str, held: bool, problem: &str| {
        (key.to_string(), name.to_string(), held, problem.to_string())
    };
    let unnamed = "File name not read: 1 to 128 letters, digits, dots, hyphens and underscores";
    assert_eq!(
        of(AMZN_TEXT),
        it(&path_key(AMZN_TEXT), "amzn", false, "Not UTF-8 text")
    );
    assert_eq!(
        of(AMZN_SHOWS),
        it(
            &path_key(AMZN_SHOWS),
            "amzn",
            true,
            "Not JSON: line 1 column 3"
        )
    );
    assert_eq!(
        of(AMZN),
        it(
            &trash_id(&up, AMZN),
            "amzn",
            true,
            "Control character: name"
        )
    );
    assert_eq!(
        of(spaced),
        it(&path_key(spaced), "x265 (HD) copy.json", false, unnamed)
    );
    assert_eq!(
        of(shouted),
        it(
            &path_key(shouted),
            "AMZN.JSON",
            false,
            "File ending not .json"
        )
    );
    // Two names that differ after their first 200 letters are two items: each has its key
    // and its whole path. The name of each is cut for showing.
    assert_eq!(
        of(&long_one),
        it(&path_key(&long_one), &"x".repeat(200), false, unnamed)
    );
    assert_eq!(
        of(&long_two),
        it(&path_key(&long_two), &"x".repeat(200), false, unnamed)
    );
    assert_ne!(path_key(&long_one), path_key(&long_two));
    assert_eq!(rows.iter().filter(|row| row.problem.is_some()).count(), 7);
    for row in &rows {
        // No row holds a control character: a page shows each as it is.
        for text in [&row.key, &row.name, &row.path] {
            assert!(
                !text.chars().any(singularr_core::guide::is_control),
                "{}",
                row.path
            );
        }
        // No key is a path: each is one plain segment of an address.
        assert!(
            singularr_core::guide::is_catalog_key(&row.key),
            "{}: {}",
            row.path,
            row.key
        );
    }
    assert_eq!(updates(&t.pool).await[0]["refused"], 7);
    // The catalog in memory and the one a new start reads agree on the seven.
    let refused = |catalog: &singularr_core::guide::catalog::Catalog| -> BTreeSet<String> {
        catalog
            .entries()
            .iter()
            .filter_map(|e| e.problem().map(|p| format!("{} {} {p}", e.path, e.key)))
            .collect()
    };
    let loaded = guides::load(&t.pool).await.unwrap();
    assert_eq!(refused(&loaded.catalog).len(), 7);
    assert_eq!(
        refused(&loaded.catalog),
        refused(&deps.guides.current().catalog)
    );
    // The page lists a file whose name was not read and opens it by its key: a plain
    // segment of the address, nothing to encode. Its row and its item show the whole path.
    let routes = app(&t.pool, &deps.journal, &deps.guides);
    let listed = owner_get(
        &routes,
        "/api/v1/guides/items?app=radarr&kind=custom_format",
    )
    .await;
    for (path, name, reason, detail) in [
        (
            spaced,
            "x265 (HD) copy.json",
            "File name not read",
            Some("1 to 128 letters, digits, dots, hyphens and underscores"),
        ),
        (shouted, "AMZN.JSON", "File ending not .json", None),
        (
            long_two.as_str(),
            "x".repeat(200).as_str(),
            "File name not read",
            Some("1 to 128 letters, digits, dots, hyphens and underscores"),
        ),
    ] {
        let key = path_key(path);
        let row = listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["key"] == key.as_str())
            .unwrap_or_else(|| panic!("{path} is no row"));
        assert_eq!(
            (
                &row["name"],
                &row["path"],
                &row["status"],
                &row["problem"],
                &row["problemDetail"]
            ),
            (
                &json!(name),
                &json!(path),
                &json!("refused"),
                &json!(reason),
                &json!(detail)
            )
        );
        assert!(!key.contains('/') && !key.contains('%'), "{key}");
        let item = owner_get(
            &routes,
            &format!("/api/v1/guides/items/radarr/custom_format/{key}"),
        )
        .await;
        assert_eq!(
            (
                &item["key"],
                &item["name"],
                &item["path"],
                &item["blob"],
                &item["status"],
                &item["problem"]
            ),
            (
                &json!(key),
                &json!(name),
                &json!(path),
                &Value::Null,
                &json!("refused"),
                &json!(reason)
            )
        );
        // The link to the file is built from the whole path, each segment encoded.
        let link = format!(
            "https://github.com/TRaSH-Guides/Guides/blob/{C1}/{}",
            path.replace(' ', "%20")
                .replace('(', "%28")
                .replace(')', "%29")
        );
        assert_eq!(
            item["links"],
            json!([{"kind": "source", "open": true, "url": link}])
        );
    }
    // The path itself opens nothing: it is no key.
    let (status, _) = call(
        &routes,
        "GET",
        "/api/v1/guides/items/radarr/custom_format/docs%2Fjson%2Fradarr%2Fcf%2FAMZN.JSON",
        &[OWNER],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    t.drop_db().await;
}

/// A file over the limit of one file fails no pass: it is one refused item that is never
/// fetched.
#[tokio::test]
async fn a_file_over_the_limit_of_one_file_is_one_refused_item() {
    let Some(t) = TestDb::new("guides_large").await else {
        return;
    };
    let up = pinned();
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = deps_with(
        &t.pool,
        &recorded,
        &[],
        Limits {
            file_bytes: 20_000,
            ..Limits::DEFAULT
        },
    );
    let large: Vec<&String> = up
        .files
        .iter()
        .filter(|(path, bytes)| {
            bytes.len() > 20_000 && !["metadata.json", "LICENSE"].contains(&path.as_str())
        })
        .map(|(path, _)| path)
        .collect();
    assert!(!large.is_empty());
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        format!(
            "TRaSH Guides at 7316a2b: 902 items, {} refused",
            large.len()
        )
    );
    let asked = recorded.urls_seen();
    for path in &large {
        assert!(
            !asked.iter().any(|url| url.ends_with(path.as_str())),
            "{path}"
        );
    }
    let rows = items(&t.pool).await;
    let refused: Vec<&store::ItemRow> = rows.iter().filter(|row| row.problem.is_some()).collect();
    assert_eq!(refused.len(), large.len());
    for row in refused {
        assert!(
            row.problem.as_deref().unwrap().starts_with("Too large: "),
            "{:?}",
            row.problem
        );
        assert!(
            row.problem
                .as_deref()
                .unwrap()
                .ends_with(", the limit is 20000")
        );
        assert_eq!(row.blob, None);
        assert_eq!(row.key, path_key(&row.path));
    }
    assert_eq!(blobs(&t.pool).await, 904 - large.len() as i64);
    t.drop_db().await;
}

/// A listing that gives no item that reads replaces no catalog: a guide that moved its files
/// would look that way.
#[tokio::test]
async fn a_listing_that_gives_no_item_replaces_no_catalog() {
    let Some(t) = TestDb::new("guides_no_items").await else {
        return;
    };
    let up = pinned();
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    assert_eq!(items(&t.pool).await.len(), 902);

    // The next commit keeps `metadata.json` and its folders. Every file of an item is one that
    // does not read. The descriptions read as before.
    let mut emptied = up.at(C2);
    let paths: Vec<String> = emptied
        .files
        .keys()
        .filter(|path| path.starts_with("docs/json/"))
        .cloned()
        .collect();
    for path in &paths {
        emptied.put(path, b"{ nope");
    }
    record(&recorded, &emptied, "W/\"two\"", None);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(
        failure.error,
        "TRaSH Guides at c2c2c2c gives no item that reads: the catalog stays"
    );
    let rows = items(&t.pool).await;
    assert_eq!(rows.len(), 902);
    assert!(
        rows.iter()
            .all(|row| row.revision == C1 && row.problem.is_none())
    );
    let row = source(&t.pool).await;
    assert_eq!(row.revision.as_deref(), Some(C1));
    assert_eq!(row.last_error.as_deref(), Some(failure.error.as_str()));
    assert_eq!(deps.guides.current().catalog.problems(), 0);
    assert_eq!(updates(&t.pool).await.len(), 1);
    t.drop_db().await;
}

#[tokio::test]
async fn a_source_that_does_not_answer_fails_the_run_and_off_asks_nothing() {
    let Some(t) = TestDb::new("guides_off").await else {
        return;
    };
    // No answer at all, then an answer that is no 2xx: the run fails in words. The source's
    // row keeps them. Nothing else is asked.
    let recorded = Recorded::new();
    recorded.fail(
        Method::Get,
        "/commits/master",
        singularr::core::outbound::UNREACHABLE,
    );
    let none = guide_deps(&t.pool, &recorded);
    let failure = pass(&none, &none.journal).await.unwrap_err();
    assert!(
        failure.error.contains("did not answer"),
        "{}",
        failure.error
    );
    assert_eq!(
        (failure.again, failure.commit.as_deref()),
        (Some(Duration::from_secs(3600)), None),
        "the job asks for the next run in an hour"
    );
    let row = source(&t.pool).await;
    assert_eq!(row.last_error.as_deref(), Some(failure.error.as_str()));
    assert_eq!(
        (row.revision, row.checked_at, row.failures),
        (None, None, 1)
    );
    // A source that stays away is asked less and less often: an hour, then twice the wait
    // each time, a day at most.
    let mut waits = Vec::new();
    for _ in 0..6 {
        let failure = pass(&none, &none.journal).await.unwrap_err();
        waits.push(failure.again.unwrap().as_secs() / 3600);
    }
    assert_eq!(waits, [2, 4, 8, 16, 24, 24]);
    assert_eq!(source(&t.pool).await.failures, 7);
    assert!(
        recorded
            .urls_seen()
            .iter()
            .all(|url| url.ends_with("/commits/master"))
    );

    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "/commits/master",
        404,
        "{\"message\":\"Not Found\"}",
    );
    let gone = guide_deps(&t.pool, &recorded);
    assert_eq!(
        pass(&gone, &gone.journal).await.unwrap_err().error,
        "GitHub has no repository TRaSH-Guides/Guides"
    );
    assert_eq!(recorded.urls_seen().len(), 1);

    // Off by the environment, off by the setting, the sync off: the run ends in two words and
    // nothing is asked.
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    for (extra, said) in [
        ([("SINGULARR_GUIDES_DOWNLOAD", "off")], "Download off"),
        ([("SINGULARR_SYNC_ENABLED", "false")], "Sync off"),
    ] {
        let off = deps_with(&t.pool, &recorded, &extra, Limits::DEFAULT);
        assert_eq!(pass(&off, &off.journal).await.unwrap(), said);
    }
    let saved = guide_deps(&t.pool, &recorded);
    saved.settings.remember(
        singularr_platform::settings::INSTANCE,
        guides::DOWNLOAD,
        json!(false),
    );
    assert_eq!(guides::reads(&saved.settings), Reads::Off);
    assert_eq!(pass(&saved, &saved.journal).await.unwrap(), "Download off");
    assert!(recorded.urls_seen().is_empty());
    assert!(items(&t.pool).await.is_empty());
    t.drop_db().await;
}

/// One answer to "does this instance download": the configuration's. A repository, a branch
/// or a folder that does not hold turns the catalog off for the pass, the routes and the
/// allowlist alike. No row is written for a place the operator did not name.
#[tokio::test]
async fn a_setting_of_the_place_that_does_not_hold_turns_the_catalog_off_everywhere() {
    let Some(t) = TestDb::new("guides_bad_place").await else {
        return;
    };
    let here: &'static str = Box::leak(copy().to_string_lossy().into_owned().into_boxed_str());
    for extra in [
        [(
            "SINGULARR_GUIDES_REPOSITORY",
            "https://github.com/me/Guides",
        )],
        [("SINGULARR_GUIDES_BRANCH", "feature/x")],
        [("SINGULARR_GUIDES_PATH", "guides")],
        [("SINGULARR_GUIDES_PATH", "/singularr-no-such-folder")],
    ] {
        let recorded = Recorded::new();
        record(&recorded, &pinned(), "W/\"one\"", None);
        let deps = deps_with(&t.pool, &recorded, &extra, Limits::DEFAULT);
        assert!(deps.settings.config().guides.off, "{extra:?}");
        assert_eq!(guides::reads(&deps.settings), Reads::Off, "{extra:?}");
        // The pass ends in two words. Nothing is asked. No row is written.
        assert_eq!(
            pass(&deps, &deps.journal).await.unwrap(),
            "Download off",
            "{extra:?}"
        );
        assert!(recorded.urls_seen().is_empty(), "{extra:?}");
        assert_eq!(store::source(&t.pool, guides::SOURCE).await.unwrap(), None);
        // The allowlist lists no host of the guide.
        assert!(
            !allowlist(deps.settings.config())
                .unwrap()
                .hosts()
                .any(|(host, _)| host.contains("github")),
            "{extra:?}"
        );
        // The routes say the same: nothing is fetched, nobody can ask for a pass, no place
        // is named.
        let routes = app_with(&t.pool, &deps.journal, &deps.guides, &extra);
        let answer = owner_get(&routes, "/api/v1/guides").await;
        assert_eq!(
            (&answer["download"], &answer["canCheck"], &answer["sources"]),
            (&json!(false), &json!(false), &json!([])),
            "{extra:?}"
        );
    }
    // The switch of the environment alone: off. The place is still named.
    let recorded = Recorded::new();
    let deps = deps_with(
        &t.pool,
        &recorded,
        &[("SINGULARR_GUIDES_DOWNLOAD", "off")],
        Limits::DEFAULT,
    );
    assert!(!deps.settings.config().guides.off);
    let routes = app_with(
        &t.pool,
        &deps.journal,
        &deps.guides,
        &[("SINGULARR_GUIDES_DOWNLOAD", "off")],
    );
    let answer = owner_get(&routes, "/api/v1/guides").await;
    assert_eq!(answer["download"], false);
    assert_eq!(
        answer["sources"][0]["location"],
        "TRaSH-Guides/Guides@master"
    );
    // A folder that holds is read, whatever the switch says.
    let deps = deps_with(
        &t.pool,
        &recorded,
        &[
            ("SINGULARR_GUIDES_PATH", here),
            ("SINGULARR_GUIDES_DOWNLOAD", "off"),
        ],
        Limits::DEFAULT,
    );
    assert_eq!(guides::reads(&deps.settings), Reads::Folder(here));
    assert!(guides::reads(&deps.settings).fetches());
    t.drop_db().await;
}

// The pass over a folder ---------------------------------------------------------------------------

#[tokio::test]
async fn a_folder_gives_the_catalog_github_gives() {
    let Some(t) = TestDb::new("guides_folder").await else {
        return;
    };
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    let online = guide_deps(&t.pool, &recorded);
    pass(&online, &online.journal).await.unwrap();
    let from_github = items(&t.pool).await;
    let asked = recorded.urls_seen().len();

    // The same installation with the folder named: the pinned copy as it lies on disk. The
    // download is off and the sync is off: a folder is read all the same. Nothing is sent.
    let folder: &'static str = Box::leak(copy().to_string_lossy().into_owned().into_boxed_str());
    let offline = deps_with(
        &t.pool,
        &recorded,
        &[
            ("SINGULARR_GUIDES_PATH", folder),
            ("SINGULARR_GUIDES_DOWNLOAD", "off"),
            ("SINGULARR_SYNC_ENABLED", "false"),
        ],
        Limits::DEFAULT,
    );
    let line = pass(&offline, &offline.journal).await.unwrap();
    assert!(
        line.ends_with(": 902 items, 0 added, 0 changed, 0 removed"),
        "{line}"
    );
    assert_eq!(recorded.urls_seen().len(), asked, "a folder asks nobody");
    // Identical files give identical rows whichever way they came.
    assert_eq!(items(&t.pool).await, from_github);
    assert_eq!(blobs(&t.pool).await, 904);
    let row = source(&t.pool).await;
    assert_eq!(
        (row.kind.as_str(), row.location.as_str()),
        ("folder", folder)
    );
    let revision = row.revision.clone().unwrap();
    assert_eq!(revision.len(), 64, "the SHA-256 of the folder's listing");
    assert_eq!((row.etag, row.revised_at), (None, None));
    assert!(row.license.unwrap().starts_with("MIT License"));
    let held = offline.guides.current();
    assert_eq!((held.catalog.len(), held.base.clone()), (902, None));
    assert_eq!(updates(&t.pool).await.len(), 1, "no item changed: no event");

    // The same folder again: nothing to write.
    assert_eq!(
        pass(&offline, &offline.journal).await.unwrap(),
        format!("TRaSH Guides at {}, no change", &revision[..7])
    );
    // No guide host is on the allowlist of an installation that names a folder.
    assert!(
        !allowlist(offline.settings.config())
            .unwrap()
            .hosts()
            .any(|(host, _)| host.contains("github"))
    );
    t.drop_db().await;
}

// The job ------------------------------------------------------------------------------------------

/// The runtime's waits, short enough for a test.
fn quick() -> Timing {
    Timing {
        tick: Duration::from_millis(100),
        poll: Duration::from_millis(200),
        reap: Duration::from_millis(200),
        lease: Duration::from_secs(30),
        grace: Duration::from_secs(1),
    }
}

/// The catalog's schedule as a start writes it. Its first run of its own is an hour away: a
/// test asks for each run.
fn schedule(deps: &GuideDeps) -> Schedule {
    let mut schedule = runtime_jobs::schedules(deps.settings.config(), &deps.settings, None)
        .into_iter()
        .find(|s| s.kind == guides::KIND)
        .expect("the catalog has a schedule in every configuration");
    assert_eq!(schedule.first, Duration::from_secs(90));
    schedule.first = Duration::from_secs(3600);
    schedule
}

#[tokio::test]
async fn the_job_runs_a_pass_and_a_failed_run_comes_again_in_an_hour() {
    let Some(t) = TestDb::new("guides_job").await else {
        return;
    };
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    let planned = schedule(&deps);
    assert_eq!(
        (planned.key.as_str(), planned.queue.as_str(), planned.every),
        ("singularr:guides", "default", Duration::from_secs(86_400))
    );
    assert!(!planned.on_start && planned.integration.is_none());
    Runtime::reconcile(&t.pool, std::slice::from_ref(&planned))
        .await
        .unwrap();
    let own = PgPoolOptions::new()
        .max_connections(6)
        .connect_lazy_with(t.pool.connect_options().as_ref().clone());
    let running = Runtime::new(own, quick())
        .handle(guides::KIND, Arc::new(GuidesJob(deps.clone())))
        .workers("default", 1)
        .start();

    let ended = runtime::run_and_wait(&t.pool, guides::JOB, json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(ended.ok(), "{ended:?}");
    assert_eq!(
        ended.detail.as_deref(),
        Some("TRaSH Guides at 7316a2b: 902 items")
    );
    assert_eq!(items(&t.pool).await.len(), 902);
    assert_eq!(deps.guides.current().catalog.len(), 902);

    // GitHub stops answering: the run fails, the catalog stays, the next run is an hour away.
    recorded.answer(Method::Get, "/commits/master", 500, "no");
    let ended = runtime::run_and_wait(&t.pool, guides::JOB, json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(!ended.ok(), "{ended:?}");
    assert_eq!(
        ended.error.as_deref(),
        Some("GitHub answered 500 for TRaSH-Guides/Guides")
    );
    let next_in: f64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM next_run_at - last_run_at)::float8 FROM job_schedules
         WHERE key = $1",
    )
    .bind(guides::JOB)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert!((3590.0..=3610.0).contains(&next_in), "{next_in}");
    assert_eq!(items(&t.pool).await.len(), 902);
    assert_eq!(
        source(&t.pool).await.last_error.as_deref(),
        Some("GitHub answered 500 for TRaSH-Guides/Guides")
    );
    running.stop().await;
    t.drop_db().await;
}

/// A lease that is lost: the transaction it fences does not commit.
struct Lost;

#[async_trait]
impl Fence for Lost {
    async fn check(&self, _conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        Err(sqlx::Error::InvalidArgument(LeaseError::Lost.to_string()))
    }
}

#[tokio::test]
async fn a_run_whose_lease_is_lost_writes_no_catalog() {
    let Some(t) = TestDb::new("guides_lease").await else {
        return;
    };
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    let fenced = deps.journal.fenced(Arc::new(Lost));
    let failure = pass(&deps, &fenced).await.unwrap_err();
    assert_eq!(
        failure.error,
        "the run's lease is lost: nothing was written"
    );
    // The files it fetched are stored. No item, no revision, no event, nothing in memory.
    assert_eq!(blobs(&t.pool).await, 904);
    assert!(items(&t.pool).await.is_empty());
    assert_eq!(source(&t.pool).await.revision, None);
    assert!(updates(&t.pool).await.is_empty());
    assert!(deps.guides.current().catalog.is_empty());
    // Its failure is not written either: a run that lost its lease says nothing over the run
    // that took the job after it.
    let row = source(&t.pool).await;
    assert_eq!((row.last_error, row.failures), (None, 0));
    assert_eq!(failure.again, None);
    // The run that holds its lease writes the catalog and fetches nothing again.
    let asked = recorded.urls_seen().len();
    pass(&deps, &deps.journal).await.unwrap();
    assert_eq!(recorded.urls_seen().len(), asked + 2);
    assert_eq!(items(&t.pool).await.len(), 902);
    t.drop_db().await;
}

// What ends a pass early ---------------------------------------------------------------------------

/// The download turned off ends a running pass before its next file. Nothing is written but
/// the files that arrived. The pass after the switch is on again fetches the rest.
#[tokio::test]
async fn the_download_turned_off_ends_a_running_pass_at_its_next_file() {
    let Some(t) = TestDb::new("guides_switch").await else {
        return;
    };
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    let watched = Watched::over(&recorded);
    let deps = deps_on(&t.pool, watched.clone(), &[], Limits::DEFAULT);
    // The owner turns the switch off before one file of the middle is asked for.
    let settings = deps.settings.clone();
    watched.before(
        &format!("/{C1}/{AMZN_SHOWS}"),
        Arc::new(move || {
            settings.remember(
                singularr_platform::settings::INSTANCE,
                guides::DOWNLOAD,
                json!(false),
            );
            Box::pin(async {})
        }),
    );
    assert_eq!(pass(&deps, &deps.journal).await.unwrap(), "Download off");
    let asked = recorded.urls_seen().len();
    assert!(asked > 10 && asked < 906, "{asked}");
    let stored = blobs(&t.pool).await;
    assert!(stored > 0 && stored < 904, "{stored}");
    assert!(items(&t.pool).await.is_empty());
    let row = source(&t.pool).await;
    assert_eq!(
        (row.revision, row.last_error, row.failures),
        (None, None, 0)
    );
    assert!(deps.guides.current().catalog.is_empty());
    // Off, a pass asks nothing.
    assert_eq!(pass(&deps, &deps.journal).await.unwrap(), "Download off");
    assert_eq!(recorded.urls_seen().len(), asked);
    // On again: the branch, the listing and the files that are missing.
    watched.free();
    deps.settings.remember(
        singularr_platform::settings::INSTANCE,
        guides::DOWNLOAD,
        json!(true),
    );
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b: 902 items"
    );
    assert_eq!(blobs(&t.pool).await, 904);
    let again = recorded.urls_seen().len() - asked;
    assert_eq!(again as i64, 2 + 904 - stored);
    t.drop_db().await;
}

/// A stop in the middle of a pass: the run is dropped, nothing is written but the files that
/// arrived. The pass after it fetches the rest.
#[tokio::test]
async fn a_stop_in_the_middle_of_a_pass_writes_nothing() {
    let Some(t) = TestDb::new("guides_stop").await else {
        return;
    };
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    let watched = Watched::over(&recorded);
    let deps = deps_on(&t.pool, watched.clone(), &[], Limits::DEFAULT);
    Runtime::reconcile(&t.pool, &[schedule(&deps)])
        .await
        .unwrap();
    let own = PgPoolOptions::new()
        .max_connections(6)
        .connect_lazy_with(t.pool.connect_options().as_ref().clone());
    let running = Runtime::new(own, quick())
        .handle(guides::KIND, Arc::new(GuidesJob(deps.clone())))
        .workers("default", 1)
        .start();
    // One file of the middle never answers: the pass waits there until the stop.
    let reached = Arc::new(tokio::sync::Notify::new());
    let seen = reached.clone();
    watched.before(
        &format!("/{C1}/{AMZN_SHOWS}"),
        Arc::new(move || {
            let seen = seen.clone();
            Box::pin(async move {
                seen.notify_one();
                futures::future::pending::<()>().await;
            })
        }),
    );
    assert_eq!(
        runtime::run_now(&t.pool, guides::JOB).await.unwrap(),
        runtime::RunNow::Started
    );
    tokio::time::timeout(Duration::from_secs(60), reached.notified())
        .await
        .expect("the pass reached the file");
    running.stop().await;
    let stored = blobs(&t.pool).await;
    assert!(stored > 0 && stored < 904, "{stored}");
    assert!(items(&t.pool).await.is_empty());
    let row = source(&t.pool).await;
    assert_eq!(
        (row.revision, row.last_error, row.failures),
        (None, None, 0)
    );
    assert!(updates(&t.pool).await.is_empty());
    assert!(deps.guides.current().catalog.is_empty());
    // The next pass fetches what is missing and writes the catalog.
    watched.free();
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b: 902 items"
    );
    assert_eq!(blobs(&t.pool).await, 904);
    t.drop_db().await;
}

/// A job whose lease another run took writes nothing: no item, no revision and no failure.
/// The job's own handler is run by the runtime here: the journal it writes through is the one
/// its lease fences.
#[tokio::test]
async fn a_job_whose_lease_is_taken_writes_nothing_not_even_its_failure() {
    let Some(t) = TestDb::new("guides_taken").await else {
        return;
    };
    let recorded = Recorded::new();
    record(&recorded, &pinned(), "W/\"one\"", None);
    let watched = Watched::over(&recorded);
    let deps = deps_on(&t.pool, watched.clone(), &[], Limits::DEFAULT);
    Runtime::reconcile(&t.pool, &[schedule(&deps)])
        .await
        .unwrap();
    let own = PgPoolOptions::new()
        .max_connections(6)
        .connect_lazy_with(t.pool.connect_options().as_ref().clone());
    let running = Runtime::new(own, quick())
        .handle(guides::KIND, Arc::new(GuidesJob(deps.clone())))
        .workers("default", 1)
        .start();
    // The job's row goes to another locker before one file is asked for: this run's lease
    // is lost while it goes on fetching.
    let pool = t.pool.clone();
    watched.before(
        &format!("/{C1}/{AMZN_SHOWS}"),
        Arc::new(move || {
            let pool = pool.clone();
            Box::pin(async move {
                sqlx::query(
                    "UPDATE jobs SET locked_by = 'another run',
                                     locked_until = now() + interval '1 hour'
                     WHERE schedule_key = $1 AND state = 'running'",
                )
                .bind(guides::JOB)
                .execute(&pool)
                .await
                .unwrap();
            })
        }),
    );
    assert_eq!(
        runtime::run_now(&t.pool, guides::JOB).await.unwrap(),
        runtime::RunNow::Started
    );
    // Every file arrives. The pass reaches its commit. The commit proves the lease and fails.
    for _ in 0..600 {
        if blobs(&t.pool).await == 904 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(blobs(&t.pool).await, 904);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(items(&t.pool).await.is_empty());
    let row = source(&t.pool).await;
    assert_eq!(
        (row.revision, row.last_error, row.failures),
        (None, None, 0)
    );
    assert!(updates(&t.pool).await.is_empty());
    assert!(deps.guides.current().catalog.is_empty());
    running.stop().await;
    t.drop_db().await;
}

// What GitHub can answer ---------------------------------------------------------------------------

/// GitHub's limit of calls, met at the listing and at a file: the pass fails in words, the
/// next run comes at the time GitHub names, a day away at most. The files that arrived stay.
#[tokio::test]
async fn a_limit_of_calls_at_the_listing_or_at_a_file_names_the_next_run() {
    let Some(t) = TestDb::new("guides_limited").await else {
        return;
    };
    let up = pinned();
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    let reset = chrono::Utc::now() + chrono::Duration::hours(2);
    let headers = [
        ("x-ratelimit-remaining", "0".to_string()),
        ("x-ratelimit-reset", reset.timestamp().to_string()),
    ];
    let limit: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let said = format!(
        "GitHub's limit of calls from this address is used up until {} UTC",
        reset.format("%Y-%m-%d %H:%M:%S")
    );
    let two_hours = |wait: Option<Duration>| {
        wait.is_some_and(|wait| {
            wait > Duration::from_secs(2 * 3600 - 120) && wait <= Duration::from_secs(2 * 3600)
        })
    };
    // At the listing.
    recorded.answer_with(Method::Get, &format!("/git/trees/{C1}"), 403, "{}", &limit);
    let deps = guide_deps(&t.pool, &recorded);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(failure.error, said);
    assert!(two_hours(failure.again), "{:?}", failure.again);
    assert_eq!(failure.commit, None);
    assert_eq!(recorded.urls_seen().len(), 2);
    assert_eq!(
        source(&t.pool).await.last_error.as_deref(),
        Some(said.as_str())
    );
    // At a file: the files before it are stored.
    record(&recorded, &up, "W/\"one\"", None);
    recorded.answer_with(Method::Get, &format!("/{C1}/{AMZN_TEXT}"), 429, "", &limit);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(failure.error, said);
    assert!(two_hours(failure.again), "{:?}", failure.again);
    assert!(blobs(&t.pool).await > 600);
    assert!(items(&t.pool).await.is_empty());
    assert_eq!(source(&t.pool).await.failures, 2);
    // A reset further away than a day is cut at a day: the header of another clock.
    let far = [
        ("x-ratelimit-remaining", "0"),
        ("x-ratelimit-reset", "4102444800"),
    ];
    recorded.answer_with(Method::Get, &format!("/{C1}/{AMZN_TEXT}"), 403, "", &far);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(failure.again, Some(Duration::from_secs(86_400)));
    // A 403 at a file without the limit's header is no limit: the count of failures sets
    // the wait.
    recorded.answer(Method::Get, &format!("/{C1}/{AMZN_TEXT}"), 403, "no");
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(
        failure.error,
        format!("GitHub answered 403 for {AMZN_TEXT} at 7316a2b")
    );
    assert_eq!(failure.again, Some(Duration::from_secs(8 * 3600)));
    // The file answers: the pass fetches what is missing.
    recorded.answer_bytes(
        Method::Get,
        &format!("/{C1}/{AMZN_TEXT}"),
        200,
        &up.files[AMZN_TEXT],
    );
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at 7316a2b: 902 items"
    );
    assert_eq!(blobs(&t.pool).await, 904);
    t.drop_db().await;
}

/// "Not modified" answers a question that carried a tag. A first pass sends none: a 304 then
/// is a failure, no catalog of nothing.
#[tokio::test]
async fn a_304_to_a_question_without_a_tag_is_a_failure() {
    let Some(t) = TestDb::new("guides_304").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(Method::Get, "/commits/master", 304, "");
    let deps = guide_deps(&t.pool, &recorded);
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(
        failure.error,
        "GitHub answered 304 for TRaSH-Guides/Guides to a question without a tag"
    );
    assert_eq!(header(&recorded.calls_sent()[0], "if-none-match"), None);
    let row = source(&t.pool).await;
    assert_eq!(
        (row.revision, row.checked_at, row.last_error.as_deref()),
        (None, None, Some(failure.error.as_str()))
    );
    assert!(deps.guides.current().catalog.is_empty());
    t.drop_db().await;
}

// What a pass holds against the catalog it has -----------------------------------------------------

/// `metadata.json` may name what this build does not know: the pass reads the rest and the
/// source shows the keys. What it may not do is drop a kind the catalog holds items of: that
/// pass is refused and the catalog stays.
#[tokio::test]
async fn metadata_may_add_a_section_and_may_not_drop_one() {
    let Some(t) = TestDb::new("guides_metadata").await else {
        return;
    };
    let up = pinned();
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    let rows_before = items(&t.pool).await;
    let metadata = up.text("metadata.json");

    // A new app and a new kind of an app: the pass goes on, the keys are named.
    let mut wider = up.at(C2);
    let added = metadata
        .replacen(
            "\"radarr\": {",
            "\"lidarr\": { \"custom_formats\": [\"docs/json/lidarr/cf\"] }, \"radarr\": { \"media_naming\": [\"docs/json/radarr/x\"],",
            1,
        );
    assert_ne!(added, metadata);
    wider.put("metadata.json", added.as_bytes());
    record(&recorded, &wider, "W/\"two\"", None);
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap(),
        "TRaSH Guides at c2c2c2c: 902 items, 0 added, 0 changed, 0 removed, unknown in metadata.json: json_paths.radarr.media_naming json_paths.lidarr"
    );
    let row = source(&t.pool).await;
    assert_eq!(
        (row.revision.as_deref(), row.unread.as_deref()),
        (
            Some(C2),
            Some("json_paths.radarr.media_naming json_paths.lidarr")
        )
    );
    assert_eq!(items(&t.pool).await.len(), 902);
    let routes = app(&t.pool, &deps.journal, &deps.guides);
    let answer = owner_get(&routes, "/api/v1/guides").await;
    assert_eq!(
        answer["sources"][0]["unread"],
        "json_paths.radarr.media_naming json_paths.lidarr"
    );

    // An app left out, set to null or emptied, a kind left out: each is refused by its name.
    // Only `metadata.json` is fetched. The catalog stays.
    let sonarr_at = metadata.find("\"sonarr\"").expect("names sonarr");
    let without_sonarr = format!(
        "{} }} }}",
        metadata[..sonarr_at].trim_end().trim_end_matches(',')
    );
    assert!(serde_json::from_str::<Value>(&without_sonarr).is_ok());
    for (n, (body, said)) in [
        (
            without_sonarr.clone(),
            "metadata.json names no custom format of sonarr and the catalog holds some: the catalog stays",
        ),
        (
            format!("{} \"sonarr\": null }} }}", &metadata[..sonarr_at]),
            "metadata.json names no custom format of sonarr and the catalog holds some: the catalog stays",
        ),
        (
            metadata.replace("\"naming\"", "\"media_naming\""),
            "metadata.json names no naming of radarr and the catalog holds some: the catalog stays",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(serde_json::from_str::<Value>(&body).is_ok(), "{body}");
        let commit = format!("{:040x}", 0xd0 + n);
        let mut dropped = up.at(&commit);
        dropped.put("metadata.json", body.as_bytes());
        record(&recorded, &dropped, "W/\"three\"", None);
        let asked = recorded.urls_seen().len();
        let failure = pass(&deps, &deps.journal).await.unwrap_err();
        assert_eq!(failure.error, said);
        assert_eq!(failure.commit.as_deref(), Some(commit.as_str()));
        assert_eq!(
            recorded.urls_seen().len(),
            asked + 3,
            "the branch, the listing, metadata.json"
        );
        assert_eq!(items(&t.pool).await, rows_before);
        let row = source(&t.pool).await;
        assert_eq!(
            (row.revision.as_deref(), row.last_error.as_deref()),
            (Some(C2), Some(said))
        );
        assert_eq!(deps.guides.current().revision.as_deref(), Some(C2));
    }
    // A catalog that holds nothing is held against nothing: a first pass reads what the file
    // names.
    forget(&t.pool).await;
    let first = GuideDeps {
        guides: Guides::default(),
        ..deps.clone()
    };
    let mut radarr_alone = up.at(C3);
    radarr_alone.put("metadata.json", without_sonarr.as_bytes());
    record(&recorded, &radarr_alone, "W/\"four\"", None);
    let line = pass(&first, &first.journal).await.unwrap();
    assert!(line.starts_with("TRaSH Guides at c3c3c3c: "), "{line}");
    assert!(items(&t.pool).await.iter().all(|row| row.app != "sonarr"));
    t.drop_db().await;
}

/// The repository is changed: the row keeps the old place beside its items until a pass of
/// the new place succeeds. The answer of the old place about its branch is not sent to the
/// new one.
#[tokio::test]
async fn a_change_of_repository_shows_once_its_pass_succeeds() {
    let Some(t) = TestDb::new("guides_moved").await else {
        return;
    };
    let up = pinned();
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    let rows_before = items(&t.pool).await;

    // The same process, started again with a fork named. The fork does not answer.
    let fork = Recorded::new();
    fork.answer(Method::Get, "/commits/master", 500, "no");
    let moved = GuideDeps {
        guides: deps.guides.clone(),
        ..deps_with(
            &t.pool,
            &fork,
            &[("SINGULARR_GUIDES_REPOSITORY", "someone/fork")],
            Limits::DEFAULT,
        )
    };
    let failure = pass(&moved, &moved.journal).await.unwrap_err();
    assert_eq!(failure.error, "GitHub answered 500 for someone/fork");
    assert_eq!(
        fork.urls_seen(),
        ["https://api.github.com/repos/someone/fork/commits/master"]
    );
    assert_eq!(header(&fork.calls_sent()[0], "if-none-match"), None);
    // The row still names the place the items came from. So do the links.
    let row = source(&t.pool).await;
    assert_eq!(
        (
            row.location.as_str(),
            row.revision.as_deref(),
            row.etag.as_deref()
        ),
        ("TRaSH-Guides/Guides@master", Some(C1), Some("W/\"one\""))
    );
    assert_eq!(row.last_error.as_deref(), Some(failure.error.as_str()));
    assert_eq!(items(&t.pool).await, rows_before);
    assert_eq!(
        moved.guides.current().base.as_deref(),
        Some(format!("https://github.com/TRaSH-Guides/Guides/blob/{C1}/").as_str())
    );
    // The fork answers with a commit that lacks a kind the old place had: another place is
    // another catalog, nothing of the old one is held against it.
    let mut other = up.at(C2);
    let metadata = up.text("metadata.json");
    let sonarr_at = metadata.find("\"sonarr\"").expect("names sonarr");
    other.put(
        "metadata.json",
        format!(
            "{} }} }}",
            metadata[..sonarr_at].trim_end().trim_end_matches(',')
        )
        .as_bytes(),
    );
    record(&fork, &other, "W/\"fork\"", None);
    let line = pass(&moved, &moved.journal).await.unwrap();
    assert!(line.starts_with("TRaSH Guides at c2c2c2c: "), "{line}");
    let row = source(&t.pool).await;
    assert_eq!(
        (
            row.location.as_str(),
            row.revision.as_deref(),
            row.etag.as_deref(),
            row.last_error
        ),
        ("someone/fork@master", Some(C2), Some("W/\"fork\""), None)
    );
    assert_eq!(
        moved.guides.current().base.as_deref(),
        Some(format!("https://github.com/someone/fork/blob/{C2}/").as_str())
    );
    assert!(
        fork.urls_seen()
            .iter()
            .all(|url| url.contains("/someone/fork/"))
    );
    t.drop_db().await;
}

/// A catalog is held. The next commit's listing is over a limit: the pass fails and the
/// catalog stays. The commit is not listed again while the branch stays there.
#[tokio::test]
async fn a_held_catalog_stays_when_the_next_listing_is_over_a_limit() {
    let Some(t) = TestDb::new("guides_held_limit").await else {
        return;
    };
    let up = pinned();
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    let rows_before = items(&t.pool).await;

    let mut grown = up.at(C2);
    for n in 0..3_200 {
        grown.put(&format!("docs/json/radarr/cf/more-{n:04}.json"), b"{}");
    }
    record(&recorded, &grown, "W/\"two\"", Some(&[]));
    let asked = recorded.urls_seen().len();
    let failure = pass(&deps, &deps.journal).await.unwrap_err();
    assert_eq!(failure.error, "4104 files to read, the limit is 4000");
    assert_eq!(failure.commit.as_deref(), Some(C2));
    assert_eq!(
        recorded.urls_seen().len(),
        asked + 2,
        "no file is asked for"
    );
    assert_eq!(items(&t.pool).await, rows_before);
    let row = source(&t.pool).await;
    assert_eq!(
        (
            row.revision.as_deref(),
            row.etag.as_deref(),
            row.failed_revision.as_deref()
        ),
        (Some(C1), Some("W/\"one\""), Some(C2))
    );
    let held = deps.guides.current();
    assert_eq!(
        (held.catalog.len(), held.revision.as_deref()),
        (902, Some(C1))
    );
    // The branch stays there: one call, the same words.
    let asked = recorded.urls_seen().len();
    assert_eq!(
        pass(&deps, &deps.journal).await.unwrap_err().error,
        failure.error
    );
    assert_eq!(recorded.urls_seen().len(), asked + 1);
    t.drop_db().await;
}

/// Two processes on one database: one writes a new revision, the other still holds the old
/// one in memory. Its pass does not take the stored answer for its own: it reads the listing
/// and holds the new revision too.
#[tokio::test]
async fn a_process_that_holds_another_revision_than_the_row_reads_the_listing() {
    let Some(t) = TestDb::new("guides_two").await else {
        return;
    };
    let up = pinned();
    let recorded = Recorded::new();
    record(&recorded, &up, "W/\"one\"", None);
    let one = guide_deps(&t.pool, &recorded);
    pass(&one, &one.journal).await.unwrap();
    // The second process starts and reads the tables.
    let two = GuideDeps {
        guides: Guides::default(),
        ..one.clone()
    };
    two.guides.put(guides::load(&t.pool).await.unwrap());
    assert_eq!(two.guides.current().revision.as_deref(), Some(C1));
    // The first process writes the next commit.
    let mut next = up.at(C2);
    next.touch(AMZN);
    record(&recorded, &next, "W/\"two\"", None);
    pass(&one, &one.journal).await.unwrap();
    assert_eq!(one.guides.current().revision.as_deref(), Some(C2));
    assert_eq!(two.guides.current().revision.as_deref(), Some(C1));
    // The second one's pass: the row is at a revision this process does not hold. It asks
    // without the stored answer and reads the listing. No file is missing.
    let asked = recorded.urls_seen().len();
    assert_eq!(
        pass(&two, &two.journal).await.unwrap(),
        "TRaSH Guides at c2c2c2c: 902 items, 0 added, 0 changed, 0 removed"
    );
    let sent = recorded.calls_sent();
    assert_eq!(sent.len(), asked + 2);
    assert_eq!(header(&sent[asked], "if-none-match"), None);
    assert_eq!(two.guides.current().revision.as_deref(), Some(C2));
    assert_eq!(updates(&t.pool).await.len(), 2, "no item changed: no event");

    // Readers of another version wrote the row: the next pass is taken in full whatever the
    // branch answers. The row names these readers after it.
    sqlx::query("UPDATE guide_sources SET readers = readers - 1")
        .execute(&t.pool)
        .await
        .unwrap();
    let asked = recorded.urls_seen().len();
    assert_eq!(
        pass(&one, &one.journal).await.unwrap(),
        "TRaSH Guides at c2c2c2c: 902 items, 0 added, 0 changed, 0 removed"
    );
    let sent = recorded.calls_sent();
    assert_eq!(sent.len(), asked + 2);
    assert_eq!(header(&sent[asked], "if-none-match"), None);
    assert_eq!(source(&t.pool).await.readers, Some(guides::READERS));
    t.drop_db().await;
}

/// The keys of the guide's own that nobody reads reach the job's line under a bound: a few by
/// name, the others by their number, in one line of 400 bytes at most.
#[tokio::test]
async fn the_jobs_line_names_a_few_unread_keys_and_counts_the_rest() {
    let Some(t) = TestDb::new("guides_unread").await else {
        return;
    };
    let up = pinned();
    let mut noted = up.clone();
    // A key with a NUL and a line break, as JSON writes them, a key of 300,000 letters and
    // thirty-one keys that keep the rule of keys.
    let mut extra = format!(
        "\"trash_a{0}u0000b{0}nc\": 1, \"trash_{1}\": 2, ",
        '\\',
        "k".repeat(300_000)
    );
    for n in 0..31 {
        extra.push_str(&format!("\"trash_k{n:02}\": 0, "));
    }
    let body = up.text(AMZN).replacen('{', &format!("{{ {extra}"), 1);
    assert!(serde_json::from_str::<Value>(&body).is_ok());
    noted.put(AMZN, body.as_bytes());
    let recorded = Recorded::new();
    record(&recorded, &noted, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    let line = pass(&deps, &deps.journal).await.unwrap();
    assert_eq!(
        line,
        "TRaSH Guides at 7316a2b: 902 items, not read: trash_k00 trash_k01 trash_k02 trash_k03 trash_k04 trash_k05 trash_k06 trash_k07 and 25 more"
    );
    assert!(line.len() <= guides::pass::LINE_MAX);
    // The file reads: its keys nobody reads change nothing of it.
    let rows = items(&t.pool).await;
    let row = rows.iter().find(|row| row.path == AMZN).unwrap();
    assert_eq!((row.name.as_str(), row.problem.as_deref()), ("AMZN", None));
    t.drop_db().await;
}

// The routes ---------------------------------------------------------------------------------------

const OWNER: (&str, &str) = ("x-auth-request-email", "owner@example.com");

/// The application state over a test database. It holds this catalog in memory.
fn app(pool: &PgPool, journal: &Journal, held: &Guides) -> axum::Router {
    app_with(pool, journal, held, &[])
}

/// The application state of a configuration with these settings more.
fn app_with(
    pool: &PgPool,
    journal: &Journal,
    held: &Guides,
    extra: &[(&'static str, &'static str)],
) -> axum::Router {
    let env = env(extra);
    let config = Config::from(&env).unwrap();
    let out = Outbound::with_transport(allowlist(&config).unwrap(), Recorded::new());
    let settings = Arc::new(Settings::new(&config, &env, None));
    routes::router(AppState::new(Inner {
        engines: Arc::new(EngineSet::from_config(&config, &out)),
        metadata: Arc::new(ProviderSet::from_config(&config, &out).with_locale(settings.locale())),
        owners: singularr::core::identity::Allowlist::parse(&config.bootstrap.owner_emails),
        requests: Arc::new(Requests::new(&config.request_rules)),
        music: Arc::new(MusicLibrary::new("/media/music")),
        home_movies: Arc::new(HomeMovies::new("/media/homemovies", "/media/videos")),
        settings,
        pages: Default::default(),
        native_searches: Default::default(),
        guides: held.clone(),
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
        policy: PolicyCell::handle(ActivePolicy::builtin()),
    }))
}

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let (status, _, body) = call_whole(app, method, path, headers).await;
    (status, body)
}

/// A call with the answer's headers.
async fn call_whole(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(path);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, answered) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        answered,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn owner_get(app: &axum::Router, path: &str) -> Value {
    let (status, body) = call(app, "GET", path, &[OWNER]).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body
}

/// Apply the selected upstream formats through the API and read the saved policy back.
#[tokio::test]
async fn selected_formats_preview_apply_and_survive_reopening() {
    let Some(t) = TestDb::new("guide_import").await else {
        return;
    };
    let recorded = Recorded::new();
    let up = pinned();
    record(&recorded, &up, "one", None);
    let deps = guide_deps(&t.pool, &recorded);
    pass(&deps, &deps.journal).await.unwrap();
    let routes = app(&t.pool, &deps.journal, &deps.guides);
    let profiles = owner_get(&routes, "/api/v1/profiles").await;
    let target = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["target"]["kind"] == "movie")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let formats = owner_get(
        &routes,
        "/api/v1/guides/items?app=radarr&kind=custom_format",
    )
    .await;
    let keys: Vec<_> = formats["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["name"] == "AMZN" || r["name"] == "ATVP")
        .map(|r| r["key"].clone())
        .collect();
    assert_eq!(keys.len(), 2);
    let mut request =
        json!({"revision": C1, "app":"radarr","kind":"custom_format","keys":keys,"profile":target});
    async fn post(r: &axum::Router, who: (&str, &str), body: &Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/profiles/guide-import")
            .header(who.0, who.1)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = r.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }
    let reader = reader_key(&t.pool, &deps.journal).await;
    assert_eq!(
        post(&routes, ("authorization", &reader), &request).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, preview) = post(&routes, OWNER, &request).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["changed"], 2);
    request["apply"] = json!(true);
    request["policyVersion"] = preview["version"].clone();
    let (status, saved) = post(&routes, OWNER, &request).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["changed"], 2);
    assert_eq!(post(&routes, OWNER, &request).await.0, StatusCode::CONFLICT);
    request["policyVersion"] = saved["version"].clone();
    let reopened = app(&t.pool, &deps.journal, &deps.guides);
    let (status, second) = post(&reopened, OWNER, &request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["changed"], 0);
    assert_eq!(second["version"], saved["version"]);
    let profile = owner_get(&reopened, &format!("/api/v1/profiles/{target}")).await;
    for item in saved["items"].as_array().unwrap() {
        assert!(
            profile["more"]["rules"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["key"] == item["id"] && r["points"] == item["points"])
        );
    }
    // Preview and save the flag formats on both media types. Reopen the saved policy
    // and run the same connector decoding and scoring path as Interactive search.
    for (source, kind, flags, names) in [
        (
            App::Radarr,
            "movie",
            json!(["G_Internal", "G_Freeleech"]),
            vec!["126811", "FreeLeech", "P2P Internal"],
        ),
        (
            App::Sonarr,
            "show",
            json!(9),
            vec!["FreeLeech", "P2P Internal"],
        ),
    ] {
        let profiles = owner_get(&routes, "/api/v1/profiles").await;
        let target = profiles["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["target"]["kind"] == kind)
            .unwrap()["id"]
            .as_str()
            .unwrap();
        let items = owner_get(
            &routes,
            &format!(
                "/api/v1/guides/items?app={}&kind=custom_format",
                source.key()
            ),
        )
        .await;
        let keys: Vec<_> = items["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| names.contains(&r["name"].as_str().unwrap()))
            .map(|r| &r["key"])
            .collect();
        assert_eq!(keys.len(), names.len());
        let mut batch = json!({"revision": C1, "app":source.key(), "kind":"custom_format", "keys":keys, "profile":target});
        let (status, preview) = post(&routes, OWNER, &batch).await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        assert_eq!(preview["changed"], names.len());
        batch["apply"] = json!(true);
        batch["policyVersion"] = preview["version"].clone();
        let (status, applied) = post(&routes, OWNER, &batch).await;
        assert_eq!(status, StatusCode::OK, "{applied}");
        let saved = singularr::policy::saved::latest(&t.pool)
            .await
            .unwrap()
            .unwrap();
        let policy = singularr_core::profile::compile(&saved.model, "test").unwrap();
        let judge = singularr::acquire::verdict::Judge {
            editions: singularr_core::edition::EditionList::shipped(),
            policy: &policy,
            lane: policy.lane(target).unwrap(),
            tags: &[],
            original_language: None,
            held: &[],
            season: None,
            episode: None,
        };
        let release = json!({"guid":"r1","indexerId":1,"title":"Example.2020.1080p.BluRay-126811"});
        let score = |flags: Value| {
            let mut row = release.clone();
            row["indexerFlags"] = flags;
            let releases = singularr::engines::arr::found_releases(
                &serde_json::to_vec(&[row]).unwrap(),
                source,
            )
            .unwrap();
            let candidate = &releases[0];
            let parsed = singularr_core::release::parse(&candidate.name);
            let ctx = singularr::policy::held_context(
                &candidate.name,
                0,
                &[],
                None,
                &[],
                None,
                candidate.indexer_flags.as_deref(),
            );
            let held = singularr_core::policy::evaluate(&policy, judge.lane, &parsed, &ctx);
            let search = judge.release(candidate).singularr;
            assert_eq!(
                search.score, held.score,
                "{kind} {:?}",
                candidate.indexer_flags
            );
            search.score
        };
        let points: i32 = applied["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["points"].as_i64().unwrap() as i32)
            .sum();
        assert!(points > 0);
        assert_eq!(score(flags) - score(Value::Null), points);
        assert_eq!(score(json!(0)), score(Value::Null));
        let unknown = if source == App::Radarr { 4096 } else { 512 };
        assert_eq!(score(json!(unknown | 1)), score(Value::Null));
        assert_eq!(score(json!(["Freeleech", "other"])), score(Value::Null));
    }

    let profiles = owner_get(
        &routes,
        "/api/v1/guides/items?app=radarr&kind=quality_profile",
    )
    .await;
    let guide = profiles["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "HD Bluray + WEB")
        .unwrap();
    let mut create =
        json!({"revision": C1, "app":"radarr","kind":"quality_profile","keys":[guide["key"]]});
    let (status, preview) = post(&routes, OWNER, &create).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    create["policyVersion"] = preview["version"].clone();
    create["apply"] = json!(true);
    let (status, saved) = post(&routes, OWNER, &create).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let id = saved["items"][0]["id"].as_str().unwrap();
    let complete = owner_get(&routes, &format!("/api/v1/profiles/{id}")).await;
    assert!(complete["scores"]["ladder"].as_array().unwrap().len() > 1);
    assert!(
        complete["more"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["points"].as_i64().is_some_and(|n| n > 0))
    );
    t.drop_db().await;
}

/// A key that reads and nothing more.
async fn reader_key(pool: &PgPool, journal: &Journal) -> String {
    key_with(pool, journal, "reader", Vec::new()).await
}

/// A key with these grants, as its `Authorization` header.
async fn key_with(pool: &PgPool, journal: &Journal, name: &str, grants: Vec<Grant>) -> String {
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let created = auth::create_key(
        pool,
        journal,
        &owner,
        &NewApiKey {
            name: name.into(),
            grants,
        },
        &[],
    )
    .await
    .unwrap();
    format!("Bearer {}", created.secret)
}

#[tokio::test]
async fn the_routes_read_the_catalog_and_a_check_is_asked_for_and_followed() {
    let Some(t) = TestDb::new("guides_routes").await else {
        return;
    };
    let recorded = Recorded::new();
    let up = pinned();
    record(&recorded, &up, "W/\"one\"", None);
    let deps = guide_deps(&t.pool, &recorded);
    let routes = app(&t.pool, &deps.journal, &deps.guides);
    let key = reader_key(&t.pool, &deps.journal).await;
    let as_key = [("authorization", key.as_str())];

    // The source as the configuration names it and empty tables: the answers before the
    // first pass.
    let before = owner_get(&routes, "/api/v1/guides").await;
    assert_eq!(
        before["sources"],
        json!([{"id": "trash", "label": "TRaSH Guides", "kind": "github",
                "location": "TRaSH-Guides/Guides@master",
                "link": "https://github.com/TRaSH-Guides/Guides",
                "revision": null, "revisedAt": null, "checkedAt": null, "changedAt": null,
                "lastError": null, "unread": null, "license": null}])
    );
    assert_eq!(before["apps"][0]["kinds"][0]["rows"], 0);
    assert_eq!(
        (
            &before["job"],
            &before["download"],
            &before["canCheck"],
            &before["canImport"]
        ),
        (
            &json!("singularr:guides"),
            &json!(true),
            &json!(true),
            &json!(true)
        )
    );
    let empty = owner_get(
        &routes,
        "/api/v1/guides/items?app=radarr&kind=custom_format",
    )
    .await;
    assert_eq!(empty, json!({"items": [], "total": 0, "revision": null}));

    pass(&deps, &deps.journal).await.unwrap();
    let after = owner_get(&routes, "/api/v1/guides").await;
    let source = &after["sources"][0];
    assert_eq!(source["revision"], C1);
    assert_eq!(source["revisedAt"], "2026-11-26T10:54:57Z");
    assert_eq!(
        source["license"],
        json!({"name": "MIT License", "copyright": "Copyright (c) 2021 TRaSH"})
    );
    assert!(source["checkedAt"].is_string() && source["changedAt"].is_string());
    assert!(
        source.get("etag").is_none(),
        "the answer about the branch is the pass's own"
    );
    assert_eq!(after["apps"][0]["app"], "radarr");
    assert_eq!(after["apps"][0]["scoreSets"].as_array().unwrap().len(), 18);
    assert_eq!(after["apps"][0]["scoreSets"][0], "default");
    assert_eq!(
        after["apps"][0]["kinds"],
        json!([
            {"kind": "custom_format", "rows": 242, "available": 242, "refused": 0},
            {"kind": "quality_profile", "rows": 39, "available": 39, "refused": 0},
            {"kind": "size_table", "rows": 4, "available": 4, "refused": 0},
            {"kind": "naming", "rows": 24, "available": 24, "refused": 0},
        ])
    );
    assert_eq!(after["apps"][1]["app"], "sonarr");
    assert_eq!(after["apps"][1]["kinds"][0]["rows"], 235);
    // A key that reads sees the catalog. It may not ask for a check.
    let (status, as_reader) = call(&routes, "GET", "/api/v1/guides", &as_key).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(as_reader["canCheck"], false);
    assert_eq!(as_reader["canImport"], false);
    assert_eq!(as_reader["sources"], after["sources"]);
    let (status, _) = call(&routes, "GET", "/api/v1/guides", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The rows of each table.
    for (app, kind, total) in [
        ("radarr", "custom_format", 242),
        ("radarr", "quality_profile", 39),
        ("radarr", "size_table", 4),
        ("radarr", "naming", 24),
        ("sonarr", "custom_format", 235),
        ("sonarr", "quality_profile", 23),
        ("sonarr", "size_table", 2),
        ("sonarr", "naming", 13),
    ] {
        let path = format!("/api/v1/guides/items?app={app}&kind={kind}");
        let page = owner_get(&routes, &path).await;
        assert_eq!(page["total"], total, "{path}");
        assert_eq!(page["items"].as_array().unwrap().len(), total, "{path}");
        assert_eq!(page["items"][0]["status"], "available", "{path}");
        // The rows name the revision they are of. A key that reads gets the same answer.
        assert_eq!(page["revision"], C1, "{path}");
        let (status, as_reader) = call(&routes, "GET", &path, &as_key).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(as_reader, page, "{path}");
    }
    let formats = owner_get(
        &routes,
        "/api/v1/guides/items?app=radarr&kind=custom_format",
    )
    .await;
    let amzn = formats["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "AMZN")
        .expect("AMZN");
    let amzn_id = trash_id(&up, AMZN);
    assert_eq!(amzn["key"], amzn_id.as_str());
    assert_eq!(amzn["groups"], json!(["[Streaming Services] General"]));
    assert!(
        amzn["summary"]
            .as_str()
            .unwrap()
            .starts_with("Amazon Prime Video is")
    );
    for (path, said) in [
        (
            "/api/v1/guides/items?app=lidarr&kind=custom_format",
            "`lidarr` is no manager: radarr or sonarr.",
        ),
        (
            "/api/v1/guides/items?app=radarr&kind=playlist",
            "`playlist` is no kind of item.",
        ),
        (
            "/api/v1/guides/items?app=radarr&kind=format_group",
            "`format_group` has no table.",
        ),
    ] {
        let (status, problem) = call(&routes, "GET", path, &[OWNER]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(problem["detail"], said, "{path}: {problem}");
    }
    let (status, _) = call(&routes, "GET", "/api/v1/guides/items?app=radarr", &[OWNER]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // One item in full. Its first link names its file at the catalog's commit.
    let item = owner_get(
        &routes,
        &format!("/api/v1/guides/items/radarr/custom_format/{amzn_id}"),
    )
    .await;
    assert_eq!(
        (&item["kind"], &item["name"], &item["path"], &item["status"]),
        (
            &json!("custom_format"),
            &json!("AMZN"),
            &json!(AMZN),
            &json!("available")
        )
    );
    assert_eq!(item["title"], "Amazon Prime Video");
    assert_eq!(item["revision"], C1);
    assert_eq!(item["specifications"][0]["kind"], "release_title");
    // A key that reads opens the item too.
    let (status, as_reader) = call(
        &routes,
        "GET",
        &format!("/api/v1/guides/items/radarr/custom_format/{amzn_id}"),
        &as_key,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(as_reader, item);
    assert_eq!(
        item["links"][0],
        json!({"kind": "source", "open": true,
               "url": format!("https://github.com/TRaSH-Guides/Guides/blob/{C1}/{AMZN}")})
    );
    let profile = formats_first(&routes, "radarr", "quality_profile").await;
    let item = owner_get(
        &routes,
        &format!("/api/v1/guides/items/radarr/quality_profile/{profile}"),
    )
    .await;
    assert_eq!(item["kind"], "quality_profile");
    assert!(!item["steps"].as_array().unwrap().is_empty());
    let size = formats_first(&routes, "sonarr", "size_table").await;
    let item = owner_get(
        &routes,
        &format!("/api/v1/guides/items/sonarr/size_table/{size}"),
    )
    .await;
    assert_eq!(item["kind"], "size_table");
    assert!(item["qualities"][0]["minGbPerHour"].is_number());
    for (path, status) in [
        (
            format!("/api/v1/guides/items/sonarr/custom_format/{amzn_id}"),
            StatusCode::NOT_FOUND,
        ),
        (
            "/api/v1/guides/items/radarr/custom_format/no-such-key".to_string(),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("/api/v1/guides/items/radarr/naming/{amzn_id}"),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("/api/v1/guides/items/lidarr/custom_format/{amzn_id}"),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (got, body) = call(&routes, "GET", &path, &[OWNER]).await;
        assert_eq!(got, status, "{path}: {body}");
    }

    // The three reads answer with a tag and say how to keep the answer. The tag sent back
    // gets 304 and no body. A refusal and a check's state are kept nowhere.
    let item_path = format!("/api/v1/guides/items/radarr/custom_format/{amzn_id}");
    for path in [
        "/api/v1/guides",
        "/api/v1/guides/items?app=radarr&kind=custom_format",
        item_path.as_str(),
    ] {
        let (status, answered, _) = call_whole(&routes, "GET", path, &[OWNER]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(answered["cache-control"], "private, no-cache", "{path}");
        let tag = answered["etag"].to_str().unwrap().to_string();
        let (status, again, body) = call_whole(
            &routes,
            "GET",
            path,
            &[OWNER, ("if-none-match", tag.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_MODIFIED, "{path}");
        assert_eq!(again["etag"].to_str().unwrap(), tag, "{path}");
        assert_eq!(body, Value::Null, "{path}");
    }
    let (status, answered, _) = call_whole(
        &routes,
        "GET",
        "/api/v1/guides/items/radarr/custom_format/analytics.js",
        &[OWNER],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(answered["cache-control"], "no-store");

    // A check is asked for by whoever may run a job: the owner, a key granted `library`, a key
    // granted every area. A key that reads may not. This process runs no job for it so far:
    // there is none to ask.
    let library = key_with(
        &t.pool,
        &deps.journal,
        "library",
        vec![Grant::whole(Area::Library)],
    )
    .await;
    let as_library = [("authorization", library.as_str())];
    let admin = key_with(
        &t.pool,
        &deps.journal,
        "admin",
        vec![Grant::whole(Area::All)],
    )
    .await;
    let as_admin = [("authorization", admin.as_str())];
    for caller in [&as_library, &as_admin] {
        let (status, seen) = call(&routes, "GET", "/api/v1/guides", caller).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(seen["canCheck"], true);
    }
    let (status, _) = call(&routes, "POST", "/api/v1/guides/check", &as_key).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&routes, "POST", "/api/v1/guides/check", &[OWNER]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, answered, never) =
        call_whole(&routes, "GET", "/api/v1/guides/check", &as_key).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answered["cache-control"], "no-store");
    assert_eq!(
        never,
        json!({"run": null, "state": null, "detail": null, "error": null})
    );

    // The ask queues a run once the schedule is written and names it. A second ask starts
    // nothing: the open check is the one to follow.
    Runtime::reconcile(&t.pool, &[schedule(&deps)])
        .await
        .unwrap();
    let (status, started) = call(&routes, "POST", "/api/v1/guides/check", &as_library).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let run = started["run"].as_i64().expect("the answer names the run");
    assert_eq!(
        started,
        json!({"started": true, "jobs": ["singularr:guides"], "run": run})
    );
    for caller in [&[OWNER], &as_admin] {
        let (status, problem) = call(&routes, "POST", "/api/v1/guides/check", caller).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "singularr.conflict");
        assert_eq!(problem["detail"], "A check is already running.");
    }
    let queued = json!({"run": run, "state": "queued", "detail": null, "error": null});
    assert_eq!(owner_get(&routes, "/api/v1/guides/check").await, queued);
    assert_eq!(
        owner_get(&routes, &format!("/api/v1/guides/check/{run}")).await,
        queued
    );
    let (status, _) = call(&routes, "GET", "/api/v1/guides/check/999999", &[OWNER]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&routes, "GET", "/api/v1/guides/check/soon", &[OWNER]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A run of another schedule is no check, whatever its id.
    let other: i64 = sqlx::query_scalar(
        "INSERT INTO jobs (kind, queue, payload, state, run_at)
         VALUES ('other', 'default', '{}'::jsonb, 'done', now()) RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let path = format!("/api/v1/guides/check/{other}");
    let (status, _) = call(&routes, "GET", &path, &[OWNER]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The job runs and the check ends: its run tells how. The source answered with the commit
    // the catalog holds.
    let own = PgPoolOptions::new()
        .max_connections(6)
        .connect_lazy_with(t.pool.connect_options().as_ref().clone());
    let running = Runtime::new(own, quick())
        .handle(guides::KIND, Arc::new(GuidesJob(deps.clone())))
        .workers("default", 1)
        .start();
    let ended = runtime::ended(&t.pool, run).await.unwrap().unwrap();
    assert!(ended.ok(), "{ended:?}");
    let done = owner_get(&routes, &format!("/api/v1/guides/check/{run}")).await;
    assert_eq!(
        (&done["run"], &done["state"]),
        (&json!(run), &json!("done"))
    );
    assert!(
        done["detail"].is_string() && done["error"].is_null(),
        "{done}"
    );
    assert_eq!(owner_get(&routes, "/api/v1/guides/check").await, done);

    // The source stops answering. Two checks fail the same way: each is a run of its own
    // that ends `failed`, whatever the source's row said before.
    recorded.answer(Method::Get, "/commits/master", 500, "no");
    let mut failed = Vec::new();
    for _ in 0..2 {
        let (status, started) = call(&routes, "POST", "/api/v1/guides/check", &[OWNER]).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{started}");
        let run = started["run"].as_i64().unwrap();
        let ended = runtime::ended(&t.pool, run).await.unwrap().unwrap();
        assert!(!ended.ok(), "{ended:?}");
        let check = owner_get(&routes, &format!("/api/v1/guides/check/{run}")).await;
        assert_eq!(
            check,
            json!({"run": run, "state": "failed", "detail": null,
                   "error": "GitHub answered 500 for TRaSH-Guides/Guides"})
        );
        let head = owner_get(&routes, "/api/v1/guides").await;
        assert_eq!(
            head["sources"][0]["lastError"],
            "GitHub answered 500 for TRaSH-Guides/Guides"
        );
        failed.push(run);
    }
    assert!(failed[0] < failed[1] && failed[0] > run);
    assert_eq!(
        owner_get(&routes, "/api/v1/guides/check").await["run"],
        failed[1]
    );
    running.stop().await;

    // Nothing starts while the download is off. The page is told before it asks.
    let off = app_with(
        &t.pool,
        &deps.journal,
        &deps.guides,
        &[("SINGULARR_GUIDES_DOWNLOAD", "off")],
    );
    let seen = owner_get(&off, "/api/v1/guides").await;
    assert_eq!(
        (&seen["download"], &seen["canCheck"]),
        (&json!(false), &json!(false))
    );
    let (status, problem) = call(&off, "POST", "/api/v1/guides/check", &[OWNER]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["detail"], "The download is off.");
    assert_eq!(
        owner_get(&off, "/api/v1/guides/check").await["run"],
        failed[1],
        "no run was queued"
    );

    // The OpenAPI document lists the six routes.
    let doc = serde_json::to_value(routes::openapi()).unwrap();
    for (path, method) in [
        ("/api/v1/guides", "get"),
        ("/api/v1/guides/items", "get"),
        ("/api/v1/guides/items/{app}/{kind}/{key}", "get"),
        ("/api/v1/guides/check", "post"),
        ("/api/v1/guides/check", "get"),
        ("/api/v1/guides/check/{run}", "get"),
    ] {
        assert!(
            doc["paths"][path].get(method).is_some(),
            "{method} {path} is missing from the OpenAPI document"
        );
    }
    t.drop_db().await;
}

/// The key of the first row of a table.
async fn formats_first(app: &axum::Router, of: &str, kind: &str) -> String {
    let page = owner_get(app, &format!("/api/v1/guides/items?app={of}&kind={kind}")).await;
    page["items"][0]["key"].as_str().unwrap().to_string()
}
