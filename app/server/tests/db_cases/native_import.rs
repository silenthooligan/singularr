//! Native import, part 1 (GitHub #13): a completed download a confirmed grab names gets one
//! import; its files are examined, matched, decided against what the library holds and named,
//! read only; every file to place waits at `named`, and nothing outside the database changes. The
//! downloads and libraries are temporary folders, the videos a second of ffmpeg's test sources, the
//! title records TMDB answers recorded here.
use super::{
    AppState, Area, Folder, Grant, Journal, Method, Recorded, SINGULARR, StatusCode, TestDb, call,
    granted, routes, state_on,
};
use serde_json::{Value, json};
use singularr::acquire::grabs;
use singularr::import::model::{FileRow, ImportRow};
use singularr::import::{self, ImportDeps, store};
use singularr_core::edition::EditionList;
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub(super) const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];
pub(super) const FFMPEG: &str = "/usr/local/bin/ffmpeg";
pub(super) const FILM: &str = "Fixture.Film.1999.1080p.WEB-DL.DDP5.1.H.264-GRP";
pub(super) const SHOW: &str = "Fixture.Show.S01.1080p.WEB-DL.DDP5.1.H.264-GRP";

/// A second of picture and sound, made once with ffmpeg's test sources. `None` without ffmpeg,
/// where the gate's `SINGULARR_TEST_MEDIA=required` fails instead.
pub(super) fn template() -> Option<&'static Path> {
    static MADE: OnceLock<Option<PathBuf>> = OnceLock::new();
    MADE.get_or_init(|| {
        if !Path::new(FFMPEG).is_file() {
            assert!(
                std::env::var("SINGULARR_TEST_MEDIA").as_deref() != Ok("required"),
                "{FFMPEG} must be there (SINGULARR_TEST_MEDIA=required)"
            );
            eprintln!("skipped: no {FFMPEG}");
            return None;
        }
        let path =
            std::env::temp_dir().join(format!("mq-import-template-{}.mkv", std::process::id()));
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
            .arg(&path)
            .status()
            .expect("ffmpeg runs");
        assert!(made.success(), "ffmpeg made the test video");
        Some(path)
    })
    .as_deref()
}

/// A video at `path`, its folders made.
pub(super) fn video(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(template().unwrap(), path).unwrap();
}

/// A video at `path` that runs so many minutes.
pub(super) fn long_video(path: &Path, minutes: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let seconds = minutes * 60;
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
        ])
        .arg(format!("color=size=64x64:rate=1:duration={seconds}"))
        .args(["-c:v", "ffv1"])
        .arg(path)
        .status()
        .expect("ffmpeg runs");
    assert!(made.success(), "ffmpeg made the long video");
}

/// A file of these bytes at `path`, its folders made.
pub(super) fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// Every entry below a folder with its bytes and its modification time.
pub(super) fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>, Option<std::time::SystemTime>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let meta = std::fs::symlink_metadata(e.path()).unwrap();
            let rel = e.path().strip_prefix(dir).unwrap().display().to_string();
            if meta.is_dir() {
                stack.push(e.path());
                out.push((rel, Vec::new(), None));
            } else if meta.is_file() {
                out.push((rel, std::fs::read(e.path()).unwrap(), meta.modified().ok()));
            } else {
                out.push((rel, Vec::new(), None));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// One test's database, folders, state and import pass.
pub(super) struct Fx {
    pub(super) db: TestDb,
    pub(super) st: AppState,
    pub(super) deps: ImportDeps,
    pub(super) dir: Folder,
    pub(super) downloads: PathBuf,
    pub(super) movies: PathBuf,
    pub(super) shows: PathBuf,
    /// The way out the state's engines and providers call through: a test adds its answers.
    pub(super) recorded: Arc<Recorded>,
}

impl Fx {
    pub(super) fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    /// The content of a download below the download root.
    pub(super) fn content(&self, name: &str) -> String {
        self.downloads.join(name).display().to_string()
    }
}

fn movie_record(tmdb: i64, runtime: Option<i64>) -> String {
    json!({"id": tmdb, "title": "Fixture Film", "release_date": "1999-05-01", "runtime": runtime,
           "imdb_id": "tt0004242", "original_language": "en"})
    .to_string()
}

pub(super) async fn fixture_with(name: &str, extra: &[(&str, &str)]) -> Option<Fx> {
    template()?;
    let db = TestDb::new(name).await?;
    let dir = Folder::new(name);
    let downloads = dir.0.join("downloads");
    let movies = dir.0.join("movies");
    let shows = dir.0.join("shows");
    for d in [&downloads, &movies.join("Films"), &shows.join("Series")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let recorded = Recorded::new();
    let tmdb = "https://api.themoviedb.org/3";
    recorded.answer(
        Method::Get,
        &format!("{tmdb}/movie/4242?"),
        200,
        &movie_record(4242, None),
    );
    // A movie whose record gives its running time.
    recorded.answer(
        Method::Get,
        &format!("{tmdb}/movie/4244?"),
        200,
        &movie_record(4244, Some(100)),
    );
    recorded.answer(
        Method::Get,
        &format!("{tmdb}/tv/4343?"),
        200,
        &json!({"id": 4343, "name": "Fixture Show", "first_air_date": "2001-01-01",
                "seasons": [{"season_number": 1, "episode_count": 10}],
                "external_ids": {"tvdb_id": 74343}, "original_language": "en"})
        .to_string(),
    );
    let episodes: Vec<Value> = (1..=10)
        .map(|n| json!({"id": 9000 + n, "episode_number": n, "name": format!("Episode {n}"), "air_date": "2001-01-01"}))
        .collect();
    recorded.answer(
        Method::Get,
        &format!("{tmdb}/tv/4343/season/1"),
        200,
        &json!({"season_number": 1, "name": "Season 1", "episodes": episodes}).to_string(),
    );
    let (d, m, s) = (
        downloads.display().to_string(),
        movies.display().to_string(),
        shows.display().to_string(),
    );
    let mut env: Vec<(&str, &str)> = vec![
        ("SINGULARR_NATIVE_DOWNLOAD_ROOT", d.as_str()),
        ("SINGULARR_NATIVE_MOVIE_ROOT", m.as_str()),
        ("SINGULARR_NATIVE_SHOW_ROOT", s.as_str()),
        ("SINGULARR_TMDB_TOKEN", "test-token"),
    ];
    env.extend_from_slice(extra);
    let st = state_on(&db.pool, Journal::new(), &env, recorded.clone());
    let deps = deps_of(&st);
    Some(Fx {
        db,
        st,
        deps,
        dir,
        downloads,
        movies,
        shows,
        recorded,
    })
}

async fn fixture(name: &str) -> Option<Fx> {
    fixture_with(name, &[]).await
}

pub(super) fn deps_of(st: &AppState) -> ImportDeps {
    ImportDeps::of(
        &st.config,
        st.pool.clone(),
        st.journal.clone(),
        st.policy.clone(),
        Arc::new(EditionList::shipped().clone()),
        st.metadata.clone(),
    )
}

/// A Native library: its destination below the kind's root, with or without a Plex section.
pub(super) async fn library(fx: &Fx, id: &str, kind: &str, relative: &str, plex: bool) {
    sqlx::query("INSERT INTO defined_libraries(id, creation_key, definition) VALUES ($1, $1, $2)")
        .bind(id)
        .bind(definition(fx, id, kind, relative, plex))
        .execute(fx.pool())
        .await
        .unwrap();
}

fn definition(fx: &Fx, id: &str, kind: &str, relative: &str, plex: bool) -> Value {
    let (root, profile) = if kind == "movie" {
        (&fx.movies, "movies-hd")
    } else {
        (&fx.shows, "shows-hd")
    };
    let mut d = json!({"kind": kind,
        "choices": {"displayName": format!("Native {id}"), "mode": "native", "manager": null,
                    "profile": profile, "visible": true},
        "destinations": [{"root": root.display().to_string(), "relative": relative}]});
    if plex {
        d["plexSource"] = json!({"source": "plex", "machine": "m1", "section": id, "kind": kind});
    }
    d
}

/// What a grab was for.
pub(super) struct Grab<'a> {
    pub(super) library: &'a str,
    pub(super) kind: &'a str,
    pub(super) tmdb: i64,
    pub(super) title: &'a str,
    pub(super) year: i32,
    pub(super) season: Option<i32>,
    pub(super) episodes: Vec<i32>,
    pub(super) edition: Option<&'a str>,
    pub(super) release: &'a str,
    pub(super) hash: &'a str,
}

pub(super) fn film<'a>(library: &'a str, hash: &'a str) -> Grab<'a> {
    Grab {
        library,
        kind: "movie",
        tmdb: 4242,
        title: "Fixture Film",
        year: 1999,
        season: None,
        episodes: Vec::new(),
        edition: None,
        release: FILM,
        hash,
    }
}

/// A grab's act in `state` and its record, naming its download when `named`.
pub(super) async fn grab(fx: &Fx, g: &Grab<'_>, state: &str, named: bool) -> i64 {
    let act: i64 = sqlx::query_scalar(
        "INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state,
                           actor, kind)
         VALUES ('qbittorrent', 'grab', $1, 'h', '{}', $2, 'user:owner@example.com', 'client')
         RETURNING id",
    )
    .bind(format!("grab-{}", g.hash))
    .bind(state)
    .fetch_one(fx.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind,
             tmdb_id, title, year, season, episodes, edition, profile, source, indexer_id, indexer,
             release_key, release, protocol, client, mark, download_id, searched_at, verdict)
         VALUES ($1, $2, 1, 'Native', $3, $4, $5, $6, $7, $8, $9, $10, 'feed-x', 1, 'Torrents',
             'r1', $11, 'torrent', 'qbittorrent', 'singularr-0000000000000000', $12, now(),
             'accepted')",
    )
    .bind(act)
    .bind(g.library)
    .bind(g.kind)
    .bind(g.tmdb)
    .bind(g.title)
    .bind(g.year)
    .bind(g.season)
    .bind(&g.episodes)
    .bind(g.edition)
    .bind(if g.kind == "movie" {
        "movies-hd"
    } else {
        "shows-hd"
    })
    .bind(g.release)
    .bind(named.then_some(g.hash))
    .execute(fx.pool())
    .await
    .unwrap();
    act
}

