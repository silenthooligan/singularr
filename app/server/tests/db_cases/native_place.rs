//! Native import, part 2 (GitHub #13): the first import into an empty slot. The placement worker
//! runs as its own process on the test's folders, the download root its staging root and the
//! destinations' roots its libraries. The workspace reads the libraries and writes nothing there:
//! every library entry of these tests is the worker's.
use super::native_import::{
    FILM, Fx, Grab, OWNER, SHOW, deps_of, download, feature_download, file, film, fixture_with,
    grab, kinds_after, library, only, queue_row, settle, stages, told, video,
};
use super::{Area, Folder, Grant, SINGULARR, StatusCode, call, granted, routes};
use serde_json::{Value, json};
use singularr::import;
use singularr_platform::placement::{Placement, socket};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

/// The placement worker as its own process, stopped when dropped.
pub(super) struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn socket_in(top: &Path) -> PathBuf {
    top.join("ipc").join("writer.sock")
}

/// Start the worker on these roots, its socket and roots file in `top`. A socket an earlier
/// worker left there is removed first.
pub(super) fn start(top: &Path, libraries: &[&Path], staging: &Path) -> Worker {
    start_with(top, libraries, &[staging])
}

/// The same, with several folders it reads from.
pub(super) fn start_with(top: &Path, libraries: &[&Path], staging: &[&Path]) -> Worker {
    let socket = socket_in(top);
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&socket);
    let roots = top.join("roots.json");
    let selected = json!({"libraries": libraries, "staging": staging});
    std::fs::write(&roots, selected.to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_singularrd"))
        .arg("placement-worker")
        .env_clear()
        .env("TOKIO_WORKER_THREADS", "1")
        .env("SINGULARR_PLACEMENT_CONFIG", &roots)
        .env("SINGULARR_PLACEMENT_SOCKET", &socket)
        .spawn()
        .unwrap();
    for _ in 0..150 {
        if socket.exists() {
            break;
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "the placement worker exited"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(socket.exists(), "the placement worker's socket");
    Worker(child)
}

/// A test's fixture with the placement worker configured and running: the movie and show roots
/// its libraries, the download root its staging root.
pub(super) async fn with_worker(name: &str) -> Option<(Fx, Folder, Worker)> {
    with_worker_and(name, &[]).await
}

/// The same, with more variables set.
pub(super) async fn with_worker_and(
    name: &str,
    extra: &[(&str, &str)],
) -> Option<(Fx, Folder, Worker)> {
    let top = Folder::new(&format!("{name}-worker"));
    let socket = socket_in(&top.0).display().to_string();
    let mut env = vec![("SINGULARR_PLACEMENT_SOCKET", socket.as_str())];
    env.extend_from_slice(extra);
    let fx = fixture_with(name, &env).await?;
    let worker = start(&top.0, &[&fx.movies, &fx.shows], &fx.downloads);
    Some((fx, top, worker))
}

/// The owner switches the worker's `place` on in Settings, Integrations.
pub(super) async fn switch_on(fx: &Fx) {
    let app = routes::router(fx.st.clone());
    let (status, _, detail) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/placement",
        OWNER,
        Some(r#"{"actions": {"place": "act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
}

/// The acts of placement: id, state, sends, error.
async fn place_acts(fx: &Fx) -> Vec<(i64, String, i32, Option<String>)> {
    sqlx::query_as("SELECT id, state, attempts, error FROM acts WHERE action = 'place' ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

/// What the outbox's send jobs do: every pending act of placement sent once.
async fn send_all(fx: &Fx) {
    let outbox = fx.st.outbox();
    for (id, state, _, _) in place_acts(fx).await {
        if state == "pending" {
            outbox.send(id).await.unwrap();
        }
    }
}

/// What the outbox's read jobs do: every sent or unknown act of placement read once.
async fn read_all(fx: &Fx) {
    let outbox = fx.st.outbox();
    for (id, state, sends, _) in place_acts(fx).await {
        if state == "sent" || state == "unknown" {
            outbox.confirm(id, sends, 1).await.unwrap();
        }
    }
}

pub(super) async fn deliver(fx: &Fx) {
    send_all(fx).await;
    read_all(fx).await;
}

/// The intent recorded on the file being placed, as it is sent.
async fn intent_of(fx: &Fx) -> Placement {
    let recorded: Value = sqlx::query_scalar(
        "SELECT placement FROM native_import_files WHERE placement IS NOT NULL ORDER BY import_id, ordinal LIMIT 1",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    serde_json::from_value(recorded).unwrap()
}

/// The placed files: destination, receipt, placed.
async fn placed(fx: &Fx) -> Vec<(String, Value)> {
    sqlx::query_as(
        "SELECT destination, receipt FROM native_import_files
          WHERE state = 'placed' AND placed_at IS NOT NULL AND receipt IS NOT NULL
          ORDER BY destination",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// The next pass looks at every import at once.
pub(super) async fn look_now(fx: &Fx) {
    sqlx::query("UPDATE native_imports SET next_look_at = NULL")
        .execute(fx.pool())
        .await
        .unwrap();
}

/// One entry as a library's or a client's reader sees it: name, bytes, mode, owner, group,
/// links, inode and modification time.
type Entry = (String, Vec<u8>, u32, u32, u32, u64, u64, i64, i64);

fn entry(path: &Path, name: String) -> Entry {
    let m = std::fs::symlink_metadata(path).unwrap();
    let bytes = if m.is_file() {
        std::fs::read(path).unwrap()
    } else {
        Vec::new()
    };
    let (mode, uid, gid, links) = (m.mode(), m.uid(), m.gid(), m.nlink());
    (
        name,
        bytes,
        mode,
        uid,
        gid,
        links,
        m.ino(),
        m.mtime(),
        m.mtime_nsec(),
    )
}

/// Every entry below a folder, the worker's journal left out.
pub(super) fn entries(dir: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let path = e.unwrap().path();
            if path.file_name().is_some_and(|n| n == ".singularr-recovery") {
                continue;
            }
            let name = path.strip_prefix(dir).unwrap().display().to_string();
            if path.is_dir() && !path.is_symlink() {
                stack.push(path.clone());
            }
            out.push(entry(&path, name));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The mode of a folder the worker makes below this one, of its own group.
fn as_open_as(folder: &Path) -> u32 {
    0o750 | (std::fs::metadata(folder).unwrap().mode() & 0o025)
}

/// The installed file is the worker's copy with one name, the library's: once its placement is
/// recorded, the journal keeps no second name of it, so a file deleted from the library frees
/// its space.
fn installed_by_the_worker(root: &Path, receipt: &Value) {
    let path = Path::new(receipt["path"].as_str().unwrap());
    let ready = root
        .join(".singularr-recovery")
        .join(receipt["id"].as_str().unwrap())
        .join("ready");
    assert_eq!(std::fs::metadata(path).unwrap().nlink(), 1, "{path:?}");
    assert!(!ready.exists(), "{ready:?}");
}

/// The act of placement of the file whose name holds `part`, the latest.
async fn act_named(fx: &Fx, part: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT id FROM acts WHERE action = 'place' AND request->>'name' LIKE $1
          ORDER BY id DESC LIMIT 1",
    )
    .bind(format!("%{part}%"))
    .fetch_one(fx.pool())
    .await
    .unwrap()
}

/// The intent an act carries, as it is sent.
async fn intent_in(fx: &Fx, act: i64) -> Placement {
    let request: Value = sqlx::query_scalar("SELECT request FROM acts WHERE id = $1")
        .bind(act)
        .fetch_one(fx.pool())
        .await
        .unwrap();
    serde_json::from_value(request["placement"].clone()).unwrap()
}

/// An act's state and sends.
pub(super) async fn act_state(fx: &Fx, act: i64) -> (String, i32) {
    sqlx::query_as("SELECT state, attempts FROM acts WHERE id = $1")
        .bind(act)
        .fetch_one(fx.pool())
        .await
        .unwrap()
}

/// The outbox's jobs of an act have ended: none queued or running.
async fn jobs_ended(fx: &Fx, act: i64) {
    sqlx::query(
        "UPDATE jobs SET state = 'cancelled', finished_at = now()
          WHERE (payload->>'act')::bigint = $1 AND state IN ('queued', 'running')",
    )
    .bind(act)
    .execute(fx.pool())
    .await
    .unwrap();
}

/// A download's file grown by `by` bytes: its version changes.
pub(super) fn grow(path: &Path, by: usize) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    bytes.extend(std::iter::repeat_n(0u8, by));
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// A placed file rewritten in its middle, its size kept: another tool changed it in place.
pub(super) fn rewrite(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    let at = bytes.len() / 2;
    for b in &mut bytes[at..at + 64] {
        *b = !*b;
    }
    std::fs::write(path, &bytes).unwrap();
}

/// An episode of the season pack in the download.
pub(super) fn episode_name(n: u32) -> String {
    format!("Fixture.Show.S01E0{n}.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv")
}

/// A season pack of `n` episodes, grabbed for all of them and complete.
async fn season_pack(fx: &Fx, hash: &str, n: u32) {
    library(fx, "series", "show", "Series", true).await;
    for e in 1..=n {
        video(&fx.downloads.join(SHOW).join(episode_name(e)));
    }
    let episodes = (1..=n).map(|e| e as i32).collect();
    grab(
        fx,
        &Grab {
            episodes,
            ..show_grab(hash)
        },
        "confirmed",
        true,
    )
    .await;
    download(fx, hash, &fx.content(SHOW), 1.0).await;
}

pub(super) fn show_grab(hash: &str) -> Grab<'_> {
    Grab {
        library: "series",
        kind: "show",
        tmdb: 4343,
        title: "Fixture Show",
        year: 2001,
        season: Some(1),
        episodes: vec![2],
        edition: None,
        release: SHOW,
        hash,
    }
}

#[tokio::test]
async fn a_movie_and_one_episode_of_a_season_pack_are_copied_into_empty_slots() {
    let Some((fx, _top, _worker)) = with_worker("place_both").await else {
        return;
    };
    switch_on(&fx).await;
    let movie_act = feature_download(&fx, "films", "PAPA1").await;
    library(&fx, "series", "show", "Series", true).await;
    for n in 1..=3 {
        video(&fx.downloads.join(SHOW).join(format!(
            "Fixture.Show.S01E0{n}.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv"
        )));
    }
    let season = fx
        .shows
        .join("Series/Fixture Show (2001) {tvdb-74343}/Season 01");
    let neighbor = season.join("Fixture Show (2001) - S01E01 - Episode 1 [WEBDL-1080p]-OLD.mkv");
    video(&neighbor);
    let episode_act = grab(&fx, &show_grab("PAPA2"), "confirmed", true).await;
    download(&fx, "PAPA2", &fx.content(SHOW), 1.0).await;
    let (downloads, held) = (
        entries(&fx.downloads),
        entry(&neighbor, String::from("E01")),
    );
    settle(&fx.deps).await;
    deliver(&fx).await;
    settle(&fx.deps).await;
    let files = placed(&fx).await;
    assert_eq!(files.len(), 2, "{files:?}");
    let film = fx.downloads.join(FILM).join(format!("{FILM}.mkv"));
    let episode = fx
        .downloads
        .join(SHOW)
        .join("Fixture.Show.S01E02.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv");
    for (destination, receipt) in &files {
        assert_eq!(receipt["path"], destination.as_str(), "{receipt}");
        let (root, source) = if destination.starts_with(&fx.movies.display().to_string()) {
            (&fx.movies, &film)
        } else {
            (&fx.shows, &episode)
        };
        assert_eq!(
            std::fs::read(destination).unwrap(),
            std::fs::read(source).unwrap(),
            "{destination}"
        );
        installed_by_the_worker(root, receipt);
    }
    // The movie's title folder, made by the worker: as open as the library's, its group.
    let title = Path::new(&files[0].0).parent().unwrap().to_path_buf();
    assert!(title.starts_with(&fx.movies), "{title:?}");
    assert_eq!(
        std::fs::metadata(&title).unwrap().mode() & 0o777,
        as_open_as(&fx.movies),
        "{title:?}"
    );
    assert!(files[1].0.starts_with(&season.display().to_string()));
    // The download and the neighboring episode are as they were, entry for entry.
    assert_eq!(
        entries(&fx.downloads),
        downloads,
        "the download is as it was"
    );
    assert_eq!(entry(&neighbor, String::from("E01")), held);
    assert_eq!(
        std::fs::read_dir(&season).unwrap().count(),
        2,
        "the neighbor and the new episode"
    );
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 2);
    let mut said = told(fx.pool()).await;
    said.sort();
    let shared = ["Quality: WEBDL-1080p", "Release group: GRP"].map(String::from);
    let with = |first: &str| [vec![first.to_string()], shared.to_vec()].concat();
    assert_eq!(
        said,
        [
            ("file.added", with("Episode: S01E02")),
            ("file.added", shared.to_vec())
        ],
        "one message for each download"
    );
    let states: Vec<String> = sqlx::query_scalar("SELECT state FROM native_imports ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap();
    assert_eq!(states, ["placed", "placed"], "open for the media server");
    // While the media server has not listed the videos, verify each placement
    // by the worker receipt and sampled content. Only the test writes captions.
    let titles: i64 =
        sqlx::query_scalar("SELECT count(*) FROM titles WHERE tmdb_id IN (4242,4343)")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_eq!(titles, 0);
    let app = routes::router(fx.st.clone());
    let (reader, _) = granted(&fx.st, "Library only", vec![Grant::whole(Area::Library)]).await;
    let (operator, _) = granted(
        &fx.st,
        "Library and downloads",
        vec![Grant::whole(Area::Library), Grant::whole(Area::Acquire)],
    )
    .await;
    for (kind, tmdb, destination, act) in [
        ("movie", 4242, &files[0].0, movie_act),
        ("show", 4343, &files[1].0, episode_act),
    ] {
        let path = format!("/api/v1/metadata/titles/{kind}/{tmdb}");
        let caption = Path::new(destination).with_extension("en.forced.sdh.srt");
        std::fs::write(&caption, b"fixture").unwrap();
        let answer = super::get_ok(&app, &path).await;
        let placed = &answer["placedFiles"];
        assert_eq!(placed.as_array().map(Vec::len), Some(1), "{answer}");
        assert_eq!(placed[0]["deliveryAct"], act);
        let (status, _, limited) = call(
            &app,
            "GET",
            &path,
            &[("authorization", operator.as_str())],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(limited["placedFiles"][0]["fileName"], placed[0]["fileName"]);
        assert!(limited["placedFiles"][0].get("deliveryAct").is_none());
        assert_eq!(
            placed[0]["sidecars"]["tracks"],
            json!([{"language":"en","codec":"srt","forced":true,"sdh":true}])
        );
        let (status, _, body) = call(
            &app,
            "GET",
            &path,
            &[("authorization", reader.as_str())],
            None,
        )
        .await;
        assert!(matches!(status, StatusCode::OK | StatusCode::FORBIDDEN));
        assert!(body["placedFiles"].is_null());
        std::fs::remove_file(caption).unwrap();
        let refreshed = super::get_ok(&app, &path).await;
        assert_eq!(refreshed["placedFiles"][0]["sidecars"]["tracks"], json!([]));
    }
    let acts = place_acts(&fx).await;
    assert_eq!(acts.len(), 2);
    assert!(
        acts.iter().all(|a| a.1 == "confirmed" && a.2 == 1),
        "{acts:?}"
    );
    fx.db.drop_db().await;
}

/// A run takes an import through every step that waits for nothing. It stops at the worker and at a
/// wait, which it looks at once.
#[tokio::test]
async fn one_run_takes_a_download_to_the_worker_and_one_more_to_placed() {
    let Some((fx, _top, _worker)) = with_worker("place_one_run").await else {
        return;
    };
    feature_download(&fx, "films", "PAPB1").await;
    let state = async || only(fx.pool()).await.0;
    // Not switched on: named, and waiting for the owner.
    let first = import::run(&fx.deps).await.unwrap();
    let row = state().await;
    assert_eq!((first.started, row.state.as_str()), (1, "named"), "{row:?}");
    assert_eq!(row.wait_class.as_deref(), Some("read_only"), "{row:?}");
    assert_eq!(import::run(&fx.deps).await.unwrap().moved, 0);
    switch_on(&fx).await;
    import::run(&fx.deps).await.unwrap();
    assert_eq!(state().await.state, "placing");
    assert_eq!(place_acts(&fx).await.len(), 1);
    // The worker has it: another run changes nothing.
    import::run(&fx.deps).await.unwrap();
    assert_eq!(state().await.state, "placing");
    deliver(&fx).await;
    import::run(&fx.deps).await.unwrap();
    assert_eq!(state().await.state, "placed");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_worker_started_again_after_the_placement_answers_the_same_receipt() {
    let Some((fx, top, worker)) = with_worker("place_restart").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "RERE1").await;
    settle(&fx.deps).await;
    deliver(&fx).await;
    settle(&fx.deps).await;
    let first = placed(&fx).await;
    assert_eq!(first.len(), 1);
    let before = entries(&fx.movies);
    drop(worker);
    let _worker = start(&top.0, &[&fx.movies, &fx.shows], &fx.downloads);
    look_now(&fx).await;
    settle(&deps_of(&fx.st)).await;
    let again = socket::receipt(&socket_in(&top.0), &intent_of(&fx).await)
        .unwrap()
        .expect("a receipt");
    assert_eq!(serde_json::to_value(&again).unwrap(), first[0].1);
    assert_eq!(placed(&fx).await, first);
    assert_eq!(entries(&fx.movies), before, "one file, as placed");
    assert_eq!(place_acts(&fx).await.len(), 1);
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_crash_at_each_point_leaves_one_file_and_one_receipt() {
    let Some((fx, top, _worker)) = with_worker("place_crash").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "CRCR1").await;
    settle(&fx.deps).await;
    // After the intent and its act, before the send: a process started again makes no second
    // act, and nothing is in the library yet.
    let before = entries(&fx.movies);
    settle(&deps_of(&fx.st)).await;
    let acts = place_acts(&fx).await;
    assert_eq!(acts.len(), 1, "{acts:?}");
    assert_eq!(acts[0].1, "pending");
    assert_eq!(entries(&fx.movies), before);
    // After the send, its answer lost: the worker placed the file and the act is still pending.
    let intent = intent_of(&fx).await;
    let receipt = socket::submit(&socket_in(&top.0), &intent).unwrap();
    look_now(&fx).await;
    settle(&deps_of(&fx.st)).await;
    assert!(
        placed(&fx).await.is_empty(),
        "not recorded before the act says so"
    );
    // The outbox sends the same intent: the worker answers the same receipt. Then the process
    // stops after the worker placed the file, before the read.
    send_all(&fx).await;
    look_now(&fx).await;
    settle(&deps_of(&fx.st)).await;
    // The read confirms it; the process stops before the workspace's record; the next one
    // records it once.
    read_all(&fx).await;
    let acts = place_acts(&fx).await;
    assert_eq!(acts.len(), 1);
    assert_eq!(acts[0].1, "confirmed", "{acts:?}");
    look_now(&fx).await;
    settle(&deps_of(&fx.st)).await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    let files = placed(&fx).await;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, serde_json::to_value(&receipt).unwrap());
    installed_by_the_worker(&fx.movies, &files[0].1);
    let title = Path::new(&files[0].0).parent().unwrap();
    assert_eq!(std::fs::read_dir(title).unwrap().count(), 1, "one file");
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_unknown_placement_the_worker_never_took_is_sent_again_and_placed() {
    let Some((fx, _top, _worker)) = with_worker("place_unknown").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "UNUN1").await;
    settle(&fx.deps).await;
    // The send's answer was lost before the worker took the intent, and the outbox's reads all
    // ended unseen, the plan's hour over: the act is unknown, its slot held, no job of the
    // outbox's works on it, and the worker never had it.
    let id = place_acts(&fx).await[0].0;
    jobs_ended(&fx, id).await;
    sqlx::query(
        "UPDATE acts SET state = 'unknown', attempts = 1, sent_at = now() - interval '2 hours'
          WHERE id = $1",
    )
    .bind(id)
    .execute(fx.pool())
    .await
    .unwrap();
    let before = entries(&fx.movies);
    look_now(&fx).await;
    settle(&fx.deps).await;
    // The pass reads `Absent`: the outbox's last read sends the same intent again.
    let acts = place_acts(&fx).await;
    assert_eq!(acts.len(), 1, "{acts:?}");
    assert_eq!(acts[0].1, "pending", "{acts:?}");
    assert_eq!(entries(&fx.movies), before, "nothing placed by the read");
    deliver(&fx).await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    let files = placed(&fx).await;
    assert_eq!(files.len(), 1, "{files:?}");
    installed_by_the_worker(&fx.movies, &files[0].1);
    let acts = place_acts(&fx).await;
    assert_eq!(
        (acts[0].1.as_str(), acts[0].2),
        ("confirmed", 2),
        "{acts:?}"
    );
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn with_write_access_off_the_file_waits_read_only_and_nothing_is_written() {
    let Some((fx, _top, _worker)) = with_worker("place_readonly").await else {
        return;
    };
    feature_download(&fx, "films", "RORO1").await;
    let before = (entries(&fx.movies), entries(&fx.downloads));
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("named", Some("Read-only"))
    );
    assert_eq!(file(&files, &format!("{FILM}.mkv")).state, "named");
    assert_eq!((entries(&fx.movies), entries(&fx.downloads)), before);
    assert!(place_acts(&fx).await.is_empty());
    // The owner can switch it on: the stop needs attention.
    let app = routes::router(fx.st.clone());
    let row = queue_row(&app, "RORO1").await;
    assert_eq!(row["import"]["reason"], "Read-only");
    assert_eq!(row["import"]["expected"], false, "{row}");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_configured_worker_that_does_not_answer_holds_the_file_before_any_act() {
    let Some((fx, _top, worker)) = with_worker("place_offline").await else {
        return;
    };
    switch_on(&fx).await;
    drop(worker);
    feature_download(&fx, "films", "OFOF1").await;
    let before = entries(&fx.movies);
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("named", Some("Placement worker offline"))
    );
    assert!(place_acts(&fx).await.is_empty());
    assert_eq!(entries(&fx.movies), before);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_download_changed_after_its_examination_is_examined_again_and_placed_as_it_is() {
    let Some((fx, _top, _worker)) = with_worker("place_changed").await else {
        return;
    };
    feature_download(&fx, "films", "CHCH1").await;
    settle(&fx.deps).await;
    let source = fx.downloads.join(FILM).join(format!("{FILM}.mkv"));
    let grow = |by: usize| {
        let mut bytes = std::fs::read(&source).unwrap();
        bytes.extend(std::iter::repeat_n(0u8, by));
        std::fs::write(&source, &bytes).unwrap();
        bytes
    };
    // Changed before the act: examined again, no act.
    grow(512);
    switch_on(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("found", Some("Download changed"))
    );
    assert!(place_acts(&fx).await.is_empty());
    // Changed after the act's intent, before its send: the send refuses it, nothing is placed,
    // and the import examines the download again.
    settle(&fx.deps).await;
    assert_eq!(place_acts(&fx).await.len(), 1);
    let bytes = grow(256);
    deliver(&fx).await;
    let acts = place_acts(&fx).await;
    assert_eq!(acts[0].1, "failed", "{acts:?}");
    assert_eq!(acts[0].3.as_deref(), Some("Download changed"));
    assert!(placed(&fx).await.is_empty());
    look_now(&fx).await;
    settle(&fx.deps).await;
    deliver(&fx).await;
    settle(&fx.deps).await;
    let files = placed(&fx).await;
    assert_eq!(files.len(), 1, "{:?}", place_acts(&fx).await);
    assert_eq!(std::fs::read(&files[0].0).unwrap(), bytes);
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_slot_taken_after_the_name_is_never_written() {
    let Some((fx, _top, _worker)) = with_worker("place_taken").await else {
        return;
    };
    feature_download(&fx, "films", "TATA1").await;
    settle(&fx.deps).await;
    let (_, files) = only(fx.pool()).await;
    let target = PathBuf::from(
        file(&files, &format!("{FILM}.mkv"))
            .destination
            .clone()
            .unwrap(),
    );
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"a file of the owner's").unwrap();
    switch_on(&fx).await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    deliver(&fx).await;
    settle(&fx.deps).await;
    assert_eq!(std::fs::read(&target).unwrap(), b"a file of the owner's");
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.wait_reason.as_deref(), Some("Name in use"), "{row:?}");
    assert!(place_acts(&fx).await.is_empty());
    assert!(placed(&fx).await.is_empty());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn the_worker_check_refuses_a_library_or_a_download_outside_its_roots() {
    let Some((fx, top, worker)) = with_worker("place_roots").await else {
        return;
    };
    switch_on(&fx).await;
    // The worker selects the show root alone: the movie's destination is outside its libraries.
    drop(worker);
    let worker = start(&top.0, &[&fx.shows], &fx.downloads);
    feature_download(&fx, "films", "ROOT1").await;
    let before = (entries(&fx.movies), entries(&fx.downloads));
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("named", Some("Library folder unavailable"))
    );
    // Its staging root is another folder: the download is outside it.
    drop(worker);
    let elsewhere = top.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let _worker = start(&top.0, &[&fx.movies, &fx.shows], &elsewhere);
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("named", Some("Download folder not mapped"))
    );
    assert!(place_acts(&fx).await.is_empty());
    assert_eq!((entries(&fx.movies), entries(&fx.downloads)), before);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_keys_grab_is_placed_only_with_the_acquire_grant_narrowed_to_place() {
    let Some((fx, _top, _worker)) = with_worker("place_keys").await else {
        return;
    };
    switch_on(&fx).await;
    let (_, plain) = granted(
        &fx.st,
        "grabber",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    let (_, placer) = granted(
        &fx.st,
        "placer",
        vec![Grant::only(
            Area::Acquire,
            &[("qbittorrent", &["grab"]), ("placement", &["place"])],
        )],
    )
    .await;
    // Two libraries of movies, a download for each, grabbed by each key.
    for (id, folder, hash, key, name) in [
        ("plain", "Plain", "KEYA1", plain, "grabber"),
        ("placer", "Placer", "KEYB1", placer, "placer"),
    ] {
        std::fs::create_dir_all(fx.movies.join(folder)).unwrap();
        library(&fx, id, "movie", folder, true).await;
        let release = format!("{hash}/{FILM}");
        video(&fx.downloads.join(&release).join(format!("{FILM}.mkv")));
        let act = grab(&fx, &film(id, hash), "confirmed", true).await;
        sqlx::query("UPDATE acts SET actor = $1 WHERE id = $2")
            .bind(format!("key:{key}:{name}"))
            .bind(act)
            .execute(fx.pool())
            .await
            .unwrap();
        download(&fx, hash, &fx.content(&release), 1.0).await;
    }
    let before = entries(&fx.movies.join("Plain"));
    settle(&fx.deps).await;
    deliver(&fx).await;
    settle(&fx.deps).await;
    let files = placed(&fx).await;
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].0.contains("/Placer/"), "{files:?}");
    assert_eq!(entries(&fx.movies.join("Plain")), before, "nothing placed");
    let waits: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT library_id, wait_reason FROM native_imports WHERE library_id = 'plain'",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    assert_eq!(
        waits,
        [(
            String::from("plain"),
            Some(String::from("Not in the key's grants"))
        )]
    );
    // The owner's acts were placed in the tests above; the acts here carry each key.
    let actors: Vec<String> =
        sqlx::query_scalar("SELECT actor FROM acts WHERE action = 'place' ORDER BY id")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    assert_eq!(actors, [format!("key:{placer}:placer")]);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn the_activity_row_moves_through_placing_and_placed() {
    let Some((fx, _top, _worker)) = with_worker("place_activity").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "ACPL1").await;
    settle(&fx.deps).await;
    let app = routes::router(fx.st.clone());
    let row = queue_row(&app, "ACPL1").await;
    assert_eq!(row["stage"], "importing");
    assert_eq!(row["import"]["status"], "Importing", "{row}");
    assert!(row["attention"].is_null(), "{row}");
    let f = &row["import"]["files"][0];
    assert_eq!(
        (f["state"].as_str(), f["result"].as_str()),
        (Some("placing"), Some("Placing")),
        "{f}"
    );
    assert!(stages(&row).iter().any(|s| s == "placing"), "{row}");
    // Once its act is asked, the import goes on: Retry looks again, nothing cancels it.
    assert_eq!(row["import"]["actions"], json!(["retry"]), "{row}");
    let id = only(fx.pool()).await.0.id;
    for refused in ["cancel", "use-current"] {
        let (status, _, answer) = call(
            &app,
            "POST",
            &format!("/api/v1/imports/{id}/{refused}"),
            OWNER,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}: {answer}");
    }
    deliver(&fx).await;
    settle(&fx.deps).await;
    let row = queue_row(&app, "ACPL1").await;
    assert_eq!(row["stage"], "importing");
    assert_eq!(row["import"]["status"], "Importing");
    assert!(row["attention"].is_null(), "{row}");
    let f = &row["import"]["files"][0];
    assert_eq!(
        (f["state"].as_str(), f["result"].as_str()),
        (Some("placed"), Some("Placed")),
        "{f}"
    );
    assert_eq!(f["mode"], "Copy");
    let source = f["source"].as_str().unwrap();
    assert!(source.ends_with(&format!("{FILM}.mkv")), "{source}");
    let destination = f["destination"].as_str().unwrap();
    assert!(
        destination.starts_with(&fx.movies.display().to_string()),
        "{destination}"
    );
    assert_eq!(f["receipt"]["path"], destination);
    assert!(stages(&row).iter().any(|s| s == "placed"), "{row}");
    assert_eq!(
        row["import"]["actions"],
        json!([]),
        "a placed file is the library's"
    );
    // The import's own route says the same.
    let (status, _, view) = call(
        &app,
        "GET",
        &format!("/api/v1/imports/{}", only(fx.pool()).await.0.id),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["files"][0]["receipt"], f["receipt"]);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_changed_episode_marks_only_itself_while_its_siblings_are_placed() {
    let Some((fx, top, _worker)) = with_worker("place_siblings").await else {
        return;
    };
    switch_on(&fx).await;
    season_pack(&fx, "SIBL1", 3).await;
    settle(&fx.deps).await;
    let outbox = fx.st.outbox();
    let (e1, e2, e3) = (
        act_named(&fx, "S01E01").await,
        act_named(&fx, "S01E02").await,
        act_named(&fx, "S01E03").await,
    );
    // E01 placed and confirmed; E02 sent, its copy still under way; E03's download grown
    // before its send, which refuses it as changed.
    outbox.send(e1).await.unwrap();
    outbox.confirm(e1, 1, 1).await.unwrap();
    sqlx::query("UPDATE acts SET state = 'sent', attempts = 1, sent_at = now() WHERE id = $1")
        .bind(e2)
        .execute(fx.pool())
        .await
        .unwrap();
    let grown = grow(&fx.downloads.join(SHOW).join(episode_name(3)), 256);
    outbox.send(e3).await.unwrap();
    assert_eq!(act_state(&fx, e3).await.0, "failed");
    look_now(&fx).await;
    settle(&fx.deps).await;
    // The import waits for E02: E01 stands placed with its receipt, E03 alone goes back.
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "placing", "{row:?} {files:?}");
    let first = file(&files, &episode_name(1)).clone();
    assert_eq!(first.state, "placed", "{first:?}");
    assert!(first.receipt.is_some(), "{first:?}");
    let second = file(&files, &episode_name(2));
    assert_eq!(
        (second.state.as_str(), second.act_id),
        ("placing", Some(e2))
    );
    let third = file(&files, &episode_name(3));
    assert_eq!(
        (third.state.as_str(), third.reason.as_deref()),
        ("named", Some("Download changed"))
    );
    // E02's copy lands and its read confirms it: it is recorded, then E03 is examined again
    // as it is now and placed beside the others.
    socket::submit(&socket_in(&top.0), &intent_in(&fx, e2).await).unwrap();
    read_all(&fx).await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    deliver(&fx).await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "placed", "{row:?} {files:?}");
    assert_eq!(placed(&fx).await.len(), 3, "{files:?}");
    let kept = file(&files, &episode_name(1));
    assert_eq!(
        (kept.ordinal, &kept.receipt, kept.placed_at),
        (first.ordinal, &first.receipt, first.placed_at)
    );
    let third = file(&files, &episode_name(3));
    let placed_bytes = std::fs::read(third.destination.as_deref().unwrap()).unwrap();
    assert_eq!(placed_bytes, grown);
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 3);
    let said = told(fx.pool()).await;
    assert_eq!(said.len(), 1, "one message for the pack: {said:?}");
    assert_eq!(said[0].0, "file.added");
    assert!(said[0].1.iter().any(|f| f == "Files: 3"), "{said:?}");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_placed_episode_that_differs_fails_the_import_once_its_sibling_is_placed() {
    let Some((fx, top, _worker)) = with_worker("place_sibling_differs").await else {
        return;
    };
    switch_on(&fx).await;
    season_pack(&fx, "DIFF1", 2).await;
    settle(&fx.deps).await;
    let outbox = fx.st.outbox();
    let (e1, e2) = (
        act_named(&fx, "S01E01").await,
        act_named(&fx, "S01E02").await,
    );
    outbox.send(e1).await.unwrap();
    outbox.confirm(e1, 1, 1).await.unwrap();
    sqlx::query("UPDATE acts SET state = 'sent', attempts = 1, sent_at = now() WHERE id = $1")
        .bind(e2)
        .execute(fx.pool())
        .await
        .unwrap();
    // Another tool rewrites E01 in place before it is read back.
    let (_, files) = only(fx.pool()).await;
    rewrite(Path::new(
        file(&files, &episode_name(1))
            .destination
            .as_deref()
            .unwrap(),
    ));
    look_now(&fx).await;
    settle(&fx.deps).await;
    // E02 still in hand: the import waits for it.
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "placing", "{row:?} {files:?}");
    let first = file(&files, &episode_name(1));
    assert_eq!(
        (first.state.as_str(), first.reason.as_deref()),
        ("placing", Some("Placed file differs"))
    );
    socket::submit(&socket_in(&top.0), &intent_in(&fx, e2).await).unwrap();
    read_all(&fx).await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    // E02 recorded, then the import fails on E01, E02's record kept.
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("failed", Some("Placed file differs")),
        "{files:?}"
    );
    let second = file(&files, &episode_name(2));
    assert_eq!(second.state, "placed");
    assert!(second.receipt.is_some());
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_placed_file_that_reads_back_otherwise_fails_its_import() {
    let Some((fx, _top, _worker)) = with_worker("place_read_back").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "RBRB1").await;
    settle(&fx.deps).await;
    deliver(&fx).await;
    // After the worker's answer, before the read back: one sampled block rewritten, the size
    // kept.
    let (_, files) = only(fx.pool()).await;
    let slot = file(&files, &format!("{FILM}.mkv"))
        .destination
        .clone()
        .unwrap();
    rewrite(Path::new(&slot));
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("failed", Some("Placed file differs"))
    );
    assert!(placed(&fx).await.is_empty());
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 0);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn with_the_sync_off_a_placement_is_held_and_nothing_is_written() {
    let Some((fx, _top, _worker)) = with_worker("place_sync_off").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "SYOF1").await;
    settle(&fx.deps).await;
    let before = entries(&fx.movies);
    let id = place_acts(&fx).await[0].0;
    let off = singularr::lifecycle::jobs::outbox(fx.pool(), &fx.st.journal, &fx.st.engines, false);
    off.send(id).await.unwrap();
    let act = singularr::core::outbox::act(fx.pool(), id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            act.state.as_str(),
            act.error_class.as_deref(),
            act.error.as_deref()
        ),
        ("failed", Some("sync_off"), Some("Integration sync is off"))
    );
    assert_eq!(entries(&fx.movies), before, "nothing placed");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_unknown_placement_is_read_again_only_once_the_outbox_s_reads_are_over() {
    let Some((fx, _top, _worker)) = with_worker("place_reads").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "RDRD1").await;
    settle(&fx.deps).await;
    let id = place_acts(&fx).await[0].0;
    jobs_ended(&fx, id).await;
    // Unknown 20 seconds after its send, the worker without its intent: the pass reads nothing.
    sqlx::query(
        "UPDATE acts SET state = 'unknown', attempts = 1, sent_at = now() - interval '20 seconds'
          WHERE id = $1",
    )
    .bind(id)
    .execute(fx.pool())
    .await
    .unwrap();
    let before = entries(&fx.movies);
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    assert_eq!(act_state(&fx, id).await, (String::from("unknown"), 1));
    // Past the plan's hour, with a read of the outbox's still queued: that read is the one.
    fx.st.outbox().confirm(id, 1, 1).await.unwrap();
    sqlx::query("UPDATE acts SET sent_at = now() - interval '2 hours' WHERE id = $1")
        .bind(id)
        .execute(fx.pool())
        .await
        .unwrap();
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    assert_eq!(act_state(&fx, id).await, (String::from("unknown"), 1));
    // Its reads over: the pass reads the worker's `Absent`, and the outbox sends it again.
    jobs_ended(&fx, id).await;
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    assert_eq!(act_state(&fx, id).await, (String::from("pending"), 1));
    assert_eq!(entries(&fx.movies), before, "nothing placed by the reads");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_destination_folder_gone_after_the_name_is_never_made() {
    let Some((fx, _top, _worker)) = with_worker("place_lost").await else {
        return;
    };
    library(&fx, "lost", "movie", "Lost", true).await;
    let lost = fx.movies.join("Lost");
    std::fs::create_dir_all(&lost).unwrap();
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    grab(&fx, &film("lost", "LOST1"), "confirmed", true).await;
    download(&fx, "LOST1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    assert_eq!(only(fx.pool()).await.0.state, "named");
    // The library's destination folder goes before the placement: two folders are missing
    // where the name makes one, and neither is made.
    std::fs::remove_dir(&lost).unwrap();
    switch_on(&fx).await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("named", Some("Library folder unavailable"))
    );
    assert!(place_acts(&fx).await.is_empty());
    assert!(!lost.exists());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_show_s_folder_and_its_season_folder_are_both_made_for_its_first_episode() {
    let Some((fx, _top, _worker)) = with_worker("place_two_folders").await else {
        return;
    };
    switch_on(&fx).await;
    library(&fx, "series", "show", "Series", true).await;
    video(&fx.downloads.join(SHOW).join(episode_name(2)));
    grab(&fx, &show_grab("TWTW1"), "confirmed", true).await;
    download(&fx, "TWTW1", &fx.content(SHOW), 1.0).await;
    settle(&fx.deps).await;
    deliver(&fx).await;
    settle(&fx.deps).await;
    let files = placed(&fx).await;
    assert_eq!(files.len(), 1, "{files:?}");
    let installed = Path::new(&files[0].0);
    let season = installed.parent().unwrap();
    let show = season.parent().unwrap();
    assert_eq!(show.parent(), Some(fx.shows.join("Series").as_path()));
    // Both made by the worker: as open as the library's folder, in the group of its file.
    let group = std::fs::metadata(installed).unwrap().gid();
    for folder in [show, season] {
        let made = std::fs::metadata(folder).unwrap();
        assert_eq!(
            (made.mode() & 0o7777, made.gid()),
            (as_open_as(&fx.shows), group),
            "{folder:?}"
        );
    }
    let journaled: Vec<String> = serde_json::from_slice(
        &std::fs::read(
            fx.shows
                .join(".singularr-recovery")
                .join(files[0].1["id"].as_str().unwrap())
                .join("folders.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        journaled,
        [
            show.file_name().unwrap().to_str().unwrap(),
            season.file_name().unwrap().to_str().unwrap()
        ]
    );
    installed_by_the_worker(&fx.shows, &files[0].1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_slot_taken_between_the_check_and_the_link_is_never_written() {
    let Some((fx, _top, _worker)) = with_worker("place_race").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "RACE1").await;
    settle(&fx.deps).await;
    // The act is enqueued after the worker's check; then the owner's file takes the slot.
    let (_, files) = only(fx.pool()).await;
    let target = PathBuf::from(
        file(&files, &format!("{FILM}.mkv"))
            .destination
            .clone()
            .unwrap(),
    );
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"a file of the owner's").unwrap();
    deliver(&fx).await;
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    // The owner's file stands. The worker's own words are the act's; the file reads the
    // import's.
    assert_eq!(std::fs::read(&target).unwrap(), b"a file of the owner's");
    assert_eq!(
        std::fs::read_dir(target.parent().unwrap()).unwrap().count(),
        1
    );
    let acts = place_acts(&fx).await;
    assert_eq!(acts.len(), 1, "{acts:?}");
    assert_eq!(
        (acts[0].1.as_str(), acts[0].3.as_deref()),
        ("failed", Some("recovery requires an empty library slot"))
    );
    let (_, files) = only(fx.pool()).await;
    let f = file(&files, &format!("{FILM}.mkv"));
    assert_eq!(
        (f.state.as_str(), f.reason.as_deref()),
        ("decided", Some("Name in use"))
    );
    // Nothing of the copy is left in the journal.
    let intent = intent_of(&fx).await;
    let job = fx
        .movies
        .join(".singularr-recovery")
        .join(intent.id.to_string());
    assert!(!job.join("ready").exists());
    assert!(!job.join("output.tmp").exists());
    assert!(placed(&fx).await.is_empty());
    fx.db.drop_db().await;
}

/// Startup prunes retired integrations before the import pass reads its
/// own access book. A socket is listed separately from remote clients.
#[tokio::test]
async fn restart_keeps_placement_only_while_the_worker_is_listed() {
    use singularr::api::state::prune_unconfigured;

    let Some(fx) = fixture_with(
        "place_restart",
        &[
            ("SINGULARR_PLACEMENT_SOCKET", "/run/fixture/worker.sock"),
            ("QBIT_URL", "http://downloads.example:8080"),
        ],
    )
    .await
    else {
        return;
    };
    let config = &fx.st.config;
    let journal = &fx.st.journal;
    assert!(!config.integrations.is_empty());
    let fresh = || deps_of(&fx.st).access;
    let initial = fresh();
    initial.load(fx.pool()).await.unwrap();
    assert!(!initial.allows("placement", "place"));

    switch_on(&fx).await;
    let kept = prune_unconfigured(fx.pool(), journal, config)
        .await
        .unwrap();
    assert_eq!(kept.access, 0, "{kept:?}");
    let restarted = fresh();
    restarted.load(fx.pool()).await.unwrap();
    assert!(restarted.allows("placement", "place"));

    let mut without = config.clone();
    without.placement_socket = None;
    let removed = prune_unconfigured(fx.pool(), journal, &without)
        .await
        .unwrap();
    assert_eq!(removed.access, 1, "{removed:?}");
    // Listing the worker again must not restore the old grant.
    let returned = fresh();
    returned.load(fx.pool()).await.unwrap();
    assert!(!returned.allows("placement", "place"));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_remote_client_named_placement_cannot_share_the_workers_permission() {
    use singularr::api::state::prune_unconfigured;
    use singularr::engines::store;

    let Some(fx) = fixture_with(
        "place_shared_id",
        &[
            ("SINGULARR_PLACEMENT_SOCKET", "/run/fixture/worker.sock"),
            ("QBIT_URL", "http://downloads.example:8080"),
        ],
    )
    .await
    else {
        return;
    };
    let journal = &fx.st.journal;
    switch_on(&fx).await;
    // A remote connector can use this ID in the instance file. Its own
    // grant stays while it is listed, even if the socket is also configured.
    let mut remote = fx.st.config.clone();
    remote
        .integrations
        .iter_mut()
        .find(|i| i.id == "qbittorrent")
        .unwrap()
        .id = "placement".to_string();
    let mut conn = fx.pool().acquire().await.unwrap();
    for action in ["export-recording", "replace-recording"] {
        store::save_access(&mut conn, "placement", action, "act", "user:owner")
            .await
            .unwrap();
    }
    store::save_access(&mut conn, "placement", "grab", "act", "user:owner")
        .await
        .unwrap();
    drop(conn);
    let removed = prune_unconfigured(fx.pool(), journal, &remote)
        .await
        .unwrap();
    assert_eq!(removed.access, 3);
    let saved = store::saved_access(fx.pool()).await.unwrap();
    assert_eq!(
        saved,
        vec![(
            "placement".to_string(),
            "grab".to_string(),
            "act".to_string()
        )]
    );

    // A legacy all-actions row predates the worker. It must never be
    // expanded into permission to place files when the worker returns.
    let mut conn = fx.pool().acquire().await.unwrap();
    store::save_access(&mut conn, "placement", "*", "act", "user:owner")
        .await
        .unwrap();
    drop(conn);
    let clean = prune_unconfigured(fx.pool(), journal, &fx.st.config)
        .await
        .unwrap();
    assert_eq!(clean.access, 2);
    let returned = deps_of(&fx.st).access;
    returned.load(fx.pool()).await.unwrap();
    assert!(!returned.allows("placement", "place"));
    assert!(store::saved_access(fx.pool()).await.unwrap().is_empty());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn recording_outputs_require_separate_owner_permissions() {
    use singularr::api::state::prune_unconfigured;
    use singularr::engines::store;
    let top = Folder::new("recording_permissions-worker");
    let socket = socket_in(&top.0).display().to_string();
    let Some(fx) = fixture_with(
        "recording_permissions",
        &[
            ("SINGULARR_PLACEMENT_SOCKET", socket.as_str()),
            ("QBIT_URL", "http://downloads.example:8080"),
        ],
    )
    .await
    else {
        return;
    };
    let _worker = start(&top.0, &[&fx.movies, &fx.shows], &fx.downloads);
    let app = routes::router(fx.st.clone());
    let path = "/api/v1/integrations/placement";
    let (settings, _) = granted(&fx.st, "settings", vec![Grant::whole(Area::Settings)]).await;
    let key: &[(&str, &str)] = &[("authorization", settings.as_str())];
    let export = "export-recording";
    let replace = "replace-recording";
    let book = &fx.st.engines.access;
    let peer = deps_of(&fx.st).access;
    let (status, _, grants) = call(&app, "GET", "/api/v1/keys/grants", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{grants}");
    assert!(grants.to_string().contains("\"placement\""));
    for action in [export, replace, "replace-import"] {
        assert!(!grants.to_string().contains(action));
        assert!(!book.allows("placement", action));
    }
    // A blanket choice predating recordings can only enable downloads.
    let mut conn = fx.pool().acquire().await.unwrap();
    store::save_access(&mut conn, "placement", "*", "act", "user:owner")
        .await
        .unwrap();
    drop(conn);
    peer.load(fx.pool()).await.unwrap();
    for action in [export, replace, "replace-import"] {
        assert!(!peer.allows("placement", action));
    }
    prune_unconfigured(fx.pool(), &fx.st.journal, &fx.st.config)
        .await
        .unwrap();
    let (status, _, detail) = call(&app, "PATCH", path, OWNER, Some(r#"{"access":"act"}"#)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(book.allows("placement", "place"));
    for action in [export, replace, "replace-import"] {
        assert!(!book.allows("placement", action));
        assert!(detail.to_string().contains(action), "{detail}");
        let body = json!({"actions":{(action):"act"}}).to_string();
        let (status, _, problem) = call(&app, "PATCH", path, key, Some(&body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert!(!book.allows("placement", action));
        let (status, _, detail) = call(&app, "PATCH", path, OWNER, Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert!(book.allows("placement", action));
        assert!(
            peer.refresh_named(fx.pool(), "placement", action)
                .await
                .unwrap()
        );
    }
    let kept = prune_unconfigured(fx.pool(), &fx.st.journal, &fx.st.config)
        .await
        .unwrap();
    assert_eq!(kept.access, 0);
    let restarted = deps_of(&fx.st).access;
    restarted.load(fx.pool()).await.unwrap();
    assert!(restarted.allows("placement", export));
    assert!(restarted.allows("placement", replace));
    let (status, _, detail) = call(
        &app,
        "PATCH",
        path,
        OWNER,
        Some(r#"{"actions":{"replace-recording":"read"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(
        !peer
            .refresh_named(fx.pool(), "placement", replace)
            .await
            .unwrap()
    );
    assert!(!peer.allows("placement", replace));
    assert!(
        peer.refresh_named(fx.pool(), "placement", export)
            .await
            .unwrap()
    );
    assert!(book.allows("placement", "place"));
    let (status, _, detail) = call(&app, "PATCH", path, OWNER, Some(r#"{"access":"read"}"#)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(
        !peer
            .refresh_named(fx.pool(), "placement", export)
            .await
            .unwrap()
    );
    assert!(!book.allows("placement", "place"));
    let (status, _, detail) = call(
        &app,
        "PATCH",
        path,
        OWNER,
        Some(r#"{"actions":{"export-recording":"act","replace-recording":"act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let mut without = fx.st.config.clone();
    without.placement_socket = None;
    prune_unconfigured(fx.pool(), &fx.st.journal, &without)
        .await
        .unwrap();
    restarted.load(fx.pool()).await.unwrap();
    assert!(!restarted.allows("placement", export));
    assert!(!restarted.allows("placement", replace));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn recording_permissions_survive_conflicting_owners() {
    use singularr::api::state::prune_unconfigured;
    use singularr::engines::{service::EngineSet, store};
    use singularr::lifecycle::plex_runtime::Lease;
    use sqlx::ConnectOptions;
    use std::collections::BTreeMap;
    let Some(db) = super::TestDb::new("recording_leases").await else {
        return;
    };
    let url = db.pool.connect_options().to_url_lossy();
    let env = BTreeMap::from([("DATABASE_URL", url.as_str())]);
    let gone = super::Config::from(&env).unwrap();
    let mut owner = gone.clone();
    owner.placement_socket = Some("/tmp/recording-test.sock".into());
    let mut collision = super::Config::from(&BTreeMap::from([
        ("DATABASE_URL", url.as_str()),
        ("PROWLARR_URL", "http://indexers:9696"),
        ("PROWLARR_API_KEY", "test-indexers"),
    ]))
    .unwrap();
    collision.integrations.first_mut().unwrap().id = "placement".to_owned();
    collision.placement_socket = owner.placement_socket.clone();
    let out = super::outbound(super::Recorded::new());
    let mut active = Lease::acquire(&owner, 0).await.unwrap();
    active
        .start_requests(
            &EngineSet::from_config(&owner, &out),
            true,
            &owner.request_rules,
        )
        .await
        .unwrap();
    let mut conn = db.pool.acquire().await.unwrap();
    for action in ["place", "export-recording", "replace-recording"] {
        store::save_access(&mut conn, "placement", action, "act", "user:owner")
            .await
            .unwrap();
    }
    drop(conn);
    let journal = super::Journal::new();
    for (config, compatible) in [(&owner, true), (&gone, false), (&collision, false)] {
        let mut peer = Lease::acquire(config, 0).await.unwrap();
        let joined = peer
            .start_requests(
                &EngineSet::from_config(config, &out),
                true,
                &config.request_rules,
            )
            .await;
        if joined.is_ok() {
            prune_unconfigured(&db.pool, &journal, config)
                .await
                .unwrap();
        }
        assert_eq!(store::saved_access(&db.pool).await.unwrap().len(), 3);
        assert_eq!(joined.is_ok(), compatible);
    }
    drop(active);
    // Dropping a dedicated connection closes its socket. PostgreSQL releases
    // the session locks when it processes that close. Wait for the same
    // request lock used by lifecycle::store::request_run before changing roles.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(0x5350470052455153_i64)
            .execute(&db.pool),
    )
    .await
    .expect("previous owner leases did not release the request lock")
    .unwrap();
    let mut next = Lease::acquire(&gone, 0).await.unwrap();
    next.start_requests(
        &EngineSet::from_config(&gone, &out),
        true,
        &gone.request_rules,
    )
    .await
    .unwrap();
    assert_eq!(
        prune_unconfigured(&db.pool, &journal, &gone)
            .await
            .unwrap()
            .access,
        3
    );
    assert!(store::saved_access(&db.pool).await.unwrap().is_empty());
    drop(next);
    db.drop_db().await;
}

#[tokio::test]
async fn recording_permissions_retire_without_a_download_client() {
    use singularr::api::state::prune_unconfigured;
    use singularr::engines::store;
    let Some((fx, _top, _worker)) = with_worker("recording_retire").await else {
        return;
    };
    let mut gone = fx.st.config.clone();
    gone.integrations.clear();
    gone.placement_socket = None;
    let mut index = super::Config::from(&std::collections::BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("PROWLARR_URL", "http://indexers:9696"),
        ("PROWLARR_API_KEY", "test-indexers"),
    ]))
    .unwrap();
    index.integrations.first_mut().unwrap().id = "placement".to_owned();
    for config in [&gone, &index] {
        let mut conn = fx.pool().acquire().await.unwrap();
        for action in ["export-recording", "replace-recording"] {
            store::save_access(&mut conn, "placement", action, "act", "user:owner")
                .await
                .unwrap();
        }
        store::save_access(&mut conn, "other", "search", "act", "user:owner")
            .await
            .unwrap();
        drop(conn);
        let report = prune_unconfigured(fx.pool(), &fx.st.journal, config)
            .await
            .unwrap();
        assert_eq!(report.access, 2);
        let restored = deps_of(&fx.st).access;
        restored.load(fx.pool()).await.unwrap();
        assert!(!restored.allows("placement", "export-recording"));
        assert!(!restored.allows("placement", "replace-recording"));
        assert!(
            store::saved_access(fx.pool())
                .await
                .unwrap()
                .iter()
                .any(|(id, _, _)| id == "other")
        );
    }
    fx.db.drop_db().await;
}

#[tokio::test]
async fn recording_permissions_follow_a_peer_in_settings() {
    let Some((fx, top, _worker)) = with_worker("recording_peers").await else {
        return;
    };
    let socket = socket_in(&top.0).display().to_string();
    let app = routes::router(fx.st.clone());
    let peer = routes::router(super::state_on(
        fx.pool(),
        super::Journal::new(),
        &[("SINGULARR_PLACEMENT_SOCKET", socket.as_str())],
        super::Recorded::new(),
    ));
    let path = "/api/v1/integrations/placement";
    for (export, replace) in [("act", "read"), ("read", "act"), ("read", "read")] {
        let patch =
            json!({"actions":{"export-recording":export,"replace-recording":replace}}).to_string();
        let (status, _, detail) = call(&app, "PATCH", path, OWNER, Some(&patch)).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        for url in ["/api/v1/integrations", path] {
            let (status, _, panel) = call(&peer, "GET", url, OWNER, None).await;
            assert_eq!(status, StatusCode::OK, "{panel}");
            let worker = if url == path {
                &panel
            } else {
                panel["integrations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|i| i["id"] == "placement")
                    .unwrap()
            };
            for (key, expected) in [("export-recording", export), ("replace-recording", replace)] {
                let row = worker["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|a| a["id"] == key)
                    .unwrap();
                assert_eq!(row["access"], expected, "{url} {key}");
            }
        }
    }
    fx.db.drop_db().await;
}

#[tokio::test]
async fn switching_place_on_is_the_owner_s_alone() {
    let Some((fx, _top, _worker)) = with_worker("place_switch").await else {
        return;
    };
    let (settings, _) = granted(&fx.st, "settings", vec![Grant::whole(Area::Settings)]).await;
    let key: &[(&str, &str)] = &[("authorization", settings.as_str())];
    let app = routes::router(fx.st.clone());
    let path = "/api/v1/integrations/placement";
    // A key with settings access cannot let Singularr write into a library.
    for body in [r#"{"actions": {"place": "act"}}"#, r#"{"access": "act"}"#] {
        let (status, _, problem) = call(&app, "PATCH", path, key, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}: {problem}");
    }
    assert!(!fx.st.engines.access.allows("placement", "place"));
    // It may keep it read-only; the owner switches it on.
    let read = r#"{"actions": {"place": "read"}}"#;
    let (status, _, problem) = call(&app, "PATCH", path, key, Some(read)).await;
    assert_eq!(status, StatusCode::OK, "{problem}");
    let act = r#"{"actions": {"place": "act"}}"#;
    let (status, _, problem) = call(&app, "PATCH", path, OWNER, Some(act)).await;
    assert_eq!(status, StatusCode::OK, "{problem}");
    assert!(fx.st.engines.access.allows("placement", "place"));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_retry_that_can_lead_to_a_placement_needs_place_for_the_key_too() {
    let Some((fx, _top, _worker)) = with_worker("place_retry").await else {
        return;
    };
    feature_download(&fx, "films", "RTRT1").await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "named");
    let app = routes::router(fx.st.clone());
    let at = format!("/api/v1/imports/{}/retry", row.id);
    let (imports, _) = granted(
        &fx.st,
        "imports",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["imports"])])],
    )
    .await;
    let (placer, _) = granted(
        &fx.st,
        "placer",
        vec![Grant::only(
            Area::Acquire,
            &[(SINGULARR, &["imports"]), ("placement", &["place"])],
        )],
    )
    .await;
    // The owner's import at `named`: a key without `place` cannot ask for it again, and its
    // refusals' count does not start over.
    let without: &[(&str, &str)] = &[("authorization", imports.as_str())];
    let (status, _, problem) = call(&app, "POST", &at, without, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert!(!retried(&fx, row.id).await);
    let with: &[(&str, &str)] = &[("authorization", placer.as_str())];
    let (status, _, view) = call(&app, "POST", &at, with, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert!(retried(&fx, row.id).await);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn use_current_settings_that_can_lead_to_a_placement_needs_place_for_the_key_too() {
    let Some((fx, _top, _worker)) = with_worker("place_use_current").await else {
        return;
    };
    feature_download(&fx, "films", "USCU1").await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "named");
    sqlx::query("UPDATE defined_libraries SET revision = revision + 1")
        .execute(fx.pool())
        .await
        .unwrap();
    let app = routes::router(fx.st.clone());
    let at = format!("/api/v1/imports/{}/use-current", row.id);
    let (imports, _) = granted(
        &fx.st,
        "imports",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["imports"])])],
    )
    .await;
    let (placer, _) = granted(
        &fx.st,
        "placer",
        vec![Grant::only(
            Area::Acquire,
            &[(SINGULARR, &["imports"]), ("placement", &["place"])],
        )],
    )
    .await;
    // The owner's import at `named`: a key without `place` cannot have it decided and named
    // again under the library's new settings.
    let without: &[(&str, &str)] = &[("authorization", imports.as_str())];
    let (status, _, problem) = call(&app, "POST", &at, without, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert_eq!(
        only(fx.pool()).await.0.library_revision,
        row.library_revision
    );
    let with: &[(&str, &str)] = &[("authorization", placer.as_str())];
    let (status, _, view) = call(&app, "POST", &at, with, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(only(fx.pool()).await.0.state, "matched");
    fx.db.drop_db().await;
}

/// The detail of the event that closed the import `failed`.
async fn failed_detail(fx: &Fx) -> String {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT body->>'detail' FROM events WHERE kind = 'import_failed' ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(fx.pool())
    .await
    .unwrap()
    .flatten()
    .unwrap_or_default()
}

/// The client removes a download and its files.
async fn removed(fx: &Fx, hash: &str) {
    std::fs::remove_dir_all(fx.downloads.join(SHOW)).unwrap();
    sqlx::query("DELETE FROM downloads WHERE hash = $1")
        .bind(hash)
        .execute(fx.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_download_removed_after_a_changed_send_fails_the_import_naming_the_file_left() {
    let Some((fx, _top, _worker)) = with_worker("place_removed_found").await else {
        return;
    };
    switch_on(&fx).await;
    season_pack(&fx, "RMVF1", 2).await;
    settle(&fx.deps).await;
    let outbox = fx.st.outbox();
    let (e1, e2) = (
        act_named(&fx, "S01E01").await,
        act_named(&fx, "S01E02").await,
    );
    // E01 placed and confirmed; E02's download grown before its send, which refuses it as
    // changed. Then the client removes the download before the import looks again.
    outbox.send(e1).await.unwrap();
    outbox.confirm(e1, 1, 1).await.unwrap();
    grow(&fx.downloads.join(SHOW).join(episode_name(2)), 256);
    outbox.send(e2).await.unwrap();
    assert_eq!(act_state(&fx, e2).await.0, "failed");
    removed(&fx, "RMVF1").await;
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("failed", Some("Download removed")),
        "{files:?}"
    );
    let first = file(&files, &episode_name(1)).clone();
    assert_eq!(first.state, "placed", "{first:?}");
    assert!(first.receipt.is_some(), "{first:?}");
    let detail = failed_detail(&fx).await;
    assert!(
        detail.starts_with("1 of 2 files placed") && detail.contains(&episode_name(2)),
        "{detail}"
    );
    // The owner's Retry examines it again: the placed file and its receipt stay as they are.
    let app = routes::router(fx.st.clone());
    let (status, _, view) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{}/retry", row.id),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "failed", "{files:?}");
    let kept = file(&files, &episode_name(1));
    assert_eq!(
        (kept.ordinal, &kept.receipt, kept.placed_at),
        (first.ordinal, &first.receipt, first.placed_at)
    );
    fx.db.drop_db().await;
}

/// The details of the events of `kind`, oldest first.
async fn details_of(fx: &Fx, kind: &str) -> Vec<String> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT body->>'detail' FROM events WHERE kind = $1 ORDER BY id",
    )
    .bind(kind)
    .fetch_all(fx.pool())
    .await
    .unwrap()
    .into_iter()
    .map(Option::unwrap_or_default)
    .collect()
}

/// E01 placed and confirmed, E02's send refused as changed; then the client deletes E02's file
/// alone (and leaves a program in the download when `program`) and lists the download no more.
/// The import closes `state` with `why` (its event `kind`), naming E02 not placed. The owner's
/// Retry examines it again beside E01: it closes again the same way, as E02 was never placed.
async fn closes_the_same_after_a_retry(
    name: &str,
    hash: &str,
    program: bool,
    (state, why, kind): (&str, &str, &str),
) {
    let Some((fx, _top, _worker)) = with_worker(name).await else {
        return;
    };
    switch_on(&fx).await;
    season_pack(&fx, hash, 2).await;
    settle(&fx.deps).await;
    let outbox = fx.st.outbox();
    let (e1, e2) = (
        act_named(&fx, "S01E01").await,
        act_named(&fx, "S01E02").await,
    );
    outbox.send(e1).await.unwrap();
    outbox.confirm(e1, 1, 1).await.unwrap();
    let second = fx.downloads.join(SHOW).join(episode_name(2));
    grow(&second, 256);
    outbox.send(e2).await.unwrap();
    assert_eq!(act_state(&fx, e2).await.0, "failed");
    std::fs::remove_file(&second).unwrap();
    if program {
        std::fs::write(fx.downloads.join(SHOW).join("Setup.exe"), b"MZ").unwrap();
    }
    sqlx::query("DELETE FROM downloads WHERE hash = $1")
        .bind(hash)
        .execute(fx.pool())
        .await
        .unwrap();
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        (state, Some(why)),
        "{files:?}"
    );
    let first = file(&files, &episode_name(1)).clone();
    assert_eq!(first.state, "placed", "{first:?}");
    let details = details_of(&fx, kind).await;
    assert!(
        details.len() == 1
            && details[0].starts_with("1 of 2 files placed")
            && details[0].contains(&episode_name(2)),
        "{details:?}"
    );
    let app = routes::router(fx.st.clone());
    let (status, _, view) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{}/retry", row.id),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        (state, Some(why)),
        "{files:?}"
    );
    assert_eq!(
        details_of(&fx, kind).await,
        [details[0].clone(), details[0].clone()]
    );
    // Each closing is told, and the placement that failed is not told beside it.
    let said = told(fx.pool()).await;
    let reason = format!("Reason: {why}");
    assert!(
        said.len() == 2
            && said
                .iter()
                .all(|(event, facts)| *event == "download.attention" && facts.contains(&reason)),
        "{said:?}"
    );
    let kept = file(&files, &episode_name(1));
    assert_eq!(
        (kept.state.as_str(), &kept.receipt, kept.placed_at),
        ("placed", &first.receipt, first.placed_at)
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_file_removed_beside_a_placed_one_still_fails_the_import_after_a_retry() {
    closes_the_same_after_a_retry(
        "place_retry_removed",
        "RTRY1",
        false,
        ("failed", "Download removed", "import_failed"),
    )
    .await;
}

#[tokio::test]
async fn a_download_refused_beside_a_placed_file_is_still_refused_after_a_retry() {
    closes_the_same_after_a_retry(
        "place_retry_refused",
        "RTRY2",
        true,
        ("refused", "Executable in download", "import_refused"),
    )
    .await;
}

#[tokio::test]
async fn a_download_removed_while_a_file_waits_beside_a_placed_one_names_it_not_placed() {
    let Some((fx, _top, _worker)) = with_worker("place_removed_named").await else {
        return;
    };
    switch_on(&fx).await;
    season_pack(&fx, "RMVN1", 2).await;
    settle(&fx.deps).await;
    // The owner's file takes E02's slot before the worker places it: E01 is placed, E02 goes
    // back to the decision, "Name in use".
    let (_, files) = only(fx.pool()).await;
    let slot = PathBuf::from(file(&files, &episode_name(2)).destination.clone().unwrap());
    std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
    std::fs::write(&slot, b"a file of the owner's").unwrap();
    deliver(&fx).await;
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "decided", "{files:?}");
    let first = file(&files, &episode_name(1)).clone();
    assert_eq!(first.state, "placed", "{first:?}");
    // Use current settings decides E02 again; E01 stays placed with its receipt.
    sqlx::query("UPDATE defined_libraries SET revision = revision + 1")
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
    let (_, files) = only(fx.pool()).await;
    let kept = file(&files, &episode_name(1));
    assert_eq!(
        (kept.state.as_str(), &kept.receipt, kept.placed_at),
        ("placed", &first.receipt, first.placed_at)
    );
    // The client removes the download: seen by the read before the next step.
    removed(&fx, "RMVN1").await;
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("failed", Some("Download removed")),
        "{files:?}"
    );
    assert_eq!(file(&files, &episode_name(1)).state, "placed");
    let detail = failed_detail(&fx).await;
    assert!(
        detail.starts_with("1 of 2 files placed") && detail.contains(&episode_name(2)),
        "{detail}"
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn the_placement_worker_is_listed_down_while_it_does_not_answer() {
    let Some((fx, _top, worker)) = with_worker("place_listed").await else {
        return;
    };
    let app = routes::router(fx.st.clone());
    let listed = |answer: &Value| {
        answer["integrations"]
            .as_array()
            .and_then(|all| all.iter().find(|i| i["id"] == "placement"))
            .cloned()
            .unwrap_or_else(|| panic!("no placement worker in {answer}"))
    };
    let (status, _, answer) = call(&app, "GET", "/api/v1/integrations", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(listed(&answer)["state"], "ok", "{answer}");
    // Stopped, and no Test since: listed down all the same.
    drop(worker);
    let (_, _, answer) = call(&app, "GET", "/api/v1/integrations", OWNER, None).await;
    assert_eq!(listed(&answer)["state"], "down", "{answer}");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_placement_status_the_worker_cannot_read_says_so_once_the_reads_are_over() {
    let Some((fx, top, worker)) = with_worker("place_unread").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "UNRD1").await;
    settle(&fx.deps).await;
    let id = place_acts(&fx).await[0].0;
    jobs_ended(&fx, id).await;
    sqlx::query(
        "UPDATE acts SET state = 'unknown', attempts = 1, sent_at = now() - interval '2 hours'
          WHERE id = $1",
    )
    .bind(id)
    .execute(fx.pool())
    .await
    .unwrap();
    // In the worker's place, a stand-in that cannot read any placement's status.
    drop(worker);
    let socket = socket_in(&top.0);
    let _ = std::fs::remove_file(&socket);
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        use std::io::{BufRead, Write};
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { break };
            let mut line = String::new();
            let _ = std::io::BufReader::new(&conn).read_line(&mut line);
            let _ = conn.write_all(
                b"{\"status\":\"unread\",\"message\":\"Permission denied (os error 13)\"}\n",
            );
        }
    });
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_class.as_deref()),
        ("placing", Some("status_unread")),
        "{row:?}"
    );
    assert!(
        row.wait_reason
            .as_deref()
            .is_some_and(|r| r.contains("Permission denied")),
        "{row:?}"
    );
    // Nothing is settled by it: the act stays unknown.
    assert_eq!(act_state(&fx, id).await, (String::from("unknown"), 1));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_worker_reply_the_workspace_cannot_read_leaves_the_import_waiting() {
    let Some((fx, top, worker)) = with_worker("place_unknown_reply").await else {
        return;
    };
    switch_on(&fx).await;
    // In the worker's place, a stand-in of another version: it passes the checks and answers a
    // placement and its status with a reply this version does not know.
    drop(worker);
    let socket = socket_in(&top.0);
    let _ = std::fs::remove_file(&socket);
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        use std::io::{BufRead, Write};
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { break };
            let mut line = String::new();
            let _ = std::io::BufReader::new(&conn).read_line(&mut line);
            let reply: &[u8] = if line.contains(r#""operation":"place""#)
                || line.contains(r#""operation":"status""#)
            {
                b"{\"status\":\"queued\"}\n"
            } else {
                b"{\"status\":\"ready\"}\n"
            };
            let _ = conn.write_all(reply);
        }
    });
    feature_download(&fx, "films", "UNKR1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "placing", "{row:?} {files:?}");
    let id = place_acts(&fx).await[0].0;
    // Neither the send nor the read settles it: the act stays unknown, never refused.
    send_all(&fx).await;
    assert_eq!(act_state(&fx, id).await, (String::from("unknown"), 1));
    read_all(&fx).await;
    assert_eq!(act_state(&fx, id).await, (String::from("unknown"), 1));
    look_now(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_class.as_deref()),
        ("placing", Some("receipt_pending")),
        "{files:?}"
    );
    assert_eq!(files[0].state, "placing", "{files:?}");
    fx.db.drop_db().await;
}

/// Whether an import's Retry was taken: its refusals count from then on.
async fn retried(fx: &Fx, id: i64) -> bool {
    sqlx::query_scalar("SELECT retried_at IS NOT NULL FROM native_imports WHERE id = $1")
        .bind(id)
        .fetch_one(fx.pool())
        .await
        .unwrap()
}

/// The workspace's import code has no call that writes a file or a folder: in a library, only
/// the worker writes. Its tests' own fixtures are left out.
#[test]
fn the_import_code_writes_no_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/import");
    let writes = [
        "fs::write",
        "File::create",
        "OpenOptions",
        "fs::copy",
        "fs::rename",
        "remove_file",
        "remove_dir",
        "create_dir",
        "hard_link",
        "fs::symlink(",
        "set_permissions",
        "tokio::fs",
        "rustix",
        "libc::",
    ];
    let mut read = 0;
    let mut paths = vec![dir];
    while let Some(path) = paths.pop() {
        if path.is_dir() {
            paths.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let code = text.split("#[cfg(test)]").next().unwrap();
        for w in writes {
            assert!(!code.contains(w), "{} calls {w}", path.display());
        }
        read += 1;
    }
    assert!(read >= 5, "{read} files read");
}

pub(super) async fn allow_replacement(fx: &Fx, on: bool) {
    let body = json!({"actions":{"place":"act","replace-import":if on {"act"}else{"read"}}});
    let (status, _, detail) = call(
        &routes::router(fx.st.clone()),
        "PATCH",
        "/api/v1/integrations/placement",
        OWNER,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
}

pub(super) async fn upgrade_request(fx: &Fx, input: Value, expected: StatusCode) -> Value {
    let (row, files) = only(fx.pool()).await;
    let path = format!("/api/v1/imports/{}/upgrade", row.id);
    let body =
        json!({"ordinal":files.iter().find(|f|f.kind=="video").unwrap().ordinal,"confirm":input});
    let (status, _, answer) = call(
        &routes::router(fx.st.clone()),
        "POST",
        &path,
        OWNER,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, expected, "{answer} {row:?} {files:?}");
    answer
}

pub(super) async fn upgrade_act(fx: &Fx) -> i64 {
    sqlx::query_scalar("SELECT id FROM acts WHERE action='replace-import'")
        .fetch_one(fx.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn replacement_is_owner_confirmed_and_the_worker_keeps_the_exact_original() {
    for show in [false, true] {
        let Some((fx, top, worker)) = with_worker(if show {
            "upgrade_episode"
        } else {
            "upgrade_movie"
        })
        .await
        else {
            return;
        };
        switch_on(&fx).await;
        let root = if show { &fx.shows } else { &fx.movies };
        let original = if show {
            library(&fx, "series", "show", "Series", true).await;
            video(&fx.downloads.join(SHOW).join(episode_name(2)));
            grab(&fx, &show_grab("UPGRADE2"), "confirmed", true).await;
            download(&fx, "UPGRADE2", &fx.content(SHOW), 1.0).await;
            root.join("Series/Fixture Show (2001) {tvdb-74343}/Season 01/Fixture Show (2001) - S01E02 - 1280x720 - Episode 2 [WEBDL-720p]-OLD.mkv")
        } else {
            feature_download(&fx, "films", "UPGRADE1").await;
            root.join(
                "Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [WEBDL-720p]-OLD.mkv",
            )
        };
        let neighbor = if show {
            let path =
                original.with_file_name("Fixture Show (2001) - S01E01 [WEBDL-720p]-KEEP.mkv");
            video(&path);
            let bytes = grow(&path, 244);
            Some((path, bytes))
        } else {
            None
        };
        video(&original);
        let old = grow(&original, 320);
        settle(&fx.deps).await;
        let (row, files) = only(fx.pool()).await;
        assert_eq!(
            row.wait_reason.as_deref(),
            Some("Upgrade held"),
            "{row:?} {files:?}"
        );
        let downloads = entries(&fx.downloads);
        upgrade_request(&fx, Value::Null, StatusCode::FORBIDDEN).await;
        allow_replacement(&fx, true).await;
        let (token, _) = granted(&fx.st, "operator", vec![Grant::whole(Area::All)]).await;
        let path = format!("/api/v1/imports/{}/upgrade", row.id);
        let (status, _, _) = call(
            &routes::router(fx.st.clone()),
            "POST",
            &path,
            &[("authorization", &token)],
            Some(r#"{"ordinal":0}"#),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let review = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
        assert_eq!(review["queued"], false);
        assert_eq!(review["original"]["path"], original.to_str().unwrap());
        let mut stale = review.clone();
        stale["destination"] = json!("another.mkv");
        upgrade_request(&fx, stale, StatusCode::BAD_REQUEST).await;
        assert_eq!(std::fs::read(&original).unwrap(), old);
        assert_eq!(
            upgrade_request(&fx, review.clone(), StatusCode::OK).await["queued"],
            true
        );
        upgrade_request(&fx, review, StatusCode::BAD_REQUEST).await;
        let id = upgrade_act(&fx).await;
        let intent = intent_of(&fx).await;
        assert_eq!(intent.original, original);
        fx.deps.outbox.send(id).await.unwrap();
        assert_eq!(act_state(&fx, id).await.0, "sent");
        drop(worker);
        let _again = start(&top.0, &[&fx.movies, &fx.shows], &fx.downloads);
        let restarted = deps_of(&fx.st);
        restarted.outbox.confirm(id, 1, 1).await.unwrap();
        look_now(&fx).await;
        settle(&restarted).await;
        let (placed, files) = only(fx.pool()).await;
        assert_eq!(placed.state, "placed", "{files:?}");
        let f = files.iter().find(|f| f.state == "placed").unwrap();
        let receipt = f.receipt.as_ref().unwrap();
        assert_eq!(receipt["id"], intent.id.to_string());
        let app = routes::router(fx.st.clone());
        let path = format!("/api/v1/imports/{}", row.id);
        let (status, _, item) = call(&app, "GET", &path, OWNER, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(item.to_string().contains(".singularr-recovery"));
        assert!(item.to_string().contains(&intent.id.to_string()));
        for endpoint in [&path[..], "/api/v1/events"] {
            let (status, _, item) =
                call(&app, "GET", endpoint, &[("authorization", &token)], None).await;
            assert_eq!(status, StatusCode::OK, "{item}");
            assert!(!item.to_string().contains(&intent.id.to_string()));
            assert!(!item.to_string().contains("native_replacement"));
        }
        let leaked:i64=sqlx::query_scalar("SELECT count(*) FROM events WHERE body->>'act'=$1 AND subject_type<>'native_replacement'").bind(id.to_string()).fetch_one(fx.pool()).await.unwrap();
        assert_eq!(leaked, 0);
        let backup = root
            .join(".singularr-recovery")
            .join(intent.id.to_string())
            .join("original");
        assert_eq!(std::fs::read(&backup).unwrap(), old);
        assert_eq!(
            std::fs::read(&intent.destination).unwrap(),
            std::fs::read(&intent.staged).unwrap()
        );
        assert_eq!(entries(&fx.downloads), downloads);
        let before = entries(root);
        let path = format!("/api/v1/imports/{}/retry", row.id);
        call(&routes::router(fx.st.clone()), "POST", &path, OWNER, None).await;
        settle(&restarted).await;
        assert_eq!(act_state(&fx, id).await, ("confirmed".into(), 1));
        assert_eq!(entries(root), before);
        {
            // By hand, without the worker: both files stay and an occupied destination is
            // never overwritten.
            let recovery = backup.parent().unwrap();
            let parked = recovery.join("replacement");
            std::fs::hard_link(&intent.destination, &parked).unwrap();
            assert_eq!(
                std::fs::hard_link(&backup, &intent.destination)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::AlreadyExists
            );
            std::fs::remove_file(&intent.destination).unwrap();
            std::fs::hard_link(&backup, &original).unwrap();
            assert_eq!(std::fs::read(&original).unwrap(), old);
            assert_eq!(
                std::fs::read(&parked).unwrap(),
                std::fs::read(&intent.staged).unwrap()
            );
            if let Some((path, bytes)) = neighbor {
                assert_eq!(std::fs::read(path).unwrap(), bytes);
            } else {
                super::native_server::restored_movie(&fx, &original).await;
            }
            assert_eq!(entries(&fx.downloads), downloads);
        }
        fx.db.drop_db().await;
    }
}

#[tokio::test]
async fn replacement_refuses_ambiguity_and_checks_permissions_and_identity_again_at_send() {
    for case in [
        "duplicate",
        "editions",
        "incoming_cut",
        "incoming_id",
        "changed",
        "permission",
        "revision",
        "source",
        "protected",
        "profile",
        "blocked",
    ] {
        let name = format!("upgrade_{case}");
        let Some((fx, _top, _worker)) = with_worker(&name).await else {
            return;
        };
        allow_replacement(&fx, true).await;
        feature_download(&fx, "films", "UPGRADEN").await;
        if matches!(case, "incoming_cut" | "incoming_id") {
            let dir = fx.downloads.join(FILM);
            let incoming = if case == "incoming_cut" {
                "video {edition-Extended}.mkv"
            } else {
                "video {tmdb-9999}.mkv"
            };
            std::fs::rename(dir.join(format!("{FILM}.mkv")), dir.join(incoming)).unwrap();
        }
        let folder = fx.movies.join("Films/Fixture Film (1999) {tmdb-4242}");
        let original = folder.join(if case == "editions" {
            "Fixture Film (1999) {edition-Theatrical} {edition-Extended} [WEBDL-720p]-OLD.mkv"
        } else {
            "Fixture Film (1999) [WEBDL-720p]-OLD.mkv"
        });
        video(&original);
        grow(&original, 220);
        if case == "duplicate" {
            video(&folder.join("Fixture Film (1999) [WEBDL-720p]-COPY.mkv"));
        }
        settle(&fx.deps).await;
        if matches!(case, "editions" | "incoming_cut" | "incoming_id") {
            upgrade_request(&fx, Value::Null, StatusCode::BAD_REQUEST).await;
            assert!(original.exists());
            fx.db.drop_db().await;
            continue;
        }
        if case == "duplicate" {
            upgrade_request(&fx, Value::Null, StatusCode::BAD_REQUEST).await;
            assert_eq!(entries(&folder).len(), 2);
            fx.db.drop_db().await;
            continue;
        }
        let review = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
        upgrade_request(&fx, review.clone(), StatusCode::OK).await;
        let id = upgrade_act(&fx).await;
        match case {
            "permission" => allow_replacement(&fx, false).await,
            "protected" => {
                sqlx::query("INSERT INTO processing_protections (kind,tmdb_id,reason,set_by) VALUES ('movie',4242,'Keep','user:owner')")
                    .execute(fx.pool()).await.unwrap();
            }
            "profile" => {
                let mut current = (*fx.deps.policy.current()).clone();
                current.hash = "new policy".into();
                fx.deps.policy.replace(current);
            }
            "changed" => rewrite(&original),
            "source" => rewrite(Path::new(review["source"].as_str().unwrap())),
            "revision" => {
                sqlx::query("UPDATE defined_libraries SET revision=revision+1")
                    .execute(fx.pool())
                    .await
                    .unwrap();
            }
            "blocked" => {
                std::fs::write(review["destination"].as_str().unwrap(), b"another file").unwrap();
            }
            _ => unreachable!(),
        }
        let before = entries(&folder);
        fx.deps.outbox.send(id).await.unwrap();
        look_now(&fx).await;
        settle(&fx.deps).await;
        assert_eq!(entries(&folder), before, "{case}");
        assert_eq!(act_state(&fx, id).await.0, "failed", "{case}");
        assert_eq!(only(fx.pool()).await.0.state, "failed");
        assert!(place_acts(&fx).await.is_empty());
        fx.db.drop_db().await;
    }
}

#[tokio::test]
async fn replacement_never_takes_a_neighboring_episode_with_it() {
    let cases = [
        "S01E01-02",
        "S01E01-S01E02",
        "S01E01-S01E03",
        "S01E01E02",
        "S01E02-03",
        "S01E02-S01E03",
        "S01E02.S02E01",
        "S02E01-S01E02",
        "S01E02-S01E03v2",
        "1x02-1x03v2",
        "S01E02-03v2",
        "1x02-03",
        "S01E02v2-03",
        "S01E02 & 03",
    ];
    for (numbers, second_copy) in cases
        .into_iter()
        .map(|n| (n, false))
        .chain([("S01E01-02", true), ("S01E01-S01E02", true)])
    {
        let Some((fx, _top, _worker)) = with_worker("upgrade_episodes").await else {
            return;
        };
        allow_replacement(&fx, true).await;
        library(&fx, "series", "show", "Series", true).await;
        video(&fx.downloads.join(SHOW).join(episode_name(2)));
        grab(&fx, &show_grab("UPGRADE3"), "confirmed", true).await;
        download(&fx, "UPGRADE3", &fx.content(SHOW), 1.0).await;
        let season = fx
            .shows
            .join("Series/Fixture Show (2001) {tvdb-74343}/Season 01");
        video(&season.join(format!(
            "Fixture Show (2001) - {numbers} [WEBDL-720p]-OLD.mkv"
        )));
        if second_copy {
            video(&season.join("Fixture Show (2001) - S01E02 [WEBDL-720p]-OTHER.mkv"));
        }
        let before = entries(&season);
        settle(&fx.deps).await;
        upgrade_request(&fx, Value::Null, StatusCode::BAD_REQUEST).await;
        assert_eq!(entries(&season), before);
        assert!(place_acts(&fx).await.is_empty(), "{numbers}");
        fx.db.drop_db().await;
    }
}

#[tokio::test]
async fn replacement_respects_protection_added_while_dispatch_waits_for_the_library() {
    use singularr::policy::{ActivePolicy, BUILTIN, PolicySource};
    for tag in [false, true] {
        let Some((fx, _top, _worker)) = with_worker("upgrade_late_protection").await else {
            return;
        };
        allow_replacement(&fx, true).await;
        feature_download(&fx, "films", "UPGRADE4").await;
        if tag {
            sqlx::raw_sql("INSERT INTO titles(ext_key,kind,title,sort_title,tmdb_id,year) VALUES ('movie:tmdb:4242','movie','Fixture Film','fixture film',4242,1999);
            INSERT INTO engine_state(engine,kind) VALUES ('plex-a','plex');
            INSERT INTO libraries(id,name,kind,integration,section_key,machine_id) VALUES ('s1','Cinema','movie','plex-a','1','m1');
            INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,tags) SELECT 'radarr',44,id,'s1','{}' FROM titles WHERE tmdb_id=4242;")
            .execute(fx.pool()).await.unwrap();
            let text = format!(
                "{BUILTIN}\n[[protections]]\nid = \"keep\"\nlabel = \"Keep this title\"\nwhy = \"Kept as imported.\"\ntags = [\"keep\"]\n"
            );
            fx.st
                .policy
                .replace(ActivePolicy::from_text(&text, PolicySource::Builtin).unwrap());
        }
        let original = fx
            .movies
            .join("Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [WEBDL-720p]-OLD.mkv");
        video(&original);
        let old = grow(&original, 544);
        settle(&fx.deps).await;
        let review = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
        upgrade_request(&fx, review, StatusCode::OK).await;
        let id = upgrade_act(&fx).await;
        let mut guard = fx.pool().begin().await.unwrap();
        let locker: i32 = sqlx::query_scalar(
            "SELECT pg_backend_pid() FROM defined_libraries WHERE id='films' FOR UPDATE",
        )
        .fetch_one(&mut *guard)
        .await
        .unwrap();
        let outbox = fx.deps.outbox.clone();
        let send = tokio::spawn(async move { outbox.send(id).await.unwrap() });
        tokio::time::timeout(Duration::from_secs(15),async {
        loop {
            let waiting:bool=sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)) AND query LIKE '%defined_libraries%FOR SHARE%')")
                .bind(locker).fetch_one(fx.pool()).await.unwrap();
            if waiting {break;}
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }).await.expect("dispatch reached the last library check");
        if tag {
            sqlx::query("UPDATE title_engines SET tags='{keep}' WHERE engine='radarr'")
                .execute(fx.pool())
                .await
                .unwrap();
        } else {
            singularr::processing::protections::set(
                fx.pool(),
                &fx.st.journal,
                "movie",
                4242,
                None,
                "user:owner",
            )
            .await
            .unwrap();
        }
        guard.commit().await.unwrap();
        send.await.unwrap();
        assert_eq!(act_state(&fx, id).await.0, "failed");
        assert_eq!(std::fs::read(&original).unwrap(), old);
        fx.db.drop_db().await;
    }
}

#[tokio::test]
async fn replacement_honors_unread_protecting_tags_even_if_the_catalog_arrives_late() {
    let top = Folder::new("upgrade-tag-worker");
    let socket = socket_in(&top.0).display().to_string();
    let Some(fx) = fixture_with(
        "upgrade_late_tag",
        &[
            ("SINGULARR_PLACEMENT_SOCKET", &socket),
            ("BRIDGE_URL", super::BRIDGE),
        ],
    )
    .await
    else {
        return;
    };
    let _worker = start(&top.0, &[&fx.movies, &fx.shows], &fx.downloads);
    allow_replacement(&fx, true).await;
    feature_download(&fx, "films", "UPGRADE5").await;
    let original = fx
        .movies
        .join("Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [WEBDL-720p]-OLD.mkv");
    video(&original);
    let old = grow(&original, 310);
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert!(row.title_id.is_none());
    let before = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
    sqlx::raw_sql("INSERT INTO titles(ext_key,kind,title,sort_title,tmdb_id,year) VALUES ('movie:tmdb:4242','movie','Fixture Film','fixture film',4242,1999);
        INSERT INTO engine_state(engine,kind) VALUES ('plex-a','plex');
        INSERT INTO libraries(id,name,kind,integration,section_key,machine_id) VALUES ('s1','Cinema','movie','plex-a','1','m1');
        INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,tags) SELECT 'radarr',44,id,'s1','{bridge-keep}' FROM titles WHERE tmdb_id=4242;")
        .execute(fx.pool()).await.unwrap();
    let response = upgrade_request(&fx, Value::Null, StatusCode::BAD_REQUEST).await;
    assert!(response.to_string().contains("protected"), "{response}");
    upgrade_request(&fx, before, StatusCode::BAD_REQUEST).await;
    assert_eq!(std::fs::read(&original).unwrap(), old);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_library_that_links_shares_the_download_s_file_and_copies_none() {
    let Some((fx, _top, _worker)) = with_worker("place_link").await else {
        return;
    };
    switch_on(&fx).await;
    feature_download(&fx, "films", "PAPA1").await;
    // The owner's choice after the grab: how a file arrives is read when it is placed.
    sqlx::query(
        "UPDATE defined_libraries SET definition=definition||'{\"importMode\":\"hardlink\"}',
             revision=revision+1 WHERE id='films'",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let source = fx.downloads.join(FILM).join(format!("{FILM}.mkv"));
    let before = entry(&source, String::from("film"));
    settle(&fx.deps).await;
    let intent = intent_of(&fx).await;
    assert!(intent.link);
    deliver(&fx).await;
    settle(&fx.deps).await;
    let files = placed(&fx).await;
    assert_eq!(files.len(), 1, "{files:?}");
    let installed = entry(Path::new(&files[0].0), String::from("film"));
    let after = entry(&source, String::from("film"));
    assert_eq!(installed, after, "one file with two names");
    assert_eq!((before.5, after.5), (1, 2));
    // Its bytes, mode, owner, inode and time are the download's.
    assert_eq!(
        (&after.1, after.2, after.3, after.4, after.6, after.7),
        (&before.1, before.2, before.3, before.4, before.6, before.7)
    );
    // The client removes its download: the import stays placed, and the file readable.
    std::fs::remove_dir_all(fx.downloads.join(FILM)).unwrap();
    look_now(&fx).await;
    settle(&fx.deps).await;
    assert_eq!(placed(&fx).await.len(), 1);
    assert_eq!(std::fs::read(&files[0].0).unwrap(), before.1);
    fx.db.drop_db().await;
}