/// The client's row of a download: its content and how far it is.
pub(super) async fn download(fx: &Fx, hash: &str, content: &str, progress: f64) {
    sqlx::query(
        "INSERT INTO downloads (client, hash, name, state, status, progress, size_bytes, protocol,
                                content_path)
         VALUES ('qbittorrent', $1, 'Release', 'uploading', $2, $3, 1, 'torrent', $4)",
    )
    .bind(hash)
    .bind(if progress >= 1.0 {
        "seeding"
    } else {
        "downloading"
    })
    .bind(progress)
    .bind(content)
    .execute(fx.pool())
    .await
    .unwrap();
}

/// Passes until one moves nothing.
pub(super) async fn settle(deps: &ImportDeps) {
    for _ in 0..12 {
        let r = import::pass(deps).await.unwrap();
        if r.started == 0 && r.moved == 0 {
            return;
        }
    }
    panic!("the imports never settled");
}

pub(super) async fn imports(pool: &PgPool) -> Vec<i64> {
    sqlx::query_scalar("SELECT id FROM native_imports ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The one import of a test, with its files.
pub(super) async fn only(pool: &PgPool) -> (ImportRow, Vec<FileRow>) {
    let ids = imports(pool).await;
    assert_eq!(ids.len(), 1, "{ids:?}");
    let row = store::one(pool, ids[0]).await.unwrap().unwrap();
    let files = store::files(pool, ids[0]).await.unwrap();
    (row, files)
}

pub(super) fn file<'a>(files: &'a [FileRow], name: &str) -> &'a FileRow {
    files
        .iter()
        .find(|f| f.name() == name)
        .unwrap_or_else(|| panic!("no {name} among {files:?}"))
}

pub(super) async fn kinds_after(pool: &PgPool, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM events WHERE kind = $1")
        .bind(kind)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// What the channels are told of downloads and files: each event with its facts, sizes left out.
pub(super) async fn told(pool: &PgPool) -> Vec<(&'static str, Vec<String>)> {
    let events: Vec<(String, Value)> = sqlx::query_as("SELECT kind, body FROM events ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap();
    events
        .iter()
        .filter_map(|(kind, body)| {
            let event = singularr::notify::model::event_of(kind, body)?;
            let own = event.starts_with("file.")
                || ["download.attention", "download.failed", "act.failed"].contains(&event);
            own.then(|| {
                let facts = singularr::notify::model::facts(kind, body);
                let facts = facts.iter().filter(|f| f.label != "Size");
                (
                    event,
                    facts.map(|f| format!("{}: {}", f.label, f.value)).collect(),
                )
            })
        })
        .collect()
}

/// The import of a grab's act, if one started.
pub(super) async fn import_of(pool: &PgPool, act: i64) -> Option<ImportRow> {
    let id: Option<i64> =
        sqlx::query_scalar("SELECT id FROM native_imports WHERE grab_act_id = $1")
            .bind(act)
            .fetch_optional(pool)
            .await
            .unwrap();
    match id {
        Some(id) => store::one(pool, id).await.unwrap(),
        None => None,
    }
}

/// An import's step and what it waits for: the wait's class and its reason.
pub(super) fn wait_of(row: &ImportRow) -> (&str, Option<&str>, Option<&str>) {
    (
        row.state.as_str(),
        row.wait_class.as_deref(),
        row.wait_reason.as_deref(),
    )
}

/// One statement over a download's row, `$1` its hash.
async fn on_download(fx: &Fx, hash: &str, statement: &'static str) {
    sqlx::query(statement)
        .bind(hash)
        .execute(fx.pool())
        .await
        .unwrap();
}

/// The Activity queue's row of a download.
pub(super) async fn queue_row(app: &axum::Router, hash: &str) -> Value {
    let (status, _, answer) = call(app, "GET", "/api/v1/activity/queue", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id = format!("q-{}", hash.to_ascii_lowercase());
    answer["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id.as_str())
        .cloned()
        .unwrap_or_else(|| panic!("{answer}"))
}

/// The stages of a queue row's timeline.
pub(super) fn stages(row: &Value) -> Vec<String> {
    row["timeline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["stage"].as_str().unwrap().to_string())
        .collect()
}

/// A movie download of one feature, grabbed and complete.
pub(super) async fn feature_download(fx: &Fx, library_id: &str, hash: &str) -> i64 {
    library(fx, library_id, "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    let act = grab(fx, &film(library_id, hash), "confirmed", true).await;
    download(fx, hash, &fx.content(FILM), 1.0).await;
    act
}

#[tokio::test]
async fn a_completed_grabbed_movie_gets_one_import_however_often_passes_run() {
    let Some(fx) = fixture("import_once").await else {
        return;
    };
    let act = feature_download(&fx, "films", "AAAA1").await;
    // Two passes at once, then a pass of a process that started again: one import.
    let (a, b) = tokio::join!(import::pass(&fx.deps), import::pass(&fx.deps));
    assert_eq!(a.unwrap().started + b.unwrap().started, 1);
    let again = deps_of(&fx.st);
    assert_eq!(import::pass(&again).await.unwrap().started, 0);
    settle(&fx.deps).await;
    assert_eq!(imports(fx.pool()).await.len(), 1);
    assert_eq!(kinds_after(fx.pool(), "import_started").await, 1);
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.grab_act_id, Some(act));
    assert_eq!(
        (
            row.library_id.as_str(),
            row.library_revision,
            row.profile.as_str()
        ),
        ("films", 1, "movies-hd")
    );
    assert_eq!(row.title, "Fixture Film");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_download_no_confirmed_grab_names_gets_no_import() {
    let Some(fx) = fixture("import_none").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    // Sent but not confirmed; confirmed but its download never named; confirmed and named but
    // still downloading; a complete download no grab names.
    grab(&fx, &film("films", "BBBB1"), "sent", true).await;
    download(&fx, "BBBB1", &fx.content(FILM), 1.0).await;
    grab(&fx, &film("films", "BBBB2"), "confirmed", false).await;
    download(&fx, "BBBB2", &fx.content(FILM), 1.0).await;
    grab(&fx, &film("films", "BBBB3"), "confirmed", true).await;
    download(&fx, "BBBB3", &fx.content(FILM), 0.5).await;
    download(&fx, "BBBB4", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    assert!(imports(fx.pool()).await.is_empty());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_season_pack_grabbed_for_one_episode_imports_that_episode_alone() {
    let Some(fx) = fixture("import_pack").await else {
        return;
    };
    library(&fx, "series", "show", "Series", true).await;
    for n in 1..=3 {
        video(&fx.downloads.join(SHOW).join(format!(
            "Fixture.Show.S01E0{n}.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv"
        )));
    }
    // The library holds the neighboring episode.
    let season = fx
        .shows
        .join("Series/Fixture Show (2001) {tvdb-74343}/Season 01");
    video(&season.join("Fixture Show (2001) - S01E01 - Episode 1 [WEBDL-1080p]-OLD.mkv"));
    let before = snapshot(&fx.shows);
    let g = Grab {
        library: "series",
        kind: "show",
        tmdb: 4343,
        title: "Fixture Show",
        year: 2001,
        season: Some(1),
        episodes: vec![2],
        edition: None,
        release: SHOW,
        hash: "CCCC1",
    };
    grab(&fx, &g, "confirmed", true).await;
    download(&fx, "CCCC1", &fx.content(SHOW), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{row:?} {files:?}");
    let e2 = file(
        &files,
        "Fixture.Show.S01E02.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv",
    );
    assert_eq!(
        (e2.state.as_str(), e2.season, e2.episodes.as_slice()),
        ("named", Some(1), &[2][..])
    );
    let target = e2.destination.clone().unwrap();
    assert!(
        target.starts_with(&format!(
            "{}/Series/Fixture Show (2001) {{tvdb-74343}}/Season 01/Fixture Show (2001) - S01E02 - Episode 2 [WEBDL-1080p]",
            fx.shows.display()
        )),
        "{target}"
    );
    for n in [1, 3] {
        let f = file(
            &files,
            &format!("Fixture.Show.S01E0{n}.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv"),
        );
        assert_eq!(
            (f.state.as_str(), f.reason.as_deref()),
            ("skipped", Some("Not requested"))
        );
    }
    assert_eq!(snapshot(&fx.shows), before, "the library is as it was");
    fx.db.drop_db().await;
}

/// A season release: each episode it was taken for is placed by its own file. One that belongs to
/// another season, or that no name tells, waits for nobody.
#[tokio::test]
async fn a_season_release_imports_every_episode_it_was_taken_for() {
    let Some(fx) = fixture("import_season").await else {
        return;
    };
    library(&fx, "series", "show", "Series", true).await;
    let names = [
        "Fixture.Show.S01E01.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv",
        "Fixture.Show.S01E02.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv",
        "Fixture.Show.S02E01.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv",
        "Fixture.Show.Making.Of.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv",
    ];
    for name in names {
        video(&fx.downloads.join(SHOW).join(name));
    }
    let g = Grab {
        library: "series",
        kind: "show",
        tmdb: 4343,
        title: "Fixture Show",
        year: 2001,
        season: Some(1),
        episodes: vec![1, 2, 3],
        edition: None,
        release: SHOW,
        hash: "CCCC1",
    };
    grab(&fx, &g, "confirmed", true).await;
    download(&fx, "CCCC1", &fx.content(SHOW), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{row:?} {files:?}");
    let told: Vec<(&str, Vec<i32>, Option<&str>)> = names
        .iter()
        .map(|n| {
            let f = file(&files, n);
            (f.state.as_str(), f.episodes.clone(), f.reason.as_deref())
        })
        .collect();
    assert_eq!(told[0], ("named", vec![1], None));
    assert_eq!(told[1], ("named", vec![2], None));
    assert_eq!((told[2].0, told[2].2), ("skipped", Some("Not requested")));
    assert_eq!(
        (told[3].0, told[3].2),
        ("skipped", Some("Episode unconfirmed"))
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn samples_extras_subtitles_and_other_files_are_set_aside() {
    let Some(fx) = fixture("import_aside").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    let top = fx.downloads.join(FILM);
    video(&top.join(format!("{FILM}.mkv")));
    video(&top.join("Sample").join(format!("{FILM}.mkv")));
    video(&top.join("Fixture Film-trailer.mkv"));
    write(
        &top.join(format!("{FILM}.srt")),
        b"1\n00:00:00,000 --> 00:00:01,000\nHello\n",
    );
    write(&top.join(format!("{FILM}.nfo")), b"notes");
    grab(&fx, &film("films", "DDDD1"), "confirmed", true).await;
    download(&fx, "DDDD1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{files:?}");
    let seen: Vec<(&str, &str, &str, Option<&str>)> = files
        .iter()
        .map(|f| {
            (
                f.relative.as_str(),
                f.kind.as_str(),
                f.state.as_str(),
                f.reason.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (
                "Fixture Film-trailer.mkv",
                "extra",
                "skipped",
                Some("Extra")
            ),
            (
                "Fixture.Film.1999.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv",
                "video",
                "named",
                None
            ),
            (
                "Fixture.Film.1999.1080p.WEB-DL.DDP5.1.H.264-GRP.nfo",
                "other",
                "skipped",
                Some("Not a video")
            ),
            (
                "Fixture.Film.1999.1080p.WEB-DL.DDP5.1.H.264-GRP.srt",
                "subtitle",
                "skipped",
                Some("Subtitle")
            ),
            (
                "Sample/Fixture.Film.1999.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv",
                "sample",
                "skipped",
                Some("Sample")
            ),
        ]
    );
    // Only the feature was opened: its version and print are recorded, a set-aside file's not.
    let feature = file(&files, &format!("{FILM}.mkv"));
    assert!(feature.version.is_some() && feature.print.is_some() && feature.probe.is_some());
    assert!(file(&files, "Fixture Film-trailer.mkv").print.is_none());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_archive_alone_is_refused() {
    let Some(fx) = fixture("import_archive").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    write(&fx.downloads.join(FILM).join(format!("{FILM}.rar")), b"rar");
    write(&fx.downloads.join(FILM).join(format!("{FILM}.r00")), b"rar");
    grab(&fx, &film("films", "EEEE1"), "confirmed", true).await;
    download(&fx, "EEEE1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    // A tool may unpack it: ten minutes, then it is refused.
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.wait_class.as_deref(), Some("unpacking"));
    sqlx::query(
        "UPDATE native_imports SET created_at = created_at - interval '10 minutes', next_look_at = NULL",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", Some("Archive in download"))
    );
    assert!(
        files
            .iter()
            .all(|f| f.kind == "archive" && f.state == "skipped")
    );
    assert_eq!(kinds_after(fx.pool(), "import_refused").await, 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_executable_refuses_the_whole_download() {
    let Some(fx) = fixture("import_exe").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    // A hidden program is a program all the same.
    write(&fx.downloads.join(FILM).join(".Codec.Setup.exe"), b"MZ");
    grab(&fx, &film("films", "FFFF1"), "confirmed", true).await;
    download(&fx, "FFFF1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", Some("Executable in download"))
    );
    let exe = file(&files, ".Codec.Setup.exe");
    assert_eq!(
        (exe.kind.as_str(), exe.state.as_str()),
        ("executable", "refused")
    );
    // No file of it goes on: the video is set aside unread.
    let feature = file(&files, &format!("{FILM}.mkv"));
    assert_eq!(
        (feature.state.as_str(), feature.reason.as_deref()),
        ("skipped", Some("Executable in download"))
    );
    assert!(feature.print.is_none());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_link_in_a_download_is_listed_and_never_followed() {
    let Some(fx) = fixture("import_link").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    let outside = fx.dir.0.join("outside");
    video(&outside.join("secret.mkv"));
    std::os::unix::fs::symlink(&outside, fx.downloads.join(FILM).join("Extras")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("secret.mkv"),
        fx.downloads.join(FILM).join("Bonus.mkv"),
    )
    .unwrap();
    grab(&fx, &film("films", "GGGG1"), "confirmed", true).await;
    download(&fx, "GGGG1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named");
    for name in ["Bonus.mkv", "Extras"] {
        let link = file(&files, name);
        assert_eq!(
            (
                link.kind.as_str(),
                link.state.as_str(),
                link.reason.as_deref()
            ),
            ("link", "skipped", Some("Link"))
        );
        assert!(link.version.is_none() && link.print.is_none());
    }
    assert!(!files.iter().any(|f| f.relative.contains("secret")));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_unreadable_video_is_refused() {
    let Some(fx) = fixture("import_unreadable").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    write(
        &fx.downloads.join(FILM).join(format!("{FILM}.mkv")),
        &[7u8; 4096],
    );
    grab(&fx, &film("films", "HHHH1"), "confirmed", true).await;
    download(&fx, "HHHH1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", Some("Unreadable video"))
    );
    assert_eq!(file(&files, &format!("{FILM}.mkv")).state, "refused");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn two_feature_files_of_one_cut_need_a_match() {
    let Some(fx) = fixture("import_two").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    video(
        &fx.downloads
            .join(FILM)
            .join("Fixture.Film.1999.1080p.WEB-DL.DDP5.1.H.264-OTHER.mkv"),
    );
    grab(&fx, &film("films", "IIII1"), "confirmed", true).await;
    download(&fx, "IIII1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("unmatched", Some("Needs a match"))
    );
    assert!(
        files
            .iter()
            .all(|f| f.state == "unmatched"
                && f.reason.as_deref() == Some("Two feature-length files"))
    );
    assert_eq!(kinds_after(fx.pool(), "import_unmatched").await, 1);
    let release = format!("Release: {FILM}");
    assert_eq!(
        told(fx.pool()).await,
        [(
            "download.attention",
            vec!["Reason: Needs a match".to_string(), release]
        )]
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_cut_other_than_the_grab_s_needs_a_match() {
    let Some(fx) = fixture("import_cut").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    let release = "Fixture.Film.1999.Directors.Cut.1080p.WEB-DL.DDP5.1.H.264-GRP";
    video(&fx.downloads.join(release).join(format!("{release}.mkv")));
    let mut g = film("films", "JJJJ1");
    g.edition = Some("Extended");
    g.release = release;
    grab(&fx, &g, "confirmed", true).await;
    download(&fx, "JJJJ1", &fx.content(release), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "unmatched");
    assert_eq!(
        file(&files, &format!("{release}.mkv")).reason.as_deref(),
        Some("Different edition")
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_feature_far_shorter_than_its_record_is_refused_and_then_waits_for_a_match() {
    let Some(fx) = fixture("import_short").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    // The record says 100 minutes: a second is not this movie.
    let mut g = film("films", "KKKK1");
    g.tmdb = 4244;
    let act = grab(&fx, &g, "confirmed", true).await;
    sqlx::query("UPDATE acts SET open_key = 'films|movie-4244' WHERE id = $1")
        .bind(act)
        .execute(fx.pool())
        .await
        .unwrap();
    download(&fx, "KKKK1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", Some("Running time too short: 0 of 100 minutes"))
    );
    assert_eq!(
        file(&files, &format!("{FILM}.mkv")).state,
        "refused",
        "another film under the same name"
    );
    // Its release is recorded as failed, so another one is looked for.
    let failed = singularr::acquire::failed::refused(fx.pool(), &fx.deps.journal, "qbittorrent");
    assert_eq!(failed.await.unwrap(), 1);
    // The owner had it read again: they say what it is.
    let app = routes::router(fx.st.clone());
    let path = format!("/api/v1/imports/{}/retry", row.id);
    let (status, _, answer) = call(&app, "POST", &path, OWNER, None).await;
    assert!(status.is_success(), "{answer}");
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("unmatched", Some("Running time too short"))
    );
    assert_eq!(
        file(&files, &format!("{FILM}.mkv")).reason.as_deref(),
        Some("Running time too short")
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn without_tmdb_a_movie_waits_for_its_running_time() {
    let Some(fx) = fixture_with("import_no_tmdb", &[("SINGULARR_TMDB_TOKEN", "")]).await else {
        return;
    };
    feature_download(&fx, "films", "NOTM1").await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    // Without its record a short fake would match: the movie waits, as a show does.
    assert_eq!(
        wait_of(&row),
        (
            "examined",
            Some("no_running_time"),
            Some("Running time unavailable")
        )
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_name_no_path_can_hold_is_set_aside_and_the_rest_goes_on() {
    let Some(fx) = fixture("import_odd_name").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    write(&fx.downloads.join(FILM).join("Bonus\nCut.mkv"), b"x");
    let act = grab(&fx, &film("films", "ODDN1"), "confirmed", true).await;
    download(&fx, "ODDN1", &fx.content(FILM), 1.0).await;
    // A program under such a name still refuses its download.
    video(&fx.downloads.join("Second").join(format!("{FILM}.mkv")));
    write(&fx.downloads.join("Second").join("Setup\n.exe"), b"MZ");
    let second = grab(&fx, &film("films", "ODDN2"), "confirmed", true).await;
    download(&fx, "ODDN2", &fx.content("Second"), 1.0).await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    assert_eq!(row.state, "named");
    let files = store::files(fx.pool(), row.id).await.unwrap();
    let odd = file(&files, "Bonus\nCut.mkv");
    assert_eq!(
        (odd.kind.as_str(), odd.state.as_str(), odd.reason.as_deref()),
        ("special", "skipped", Some("Special file"))
    );
    assert!(odd.version.is_none() && odd.print.is_none());
    let row = import_of(fx.pool(), second).await.unwrap();
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", Some("Executable in download"))
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_archived_library_holds_the_import_until_it_is_back() {
    let Some(fx) = fixture("import_archived").await else {
        return;
    };
    feature_download(&fx, "films", "LLLL1").await;
    sqlx::query("UPDATE defined_libraries SET archived = true, revision = revision + 1")
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("found", Some("Library archived"))
    );
    assert!(files.is_empty(), "nothing is read while it waits");
    sqlx::query("UPDATE defined_libraries SET archived = false, revision = revision + 1")
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!((row.state.as_str(), row.library_revision), ("named", 1));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_library_edited_since_the_grab_goes_on_under_the_grab_s_until_the_owner_says() {
    let Some(fx) = fixture("import_revision").await else {
        return;
    };
    feature_download(&fx, "films", "MMMM1").await;
    std::fs::create_dir_all(fx.movies.join("Films 2")).unwrap();
    sqlx::query("UPDATE defined_libraries SET definition = $1, revision = revision + 1")
        .bind(definition(&fx, "films", "movie", "Films 2", true))
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!((row.state.as_str(), row.library_revision), ("named", 1));
    let target = file(&files, &format!("{FILM}.mkv"))
        .destination
        .clone()
        .unwrap();
    assert!(
        target.contains("/Films/Fixture Film (1999) {tmdb-4242}/"),
        "{target}"
    );
    let app = routes::router(fx.st.clone());
    let path = format!("/api/v1/imports/{}", row.id);
    let (status, _, view) = call(&app, "GET", &path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["library"]["current"], 2);
    assert!(
        view["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("use-current"))
    );
    let (status, _, view) = call(&app, "POST", &format!("{path}/use-current"), OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        (view["state"].as_str(), view["library"]["revision"].as_i64()),
        (Some("matched"), Some(2))
    );
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!((row.state.as_str(), row.library_revision), ("named", 2));
    let target = file(&files, &format!("{FILM}.mkv"))
        .destination
        .clone()
        .unwrap();
    assert!(
        target.contains("/Films 2/Fixture Film (1999) {tmdb-4242}/"),
        "{target}"
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_library_without_a_media_server_takes_the_import() {
    let Some(fx) = fixture("import_noplex").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", false).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    grab(&fx, &film("films", "NNNN1"), "confirmed", true).await;
    download(&fx, "NNNN1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{:?}", wait_of(&row));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_download_outside_the_download_root_holds_the_import() {
    let Some(fx) = fixture("import_unmapped").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    let outside = grab(&fx, &film("films", "OOOO1"), "confirmed", true).await;
    download(&fx, "OOOO1", &format!("/elsewhere/{FILM}"), 1.0).await;
    // The download root itself is no download's own folder.
    let root = grab(&fx, &film("films", "OOOO2"), "confirmed", true).await;
    let root_path = fx.downloads.display().to_string();
    download(&fx, "OOOO2", &format!("{root_path}/"), 1.0).await;
    // A torrent whose content is its save folder has no folder of its own.
    video(&fx.downloads.join("films").join(format!("{FILM}.mkv")));
    let saved = grab(&fx, &film("films", "OOOO3"), "confirmed", true).await;
    download(&fx, "OOOO3", &fx.content("films"), 1.0).await;
    on_download(
        &fx,
        "OOOO3",
        "UPDATE downloads SET save_path = content_path || '/' WHERE hash = $1",
    )
    .await;
    settle(&fx.deps).await;
    for act in [outside, root] {
        let row = import_of(fx.pool(), act).await.unwrap();
        assert_eq!(
            (row.state.as_str(), row.wait_reason.as_deref()),
            ("found", Some("Download folder not mapped")),
            "{}",
            row.download_id
        );
    }
    let row = import_of(fx.pool(), saved).await.unwrap();
    assert_eq!(
        wait_of(&row),
        (
            "found",
            Some("no_own_folder"),
            Some("Download has no folder of its own")
        )
    );
    assert!(store::files(fx.pool(), row.id).await.unwrap().is_empty());
    fx.db.drop_db().await;
}

/// The client's container names its folders by other paths: the first finished download shows
/// where they lie here, and every path of the client follows.
#[tokio::test]
async fn a_client_s_own_paths_are_found_with_its_first_finished_download() {
    use singularr::lifecycle::client_folders;
    let Some(fx) = fixture("import_client_folders").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    video(
        &fx.downloads
            .join("movies")
            .join(FILM)
            .join(format!("{FILM}.mkv")),
    );
    // Another download of the client, one of a manager, seeds from the same folder.
    download(&fx, "PPPP1", "/data/complete/movies/Other.Film.2002", 1.0).await;
    on_download(
        &fx,
        "PPPP1",
        "UPDATE downloads SET save_path = '/data/complete/movies' WHERE hash = $1",
    )
    .await;
    let act = grab(&fx, &film("films", "PPPP2"), "confirmed", true).await;
    download(&fx, "PPPP2", &format!("/data/complete/movies/{FILM}"), 1.0).await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    let here = fx.content(&format!("movies/{FILM}"));
    assert_eq!(row.content_path.as_deref(), Some(here.as_str()));
    assert_ne!(row.state, "found", "{:?}", row.wait_reason);
    let root = fx.downloads.display().to_string();
    let known = client_folders::of(fx.pool(), "qbittorrent").await.unwrap();
    assert_eq!(
        known,
        [client_folders::ClientFolder {
            named: "/data/complete".into(),
            folder: root.clone(),
        }]
    );
    let other: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT save_path, content_path FROM downloads WHERE hash = 'PPPP1'")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_eq!(
        other,
        (
            Some(format!("{root}/movies")),
            Some(format!("{root}/movies/Other.Film.2002"))
        )
    );
    // The client's next listing names its own paths again: they are stored as seen here.
    assert_eq!(
        client_folders::seen(&known, "/data/complete/movies/Third.Film.2003/"),
        format!("{root}/movies/Third.Film.2003")
    );
    // The folder moved below another: the next finished download shows that too.
    std::fs::create_dir_all(fx.downloads.join("done")).unwrap();
    std::fs::rename(
        fx.downloads.join("movies"),
        fx.downloads.join("done/movies"),
    )
    .unwrap();
    assert!(
        client_folders::find(fx.pool(), &root, "qbittorrent", &here, 1, true)
            .await
            .unwrap()
    );
    assert_eq!(
        client_folders::of(fx.pool(), "qbittorrent").await.unwrap()[0].folder,
        format!("{root}/done")
    );
    let moved: Option<String> =
        sqlx::query_scalar("SELECT content_path FROM downloads WHERE hash = 'PPPP2'")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_eq!(moved, Some(format!("{root}/done/movies/{FILM}")));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_torrent_without_a_folder_of_its_own_is_never_examined() {
    let Some(fx) = fixture("import_no_folder").await else {
        return;
    };
    library(&fx, "series", "show", "Series", true).await;
    // The client's folder of the category: the Native pack has no folder of its own, so its
    // content is the folder it shares with a manager's download of an episode in its scope.
    let tv = fx.downloads.join("tv");
    video(&tv.join("Fixture.Show.S01E01.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv"));
    let theirs = tv.join("Fixture.Show.S01E05.1080p.WEB-DL.DDP5.1.H.264-SON.mkv");
    video(&theirs);
    let g = Grab {
        library: "series",
        kind: "show",
        tmdb: 4343,
        title: "Fixture Show",
        year: 2001,
        season: Some(1),
        episodes: (1..=10).collect(),
        edition: None,
        release: SHOW,
        hash: "NOFO1",
    };
    let act = grab(&fx, &g, "confirmed", true).await;
    download(&fx, "NOFO1", &fx.content("tv"), 1.0).await;
    on_download(
        &fx,
        "NOFO1",
        "UPDATE downloads SET save_path = content_path WHERE hash = $1",
    )
    .await;
    download(&fx, "SONA1", &theirs.display().to_string(), 1.0).await;
    on_download(
        &fx,
        "SONA1",
        "UPDATE downloads SET owner = 'sonarr',
             save_path = regexp_replace(content_path, '/[^/]*$', '') WHERE hash = $1",
    )
    .await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    assert_eq!(
        wait_of(&row),
        (
            "found",
            Some("no_own_folder"),
            Some("Download has no folder of its own")
        )
    );
    assert!(
        store::files(fx.pool(), row.id).await.unwrap().is_empty(),
        "nothing of the folder is read"
    );
    // The client removes it and keeps its files: the save folder it was listed in still holds it.
    on_download(&fx, "NOFO1", "DELETE FROM downloads WHERE hash = $1").await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    assert_eq!(
        wait_of(&row),
        (
            "found",
            Some("no_own_folder"),
            Some("Download has no folder of its own")
        )
    );
    assert!(store::files(fx.pool(), row.id).await.unwrap().is_empty());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_download_folder_shared_or_in_the_library_holds_the_import() {
    let Some(fx) = fixture("import_shared").await else {
        return;
    };
    // Two downloads listed at one folder: neither is the folder's alone.
    let shared = feature_download(&fx, "films", "SHAR1").await;
    download(&fx, "SHAR2", &fx.content(FILM), 1.0).await;
    // A library whose destination lies in the download root, a download inside it.
    let mut d = definition(&fx, "inside", "movie", "Inside", true);
    d["destinations"] = json!([{"root": fx.downloads.display().to_string(), "relative": "Inside"}]);
    sqlx::query("INSERT INTO defined_libraries(id, creation_key, definition) VALUES ($1, $1, $2)")
        .bind("inside")
        .bind(d)
        .execute(fx.pool())
        .await
        .unwrap();
    let inside = fx.downloads.join("Inside").join(FILM);
    video(&inside.join(format!("{FILM}.mkv")));
    let overlap = grab(&fx, &film("inside", "INSI1"), "confirmed", true).await;
    download(&fx, "INSI1", &inside.display().to_string(), 1.0).await;
    // Another listed download inside this one's folder.
    let nest = fx.downloads.join("Nest");
    video(&nest.join(format!("{FILM}.mkv")));
    video(&nest.join("Inner").join(format!("{FILM}.mkv")));
    let nested = grab(&fx, &film("films", "NEST1"), "confirmed", true).await;
    download(&fx, "NEST1", &nest.display().to_string(), 1.0).await;
    download(&fx, "NEST2", &nest.join("Inner").display().to_string(), 1.0).await;
    // A download folder that holds a library's destination.
    let mut d = definition(&fx, "wide", "movie", "Wide", true);
    d["destinations"] =
        json!([{"root": fx.downloads.display().to_string(), "relative": "Wide/Library"}]);
    sqlx::query("INSERT INTO defined_libraries(id, creation_key, definition) VALUES ($1, $1, $2)")
        .bind("wide")
        .bind(d)
        .execute(fx.pool())
        .await
        .unwrap();
    let wide = fx.downloads.join("Wide");
    video(&wide.join(format!("{FILM}.mkv")));
    std::fs::create_dir_all(wide.join("Library")).unwrap();
    let holding = grab(&fx, &film("wide", "WIDE1"), "confirmed", true).await;
    download(&fx, "WIDE1", &wide.display().to_string(), 1.0).await;
    // A torrent's folder that holds more than its client lists: another download's files, none
    // of them listed.
    let more = fx.downloads.join("More");
    video(&more.join(format!("{FILM}.mkv")));
    std::fs::File::create(more.join("Other.Film.2001.1080p.WEB-DL.H.264-OTH.mkv"))
        .unwrap()
        .set_len(100 << 20)
        .unwrap();
    let fuller = grab(&fx, &film("films", "MORE1"), "confirmed", true).await;
    download(&fx, "MORE1", &more.display().to_string(), 1.0).await;
    settle(&fx.deps).await;
    for (act, class, reason) in [
        (nested, "shared_folder", "Download folder shared"),
        (
            holding,
            "library_overlap",
            "Download folder overlaps the library",
        ),
        (fuller, "shared_folder", "Download folder shared"),
    ] {
        let row = import_of(fx.pool(), act).await.unwrap();
        assert_eq!(wait_of(&row), ("found", Some(class), Some(reason)), "{act}");
        assert!(
            store::files(fx.pool(), row.id).await.unwrap().is_empty(),
            "{act}: nothing is read"
        );
    }
    let row = import_of(fx.pool(), shared).await.unwrap();
    assert_eq!(
        wait_of(&row),
        (
            "found",
            Some("shared_folder"),
            Some("Download folder shared")
        )
    );
    let row = import_of(fx.pool(), overlap).await.unwrap();
    assert_eq!(
        wait_of(&row),
        (
            "found",
            Some("library_overlap"),
            Some("Download folder overlaps the library")
        )
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_download_a_manager_claims_or_in_another_category_gets_no_import() {
    let Some(fx) = fixture("import_not_ours").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    let mut acts = Vec::new();
    for (hash, folder) in [
        ("OWNE1", "A"),
        ("CATE1", "B"),
        ("KEPT1", "C"),
        ("HIST1", "D"),
    ] {
        let content = fx.downloads.join(folder).join(FILM);
        video(&content.join(format!("{FILM}.mkv")));
        let act = grab(&fx, &film("films", hash), "confirmed", true).await;
        sqlx::query("UPDATE native_grabs SET category = 'native-movies' WHERE act_id = $1")
            .bind(act)
            .execute(fx.pool())
            .await
            .unwrap();
        download(&fx, hash, &content.display().to_string(), 1.0).await;
        on_download(
            &fx,
            hash,
            "UPDATE downloads SET category = 'native-movies' WHERE hash = $1",
        )
        .await;
        acts.push(act);
    }
    // Radarr's queue claims one; the owner moved another into Radarr's category; Radarr's grab
    // history alone names a fourth (an old grab of the same release, deleted since).
    on_download(
        &fx,
        "OWNE1",
        "UPDATE downloads SET owner = 'radarr', owner_source = 'queue' WHERE hash = $1",
    )
    .await;
    on_download(
        &fx,
        "CATE1",
        "UPDATE downloads SET category = 'radarr' WHERE hash = $1",
    )
    .await;
    on_download(
        &fx,
        "HIST1",
        "UPDATE downloads SET owner = 'radarr', owner_source = 'history' WHERE hash = $1",
    )
    .await;
    settle(&fx.deps).await;
    assert!(import_of(fx.pool(), acts[0]).await.is_none(), "claimed");
    assert!(import_of(fx.pool(), acts[1]).await.is_none(), "moved");
    assert!(import_of(fx.pool(), acts[2]).await.is_some(), "its own");
    let row = import_of(fx.pool(), acts[3]).await;
    assert!(
        row.as_ref()
            .is_some_and(|r| r.wait_class.as_deref() != Some("claimed")),
        "a manager's grab history alone claims nothing: {row:?}"
    );
    fx.db.drop_db().await;
}

/// The queue holds a download until its import is over. What became of it is in History, which also
/// says that it still seeds; asked for by its id, the queue still answers.
#[tokio::test]
async fn a_download_leaves_the_queue_once_its_import_is_over() {
    let Some(fx) = fixture("import_over").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", false).await;
    let content = fx.downloads.join(FILM);
    let act = grab(&fx, &film("films", "OVER1"), "confirmed", true).await;
    download(&fx, "OVER1", &content.display().to_string(), 1.0).await;
    // Radarr's: one it has imported, and one it still holds.
    for (hash, state) in [("THEIR1", None), ("THEIR2", Some("importPending"))] {
        download(&fx, hash, "/downloads/theirs", 1.0).await;
        sqlx::query("UPDATE downloads SET owner = 'radarr', queue_state = $2 WHERE hash = $1")
            .bind(hash)
            .bind(state)
            .execute(fx.pool())
            .await
            .unwrap();
    }
    let app = routes::router(fx.st.clone());
    let get = async |path: &str| {
        let (status, _, body) = call(&app, "GET", path, OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    };
    let queue = async || {
        let answer = get("/api/v1/activity/queue").await;
        let mut rows: Vec<(String, String, String)> = answer["queue"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let word = |v: &Value| v.as_str().unwrap_or("-").to_string();
                (
                    word(&r["id"]),
                    word(&r["stage"]),
                    word(&r["attention"]["reason"]),
                )
            })
            .collect();
        rows.sort();
        rows
    };
    let row =
        |id: &str, stage: &str, why: &str| (id.to_string(), stage.to_string(), why.to_string());
    let theirs = row("q-their2", "importing", "-");
    // All of it is there and its import comes next.
    assert_eq!(
        queue().await,
        [row("q-over1", "importing", "-"), theirs.clone()]
    );
    // In another category Singularr does not import it, and says so.
    let category = async |name: Option<&str>| {
        sqlx::query("UPDATE downloads SET category = $1 WHERE hash = 'OVER1'")
            .bind(name)
            .execute(fx.pool())
            .await
            .unwrap();
    };
    category(Some("other")).await;
    let moved = "Its category changed in qBittorrent";
    assert_eq!(
        queue().await,
        [row("q-over1", "importing", moved), theirs.clone()]
    );
    category(None).await;
    video(&content.join(format!("{FILM}.mkv")));
    settle(&fx.deps).await;
    assert!(import_of(fx.pool(), act).await.is_some());
    for (state, why, event) in [
        ("imported", "In the library", None),
        ("not_needed", "The library holds as good", Some("declined")),
        ("cancelled", "Canceled", Some("declined")),
        ("refused", "It holds no video", Some("failed")),
    ] {
        sqlx::query(
            "UPDATE native_imports SET state = $1, closed_at = now(), closed_why = $2,
                 wait_class = NULL, wait_reason = NULL",
        )
        .bind(state)
        .bind(why)
        .execute(fx.pool())
        .await
        .unwrap();
        // A client's own rule may file it elsewhere once it is imported.
        category((state == "imported").then_some("done")).await;
        let expected = if state == "refused" {
            vec![row("q-over1", "refused", why), theirs.clone()]
        } else {
            vec![theirs.clone()]
        };
        assert_eq!(queue().await, expected, "{state}");
        let counted = get("/api/v1/workspace").await["counts"]["queue"].clone();
        assert_eq!(counted, 1, "{state}");
        let one = get("/api/v1/activity/queue?ids=q-over1").await;
        assert_eq!(one["queue"].as_array().unwrap().len(), 1, "{one}");
        let Some(event) = event else { continue };
        let history = get(&format!("/api/v1/activity/history?what={event}")).await;
        let line = &history["history"][0];
        assert_eq!(
            (&line["detail"], &line["act"], &line["seeding"]),
            (&json!(why), &json!(act), &json!("qBittorrent")),
            "{history}"
        );
    }
    fx.db.drop_db().await;
}

/// A download's row as its client lists it once more after a removal: a new instance under the
/// same hash, added at another time.
async fn added_again(fx: &Fx, hash: &str, content: &str) {
    on_download(fx, hash, "DELETE FROM downloads WHERE hash = $1").await;
    download(fx, hash, content, 1.0).await;
    on_download(
        fx,
        hash,
        "UPDATE downloads SET added_at = '2026-12-05T10:00:00Z' WHERE hash = $1",
    )
    .await;
}

#[tokio::test]
async fn a_download_added_again_holds_its_import() {
    let Some(fx) = fixture("import_again").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    let mut acts = Vec::new();
    for (hash, folder, progress) in [("AGAI1", "A", 0.4), ("AGAI2", "B", 1.0)] {
        let content = fx.downloads.join(folder).join(FILM);
        video(&content.join(format!("{FILM}.mkv")));
        acts.push(grab(&fx, &film("films", hash), "confirmed", true).await);
        download(&fx, hash, &content.display().to_string(), progress).await;
        on_download(
            &fx,
            hash,
            "UPDATE downloads SET added_at = '2026-12-01T10:00:00Z' WHERE hash = $1",
        )
        .await;
        // The downloads pass lists the grab's download for the first time.
        let mut conn = fx.pool().acquire().await.unwrap();
        grabs::store::listed(&mut conn, "qbittorrent", &[hash.to_string()])
            .await
            .unwrap();
    }
    settle(&fx.deps).await;
    let named = import_of(fx.pool(), acts[1]).await.unwrap();
    assert_eq!(named.state, "named");
    let app = routes::router(fx.st.clone());
    let queued = queue_row(&app, "AGAI1").await;
    assert_eq!(queued["nativeLibraryId"], "films");
    assert_eq!(queued["clientId"], "qbittorrent");
    // The first was removed at 40 % and the second once named; both came back under their hash.
    for (hash, folder) in [("AGAI1", "A"), ("AGAI2", "B")] {
        let content = fx.downloads.join(folder).join(FILM);
        added_again(&fx, hash, &content.display().to_string()).await;
        let queued = queue_row(&app, hash).await;
        assert!(queued.get("nativeLibraryId").is_none(), "{queued}");
    }
    settle(&fx.deps).await;
    let again = (Some("added_again"), Some("Download added again"));
    // Before its import: the import is made and holds, nothing of the download read.
    let row = import_of(fx.pool(), acts[0])
        .await
        .expect("an import that holds");
    assert_eq!(wait_of(&row), ("found", again.0, again.1));
    assert!(
        store::files(fx.pool(), row.id).await.unwrap().is_empty(),
        "nothing of the download is read"
    );
    // After it: the import holds where it stood, and Retry keeps the hold.
    let row = import_of(fx.pool(), acts[1]).await.unwrap();
    assert_eq!(wait_of(&row), ("named", again.0, again.1));
    let at = format!("/api/v1/imports/{}/retry", row.id);
    let (status, _, view) = call(&app, "POST", &at, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), acts[1]).await.unwrap();
    assert_eq!(wait_of(&row), ("named", again.0, again.1));
    // A time that reads as none is not known: it holds too.
    on_download(
        &fx,
        "AGAI2",
        "UPDATE downloads SET added_at = NULL WHERE hash = $1",
    )
    .await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), acts[1]).await.unwrap();
    assert_eq!(wait_of(&row), ("named", again.0, again.1));
    // The grab's own instance again: the hold clears.
    on_download(
        &fx,
        "AGAI2",
        "UPDATE downloads SET added_at = '2026-12-01T10:00:00Z' WHERE hash = $1",
    )
    .await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), acts[1]).await.unwrap();
    assert_eq!(
        wait_of(&row),
        (
            "named",
            Some("no_placement_worker"),
            Some("Needs the library placement worker")
        )
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_grab_listed_without_its_added_time_gets_it_at_the_next_listing() {
    let Some(fx) = fixture("import_added_later").await else {
        return;
    };
    let act = feature_download(&fx, "films", "LATE1").await;
    // Listed once without the time (a listing that read none, a grab listed before 0063 kept
    // it), then with it.
    let ids = ["LATE1".to_string()];
    let mut conn = fx.pool().acquire().await.unwrap();
    grabs::store::listed(&mut conn, "qbittorrent", &ids)
        .await
        .unwrap();
    on_download(
        &fx,
        "LATE1",
        "UPDATE downloads SET added_at = '2026-12-01T10:00:00Z' WHERE hash = $1",
    )
    .await;
    grabs::store::listed(&mut conn, "qbittorrent", &ids)
        .await
        .unwrap();
    drop(conn);
    let recorded: bool = sqlx::query_scalar(
        "SELECT coalesce(download_added_at = '2026-12-01T10:00:00Z', false)
         FROM native_grabs WHERE act_id = $1",
    )
    .bind(act)
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert!(
        recorded,
        "the next listing records when the client added it"
    );
    settle(&fx.deps).await;
    assert_eq!(import_of(fx.pool(), act).await.unwrap().state, "named");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_retry_while_a_pass_reads_is_not_put_off() {
    let Some(fx) = fixture("import_retry_race").await else {
        return;
    };
    let act = feature_download(&fx, "films", "RACE1").await;
    settle(&fx.deps).await;
    let id = import_of(fx.pool(), act).await.unwrap().id;
    // A pass took the import a moment ago; the owner's Retry comes; the pass, finding nothing
    // changed, would look again later.
    sqlx::query(
        "UPDATE native_imports SET looked_at = now() - interval '1 minute', retried_at = NULL
         WHERE id = $1",
    )
    .bind(id)
    .execute(fx.pool())
    .await
    .unwrap();
    let mut conn = fx.pool().acquire().await.unwrap();
    assert!(store::retried(&mut conn, id, 30).await.unwrap());
    drop(conn);
    store::look_later(fx.pool(), id, 900).await.unwrap();
    let due: bool =
        sqlx::query_scalar("SELECT next_look_at IS NULL FROM native_imports WHERE id = $1")
            .bind(id)
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert!(due, "the Retry's look comes first");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_new_name_for_a_download_s_file_changes_nothing() {
    let Some(fx) = fixture("import_links").await else {
        return;
    };
    let act = feature_download(&fx, "films", "LINK1").await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    assert_eq!(row.state, "named");
    let links: Option<i32> = sqlx::query_scalar(
        "SELECT links FROM native_import_files WHERE import_id = $1 AND kind = 'video'",
    )
    .bind(row.id)
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert_eq!(links, Some(1), "the link count, apart from the version");
    // Another name for the video (a seeding tool's, a backup's): the file is the same one.
    std::fs::hard_link(
        fx.downloads.join(FILM).join(format!("{FILM}.mkv")),
        fx.downloads.join("Linked.mkv"),
    )
    .unwrap();
    settle(&fx.deps).await;
    let after = import_of(fx.pool(), act).await.unwrap();
    assert_eq!(
        (after.state.as_str(), after.revision),
        ("named", row.revision),
        "nothing is examined again"
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_video_in_a_container_off_the_list_is_refused_by_name() {
    let Some(fx) = fixture("import_container").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    // A list of other files under a video's name: read as what it says, it would open each one.
    write(
        &fx.downloads.join(FILM).join(format!("{FILM}.mkv")),
        b"ffconcat version 1.0\nfile /etc/hostname\n",
    );
    let act = grab(&fx, &film("films", "CONC1"), "confirmed", true).await;
    download(&fx, "CONC1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    let why = Some("Container not accepted: concat");
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", why)
    );
    let files = store::files(fx.pool(), row.id).await.unwrap();
    assert_eq!(file(&files, &format!("{FILM}.mkv")).reason.as_deref(), why);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_manager_that_claims_the_download_holds_its_import() {
    let Some(fx) = fixture("import_claimed").await else {
        return;
    };
    let act = feature_download(&fx, "films", "CLAI1").await;
    settle(&fx.deps).await;
    assert_eq!(import_of(fx.pool(), act).await.unwrap().state, "named");
    on_download(
        &fx,
        "CLAI1",
        "UPDATE downloads SET owner = 'radarr', owner_source = 'queue' WHERE hash = $1",
    )
    .await;
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    assert_eq!(
        wait_of(&row),
        ("named", Some("claimed"), Some("Claimed by Radarr"))
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_library_switched_off_native_holds_its_import() {
    let Some(fx) = fixture("import_not_native").await else {
        return;
    };
    let act = feature_download(&fx, "films", "MODE1").await;
    settle(&fx.deps).await;
    let mut d = definition(&fx, "films", "movie", "Films", true);
    d["choices"]["mode"] = json!("connected");
    d["choices"]["manager"] = json!("radarr");
    sqlx::query("UPDATE defined_libraries SET definition = $1, revision = revision + 1")
        .bind(d)
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    let row = import_of(fx.pool(), act).await.unwrap();
    assert_eq!(
        wait_of(&row),
        ("named", Some("not_native"), Some("Library not Native"))
    );
    let app = routes::router(fx.st.clone());
    let path = format!("/api/v1/imports/{}", row.id);
    let (status, _, view) = call(&app, "GET", &path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["actions"], json!(["retry", "cancel"]), "{view}");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_link_in_the_library_holds_the_decision() {
    let Some(fx) = fixture("import_library_link").await else {
        return;
    };
    // The title's folder is a link to another disk; in a second library, a held video is.
    let other_disk = fx.dir.0.join("other-disk");
    let theirs = other_disk.join("Fixture Film (1999) {tmdb-4242}");
    video(&theirs.join("Fixture Film (1999) [WEBDL-720p]-OLD.mkv"));
    library(&fx, "films", "movie", "Films", true).await;
    std::os::unix::fs::symlink(
        &theirs,
        fx.movies.join("Films/Fixture Film (1999) {tmdb-4242}"),
    )
    .unwrap();
    library(&fx, "films2", "movie", "Films 2", true).await;
    let folder = fx.movies.join("Films 2/Fixture Film (1999) {tmdb-4242}");
    std::fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(
        theirs.join("Fixture Film (1999) [WEBDL-720p]-OLD.mkv"),
        folder.join("Fixture Film (1999) [WEBDL-720p]-OLD.mkv"),
    )
    .unwrap();
    let mut acts = Vec::new();
    for (library_id, hash, at) in [("films", "LINK1", "A"), ("films2", "LINK2", "B")] {
        let content = fx.downloads.join(at).join(FILM);
        video(&content.join(format!("{FILM}.mkv")));
        acts.push(grab(&fx, &film(library_id, hash), "confirmed", true).await);
        download(&fx, hash, &content.display().to_string(), 1.0).await;
    }
    settle(&fx.deps).await;
    for act in acts {
        let row = import_of(fx.pool(), act).await.unwrap();
        assert_eq!(
            wait_of(&row),
            (
                "matched",
                Some("current_unknown"),
                Some("Current file unknown")
            ),
            "{}",
            row.library_id
        );
    }
    fx.db.drop_db().await;
}

#[tokio::test]
async fn two_starts_in_two_transactions_write_one_import() {
    let Some(fx) = fixture("import_race").await else {
        return;
    };
    feature_download(&fx, "films", "RACE1").await;
    let mut a = fx.pool().begin().await.unwrap();
    let mut b = fx.pool().begin().await.unwrap();
    assert_eq!(store::start(&mut a).await.unwrap().len(), 1);
    // The second waits on the first's row, then finds it written: it writes nothing.
    let second = tokio::spawn(async move {
        let started = store::start(&mut b).await.unwrap().len();
        b.commit().await.unwrap();
        started
    });
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    a.commit().await.unwrap();
    assert_eq!(second.await.unwrap(), 0);
    assert_eq!(imports(fx.pool()).await.len(), 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_empty_library_decides_no_file_held_and_names_the_file() {
    let Some(fx) = fixture("import_empty").await else {
        return;
    };
    feature_download(&fx, "films", "PPPP1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("named", Some("Needs the library placement worker"))
    );
    let f = file(&files, &format!("{FILM}.mkv"));
    let decided = f.decided().unwrap();
    assert_eq!(
        (decided.outcome.as_str(), decided.label.as_str()),
        ("no_file", "No file held")
    );
    assert_eq!(decided.lane.as_deref(), Some("movies-hd"));
    assert!(!decided.policy.is_empty() && !decided.held.is_empty());
    let named = f.named().unwrap();
    assert!(
        named
            .file
            .starts_with("Fixture Film (1999) {imdb-tt0004242} [WEBDL-1080p]")
            && named.file.ends_with("-GRP.mkv"),
        "{}",
        named.file
    );
    assert_eq!(named.kind, "movieFile");
    assert_eq!(
        f.destination.as_deref(),
        Some(
            format!(
                "{}/Films/Fixture Film (1999) {{tmdb-4242}}/{}",
                fx.movies.display(),
                named.file
            )
            .as_str()
        )
    );
    fx.db.drop_db().await;
}

/// The library's folder of the title, holding one video under `name`.
fn held(fx: &Fx, name: &str) -> PathBuf {
    let path = fx
        .movies
        .join("Films/Fixture Film (1999) {tmdb-4242}")
        .join(name);
    video(&path);
    path
}

#[tokio::test]
async fn a_held_file_of_the_same_cut_is_compared_with_it() {
    let Some(fx) = fixture("import_upgrade").await else {
        return;
    };
    held(&fx, "Fixture Film (1999) [WEBDL-720p]-OLD.mkv");
    feature_download(&fx, "films", "QQQQ1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("decided", Some("Upgrade held"))
    );
    let decided = file(&files, &format!("{FILM}.mkv")).decided().unwrap();
    assert_eq!(decided.outcome, "better_quality");
    let replaced = decided.replaced.unwrap();
    assert!(
        replaced.path.ends_with("[WEBDL-720p]-OLD.mkv") && replaced.print.starts_with("sha256:")
    );
    // A held upgrade is looked at again later, not at every pass; at once after a change of its
    // library.
    let looked = || async {
        sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
            "SELECT looked_at FROM native_imports WHERE id = $1",
        )
        .bind(row.id)
        .fetch_one(fx.pool())
        .await
        .unwrap()
    };
    let before = looked().await;
    import::pass(&fx.deps).await.unwrap();
    assert_eq!(looked().await, before, "not looked at again at once");
    sqlx::query("UPDATE defined_libraries SET revision = revision + 1")
        .execute(fx.pool())
        .await
        .unwrap();
    import::pass(&fx.deps).await.unwrap();
    assert!(
        looked().await > before,
        "looked at after the library changed"
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_held_file_as_good_leaves_the_download_where_it_is() {
    let Some(fx) = fixture("import_notbetter").await else {
        return;
    };
    held(
        &fx,
        "Fixture Film (1999) [WEBDL-1080p][EAC3 5.1][h264]-GRP.mkv",
    );
    feature_download(&fx, "films", "RRRR1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "not_needed", "{files:?}");
    let why = row.closed_why.clone().unwrap();
    assert!(
        ["Not an upgrade", "Cutoff met"].contains(&why.as_str()),
        "{why}"
    );
    assert_eq!(file(&files, &format!("{FILM}.mkv")).state, "not_needed");
    assert_eq!(kinds_after(fx.pool(), "import_closed").await, 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn another_cut_held_gives_edition_not_held() {
    let Some(fx) = fixture("import_othercut").await else {
        return;
    };
    held(
        &fx,
        "Fixture Film (1999) {edition-Extended} [Bluray-1080p]-OLD.mkv",
    );
    feature_download(&fx, "films", "SSSS1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{files:?}");
    let f = file(&files, &format!("{FILM}.mkv"));
    assert_eq!(f.decided().unwrap().outcome, "edition_not_held");
    // Into the title's own folder, beside the other cut.
    assert!(f.named().unwrap().held_folder);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_unreadable_held_file_holds_the_decision() {
    let Some(fx) = fixture("import_heldunknown").await else {
        return;
    };
    let path = fx
        .movies
        .join("Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [HDTV-720p]-OLD.mkv");
    write(&path, &[3u8; 2048]);
    feature_download(&fx, "films", "TTTT1").await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("matched", Some("Current file unknown"))
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn the_name_keeps_the_cut_and_reads_back() {
    let Some(fx) = fixture("import_name_cut").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    let release = "Fixture.Film.1999.Extended.1080p.WEB-DL.DDP5.1.H.264-GRP";
    video(&fx.downloads.join(release).join(format!("{release}.mkv")));
    let mut g = film("films", "UUUU1");
    g.edition = Some("Extended");
    g.release = release;
    grab(&fx, &g, "confirmed", true).await;
    download(&fx, "UUUU1", &fx.content(release), 1.0).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{files:?}");
    let f = file(&files, &format!("{release}.mkv"));
    assert_eq!(
        (f.cut.as_deref(), f.cut_label.as_deref()),
        (Some("extended"), Some("Extended"))
    );
    let name = f.named().unwrap().file;
    assert!(
        name.contains("{edition-Extended}") && name.contains("[WEBDL-1080p]"),
        "{name}"
    );
    let back = singularr_core::naming::parse_library_name(&name);
    assert_eq!(
        (back.title.as_deref(), back.year),
        (Some("Fixture Film"), Some(1999))
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_convention_without_the_quality_refuses_the_file() {
    let Some(fx) = fixture("import_name_quality").await else {
        return;
    };
    let app = routes::router(fx.st.clone());
    let (status, _, saved) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        OWNER,
        Some(r#"{"template": "{Title} ({Year}) {edition-{Edition}}"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    feature_download(&fx, "films", "VVVV1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", Some("Naming convention needs {Quality}"))
    );
    assert_eq!(file(&files, &format!("{FILM}.mkv")).state, "refused");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_occupied_name_waits() {
    let Some(fx) = fixture("import_occupied").await else {
        return;
    };
    feature_download(&fx, "films", "WWWW1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    let target = file(&files, &format!("{FILM}.mkv"))
        .destination
        .clone()
        .unwrap();
    // Something else stands at the name now: a new revision decides and names again.
    std::fs::create_dir_all(&target).unwrap();
    sqlx::query("UPDATE defined_libraries SET definition = $1, revision = revision + 1")
        .bind(definition(&fx, "films", "movie", "Films", true))
        .execute(fx.pool())
        .await
        .unwrap();
    let app = routes::router(fx.st.clone());
    let (status, _, view) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{}/use-current", row.id),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("decided", Some("Name in use"))
    );
    assert_eq!(file(&files, &format!("{FILM}.mkv")).state, "decided");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_download_changed_after_its_examination_is_examined_again() {
    let Some(fx) = fixture("import_changed").await else {
        return;
    };
    feature_download(&fx, "films", "XXXX1").await;
    settle(&fx.deps).await;
    let (_, files) = only(fx.pool()).await;
    let first = file(&files, &format!("{FILM}.mkv")).version.clone();
    let source = fx.downloads.join(FILM).join(format!("{FILM}.mkv"));
    let mut bytes = std::fs::read(&source).unwrap();
    bytes.extend_from_slice(&[0u8; 512]);
    std::fs::write(&source, bytes).unwrap();
    import::pass(&fx.deps).await.unwrap();
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("found", Some("Download changed"))
    );
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named");
    assert_ne!(file(&files, &format!("{FILM}.mkv")).version, first);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn without_the_placement_worker_every_file_waits_at_named_and_nothing_is_written() {
    let Some(fx) = fixture("import_readonly").await else {
        return;
    };
    feature_download(&fx, "films", "YYYY1").await;
    held(
        &fx,
        "Fixture Film (1999) {edition-Extended} [Bluray-1080p]-OLD.mkv",
    );
    let (downloads, movies) = (snapshot(&fx.downloads), snapshot(&fx.movies));
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_class.as_deref()),
        ("named", Some("no_placement_worker"))
    );
    assert!(
        files
            .iter()
            .filter(|f| f.kind == "video")
            .all(|f| f.state == "named")
    );
    assert_eq!(
        snapshot(&fx.downloads),
        downloads,
        "the download is as it was"
    );
    assert_eq!(snapshot(&fx.movies), movies, "the library is as it was");
    assert_eq!(kinds_after(fx.pool(), "act_requested").await, 0);
    let acts: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE action <> 'grab'")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    assert_eq!(acts, 0, "no act of placement exists");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn with_the_placement_worker_configured_the_files_wait_read_only() {
    let Some(fx) = fixture_with(
        "import_socket",
        &[(
            "SINGULARR_PLACEMENT_SOCKET",
            "/run/singularr/placement.sock",
        )],
    )
    .await
    else {
        return;
    };
    feature_download(&fx, "films", "ZZZZ1").await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("named", Some("Read-only"))
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn retry_and_cancel_answer_the_owner_and_the_keys_granted_imports() {
    let Some(fx) = fixture("import_routes").await else {
        return;
    };
    feature_download(&fx, "films", "ABAB1").await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    let app = routes::router(fx.st.clone());
    let at = |what: &str| format!("/api/v1/imports/{}/{what}", row.id);
    // A key without the grant reads the import and changes nothing.
    let (reader, _) = granted(&fx.st, "reader", Vec::new()).await;
    let (other, _) = granted(&fx.st, "other", vec![Grant::whole(Area::Processing)]).await;
    // A key of Acquire narrowed to a download client's action is no key granted imports.
    let (grabber, _) = granted(
        &fx.st,
        "grabber",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    let (imports, _) = granted(
        &fx.st,
        "imports",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["imports"])])],
    )
    .await;
    let (status, _, list) = call(
        &app,
        "GET",
        "/api/v1/imports?open=true",
        &[("authorization", reader.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["files"][0]["state"], "named");
    for key in [&reader, &other, &grabber] {
        for what in ["retry", "cancel", "use-current"] {
            let (status, _, problem) = call(
                &app,
                "POST",
                &at(what),
                &[("authorization", key.as_str())],
                None,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{what}: {problem}");
        }
    }
    // A page of another site posts with the owner's session: refused.
    for header in [
        ("origin", "https://elsewhere.example"),
        ("sec-fetch-site", "cross-site"),
    ] {
        let headers = [OWNER[0], header];
        let (status, _, problem) = call(&app, "POST", &at("cancel"), &headers, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{header:?}: {problem}");
    }
    assert_eq!(only(fx.pool()).await.0.state, "named");
    // The owner cancels; only the owner opens a canceled import again.
    let (status, _, view) = call(&app, "POST", &at("cancel"), OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        (view["state"].as_str(), view["status"].as_str()),
        (Some("cancelled"), Some("Canceled"))
    );
    let (status, _, view) = call(&app, "POST", &at("cancel"), OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{view}");
    let (status, _, view) = call(
        &app,
        "POST",
        &at("retry"),
        &[("authorization", imports.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{view}");
    let (status, _, view) = call(&app, "POST", &at("retry"), OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["state"], "found");
    // A retry asked again at once is refused.
    let (status, _, view) = call(&app, "POST", &at("retry"), OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{view}");
    settle(&fx.deps).await;
    assert_eq!(only(fx.pool()).await.0.state, "named");
    // A key granted imports cancels.
    let (status, _, view) = call(
        &app,
        "POST",
        &at("cancel"),
        &[("authorization", imports.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let actors: Vec<String> = sqlx::query_scalar(
        "SELECT actor FROM events WHERE kind IN ('import_closed', 'import_moved') ORDER BY id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    assert!(
        actors.iter().any(|a| a == "user:owner@example.com"),
        "{actors:?}"
    );
    assert!(actors.iter().any(|a| a.starts_with("key:")), "{actors:?}");
    let (status, _, _) = call(&app, "GET", "/api/v1/imports/999999", OWNER, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn the_activity_row_follows_its_import() {
    let Some(fx) = fixture("import_activity").await else {
        return;
    };
    feature_download(&fx, "films", "ACAC1").await;
    settle(&fx.deps).await;
    let app = routes::router(fx.st.clone());
    let row = queue_row(&app, "ACAC1").await;
    // The stop every import of this part makes needs nothing of the owner: Importing, Waiting
    // with its reason, no attention.
    assert_eq!(row["stage"], "importing");
    assert!(row["attention"].is_null(), "{row}");
    assert_eq!(row["import"]["status"], "Waiting");
    assert_eq!(
        row["import"]["reason"],
        "Needs the library placement worker"
    );
    assert_eq!(row["import"]["expected"], true, "{row}");
    let target = row["import"]["files"][0]["target"].as_str().unwrap();
    assert!(target.starts_with("Fixture Film (1999)"), "{target}");
    let steps = stages(&row);
    for stage in ["examined", "decided", "named", "waiting"] {
        assert!(steps.iter().any(|s| s == stage), "{steps:?}");
    }
    assert!(!steps.iter().any(|s| s == "attention"), "{steps:?}");
    let (status, _, summary) = call(&app, "GET", "/api/v1/summary", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["imports_attention"], 0, "{summary}");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_stop_the_owner_can_act_on_needs_attention() {
    let Some(fx) = fixture("import_attention").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", false).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    grab(&fx, &film("films", "ADAD1"), "confirmed", true).await;
    download(&fx, "ADAD1", "/elsewhere/Fixture", 1.0).await;
    settle(&fx.deps).await;
    let app = routes::router(fx.st.clone());
    let row = queue_row(&app, "ADAD1").await;
    assert_eq!(
        row["attention"]["reason"], "Download folder not mapped",
        "{row}"
    );
    assert_eq!(row["import"]["expected"], false, "{row}");
    assert!(stages(&row).iter().any(|s| s == "attention"), "{row}");
    let (status, _, summary) = call(&app, "GET", "/api/v1/summary", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["imports_attention"], 1, "{summary}");
    fx.db.drop_db().await;
}

/// A movie with a folder of its own among the library's gets its new folder there; one without
/// goes to the first with room.
#[tokio::test]
async fn a_title_with_its_own_folder_is_named_there() {
    let Some(fx) = fixture("import_own_folder").await else {
        return;
    };
    let root = fx.movies.display().to_string();
    std::fs::create_dir_all(fx.movies.join("Films 4K")).unwrap();
    let mut both = definition(&fx, "films", "movie", "Films", true);
    both["destinations"] =
        json!([{"root": root, "relative": "Films"}, {"root": root, "relative": "Films 4K"}]);
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES('films','films',$1)",
    )
    .bind(both)
    .execute(fx.pool())
    .await
    .unwrap();
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    grab(&fx, &film("films", "OWNF1"), "confirmed", true).await;
    download(&fx, "OWNF1", &fx.content(FILM), 1.0).await;
    sqlx::query(
        "INSERT INTO native_title_profiles(library_id,kind,tmdb_id,folder_root,folder_relative,set_by)
         VALUES('films','movie',4242,$1,'Films 4K','owner')",
    )
    .bind(&root)
    .execute(fx.pool())
    .await
    .unwrap();
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{files:?}");
    let at = files.iter().find_map(|f| f.destination.clone()).unwrap();
    assert!(at.starts_with(&format!("{root}/Films 4K/")), "{at}");
    fx.db.drop_db().await;
}
