//! Imports from a folder that is no download client's (#786), and the four ways a file gets into a
//! library (#785): the owner looks into a folder Singularr is given, says what its videos are, and
//! the same steps and the same worker import them. The placement worker runs as its own process on
//! the test's folders.
use super::native_import::{
    FILM, Fx, OWNER, download, kinds_after, library, only, settle, video, wait_of, write,
};
use super::native_place::{
    Worker, deliver, entries, look_now, start_with, switch_on, with_worker_and,
};
use super::{Folder, QBIT, StatusCode, call, routes, runtime, start_sync_jobs};
use serde_json::{Value, json};
use singularr_sdk::http::Method;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const FOLDER: &str = "/api/v1/imports/folder";

/// A fixture with a folder of the owner's own beside the downloads, the worker given both.
struct Own {
    fx: Fx,
    given: PathBuf,
    _folders: [Folder; 2],
    _worker: Worker,
}

async fn own(name: &str) -> Option<Own> {
    own_with(name, &[]).await
}

async fn own_with(name: &str, more: &[(&str, &str)]) -> Option<Own> {
    let ours = Folder::new(&format!("{name}-given"));
    let given = ours.0.join("discs");
    std::fs::create_dir_all(&given).unwrap();
    let path = given.display().to_string();
    let mut env = vec![("SINGULARR_NATIVE_IMPORT_ROOT", path.as_str())];
    env.extend_from_slice(more);
    let (fx, top, worker) = with_worker_and(name, &env).await?;
    drop(worker);
    // The same worker, with the owner's folder among those it reads from.
    let worker = start_with(&top.0, &[&fx.movies, &fx.shows], &[&fx.downloads, &given]);
    switch_on(&fx).await;
    let app = routes::router(fx.st.clone());
    let (status, _, detail) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/placement",
        OWNER,
        Some(r#"{"actions": {"write-subtitles": "act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    library(&fx, "films", "movie", "Films", false).await;
    library(&fx, "series", "show", "Series", false).await;
    let tmdb = "https://api.themoviedb.org/3";
    fx.recorded.answer(
        Method::Get,
        &format!("{tmdb}/search/movie?query=Fixture%20Film&"),
        200,
        &json!({"results": [{"id": 4242, "title": "Fixture Film", "release_date": "1999-05-01"}]})
            .to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{tmdb}/search/tv?query=Fixture%20Show&"),
        200,
        &json!({"results": [{"id": 4343, "name": "Fixture Show", "first_air_date": "2001-01-01"}]})
            .to_string(),
    );
    Some(Own {
        fx,
        given,
        _folders: [ours, top],
        _worker: worker,
    })
}

impl Own {
    fn at(&self, name: &str) -> PathBuf {
        self.given.join(name)
    }
}

/// A video that lies there for a while.
fn old(path: &Path) {
    video(path);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(7200))
        .unwrap();
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

type Who<'a> = &'a [(&'a str, &'a str)];

async fn send(
    fx: &Fx,
    method: &str,
    path: &str,
    who: Who<'_>,
    body: &Value,
) -> (StatusCode, Value) {
    let sent = (method != "GET").then(|| body.to_string());
    let app = routes::router(fx.st.clone());
    let (status, _, answer) = call(&app, method, path, who, sent.as_deref()).await;
    (status, answer)
}

/// What a folder holds; without one, the folders Singularr is given.
async fn look(fx: &Fx, folder: Option<&str>, expected: StatusCode) -> Value {
    let path = match folder {
        Some(f) => format!("{FOLDER}?path={}", f.replace(' ', "%20")),
        None => FOLDER.to_string(),
    };
    let (status, answer) = send(fx, "GET", &path, OWNER, &Value::Null).await;
    assert_eq!(status, expected, "{answer}");
    answer
}

fn film(files: &[&Path]) -> Value {
    let files: Vec<String> = files.iter().map(|f| text(f)).collect();
    json!({"files": files, "library": "films", "tmdbId": 4242, "byNames": true})
}

async fn begin(fx: &Fx, body: &Value) -> Value {
    let (status, answer) = send(fx, "POST", FOLDER, OWNER, body).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    answer
}

/// Why these files are not imported.
async fn refused(fx: &Fx, body: &Value) -> String {
    let (status, answer) = send(fx, "POST", FOLDER, OWNER, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    answer["detail"].as_str().unwrap().to_string()
}

/// Every pass and every act there is to do now.
async fn finish(fx: &Fx) {
    for _ in 0..2 {
        look_now(fx).await;
        settle(&fx.deps).await;
        deliver(fx).await;
    }
    look_now(fx).await;
    settle(&fx.deps).await;
}

/// What became of every file and every subtitle, for a test that fails.
async fn why(fx: &Fx) -> String {
    let files: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT relative, state, reason FROM native_import_files ORDER BY import_id, ordinal",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    let subtitles: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT origin, state, problem FROM library_subtitles ORDER BY id")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    format!("{files:?} {subtitles:?}")
}

fn names(folder: &Path) -> Vec<String> {
    let mut out: Vec<String> = entries(folder).into_iter().map(|e| e.0).collect();
    out.sort();
    out
}

/// The videos in the films library, by full path.
fn placed(fx: &Fx) -> Vec<PathBuf> {
    names(&fx.movies.join("Films"))
        .into_iter()
        .filter(|n| n.ends_with(".mkv"))
        .map(|n| fx.movies.join("Films").join(n))
        .collect()
}

#[tokio::test]
async fn a_folder_shows_what_it_holds_and_only_a_folder_singularr_is_given() {
    let Some(o) = own("folder_look").await else {
        return;
    };
    let fx = &o.fx;
    old(&o.at(&format!("rips/{FILM}/{FILM}.mkv")));
    old(&o.at("rips/Fixture Show/Season 1/01 - Pilot.mkv"));
    old(&o.at("rips/Fixture Show/Season 1/02 - Two.mkv"));
    write(&o.at("rips/notes.txt"), b"no video");
    old(&o.at("rips/.trash/Old Film (1990).mkv"));
    // The folders themselves first: the downloads, and the owner's.
    let top = look(fx, None, StatusCode::OK).await;
    let folders: Vec<&str> = top["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(folders.contains(&text(&o.given).as_str()), "{top}");
    assert!(folders.contains(&text(&fx.downloads).as_str()), "{top}");
    let seen = look(fx, Some(&text(&o.at("rips"))), StatusCode::OK).await;
    assert_eq!(seen["above"], json!(text(&o.given)));
    let named: Vec<&str> = seen["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(named, ["Fixture Show", FILM], "{seen}");
    let groups = seen["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{seen}");
    let of = |kind: &str| groups.iter().find(|g| g["kind"] == kind).unwrap();
    let (movie, show) = (of("movie"), of("show"));
    assert_eq!(
        (&movie["title"], &movie["year"], &movie["tmdbId"]),
        (&json!("Fixture Film"), &json!(1999), &json!(4242))
    );
    assert_eq!(
        (
            &show["tmdbId"],
            &show["season"],
            &show["files"][1]["episodes"]
        ),
        (&json!(4343), &json!(1), &json!([2]))
    );
    assert_eq!(movie["files"][0]["chosen"], true);
    // No folder of anyone else's, none by a way around, and none that is a library's.
    let outside = o.given.parent().unwrap();
    for path in [
        text(outside),
        "/etc".to_string(),
        format!("{}/../", text(&o.given)),
        format!("{}/rips/../../", text(&o.given)),
        format!("{}/rips/./x", text(&o.given)),
        "discs".to_string(),
    ] {
        look(fx, Some(&path), StatusCode::BAD_REQUEST).await;
    }
    look(
        fx,
        Some(&text(&fx.movies.join("Films"))),
        StatusCode::BAD_REQUEST,
    )
    .await;
    look(fx, Some(&text(&o.at("gone"))), StatusCode::NOT_FOUND).await;
    // A link that leads out of the folder is not followed.
    std::os::unix::fs::symlink(outside, o.at("way-out")).unwrap();
    let seen = look(fx, Some(&text(&o.given)), StatusCode::OK).await;
    assert!(!seen.to_string().contains("way-out"), "{seen}");
    let (status, _) = send(
        fx,
        "GET",
        &format!("{FOLDER}?path={}/way-out", text(&o.given)),
        OWNER,
        &Value::Null,
    )
    .await;
    assert!(status.is_client_error(), "{status}");
    o.fx.db.drop_db().await;
}

#[tokio::test]
async fn a_movie_of_a_folder_goes_in_by_its_name_and_the_folder_keeps_the_rest() {
    let Some(o) = own("folder_film").await else {
        return;
    };
    let fx = &o.fx;
    let source = o.at(&format!("{FILM}/{FILM}.mkv"));
    video(&source);
    write(
        &o.at(&format!("{FILM}/{FILM}.en.srt")),
        b"1\n00:00:01,000 --> 00:00:02,000\nHello\n",
    );
    old(&o.at(&format!("{FILM}/Another Film (2003).mkv")));
    let begun = begin(fx, &film(&[&source])).await;
    assert_eq!(
        (&begun["fromFolder"], &begun["byHand"], &begun["title"]),
        (&json!(true), &json!(true), &json!("Fixture Film")),
        "{begun}"
    );
    assert_eq!(
        refused(fx, &film(&[&source])).await,
        "Another import of these files is open."
    );
    // Written a moment ago, it may still be on its way: it waits, and goes in once it is quiet.
    finish(fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(wait_of(&row).2, Some("Still being copied"));
    old(&source);
    finish(fx).await;
    // The subtitles follow the video, by an act of their own.
    super::native_replacements::finish(fx).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "placed", "{:?}", wait_of(&row));
    // The chosen file and its subtitles, and nothing else of the folder.
    assert!(
        files.iter().all(|f| !f.name().contains("Another")),
        "{files:?}"
    );
    let library = names(&fx.movies.join("Films"));
    assert_eq!(placed(fx).len(), 1, "{library:?}");
    assert!(
        library.iter().any(|n| n.ends_with(".srt")),
        "{library:?} {}",
        why(fx).await
    );
    assert!(
        !library.iter().any(|n| n.contains("Another")),
        "{library:?}"
    );
    // The source stays as it was.
    assert!(source.is_file());
    assert_eq!(kinds_after(fx.pool(), "file_imported").await, 1);
    // The folder says so now, and the other film can still go in.
    let seen = look(fx, Some(&text(&o.at(FILM))), StatusCode::OK).await;
    assert!(seen.to_string().contains("Another Film"), "{seen}");
    o.fx.db.drop_db().await;
}

#[tokio::test]
async fn episodes_go_in_by_their_names_and_a_file_whose_name_is_open_waits_for_the_match() {
    let Some(o) = own("folder_show").await else {
        return;
    };
    let fx = &o.fx;
    let files: Vec<PathBuf> = [1, 2]
        .iter()
        .map(|n| o.at(&format!("Fixture Show/Season 1/0{n} - Name.mkv")))
        .collect();
    for f in &files {
        old(f);
    }
    let paths: Vec<String> = files.iter().map(|f| text(f)).collect();
    begin(
        fx,
        &json!({"files": paths, "library": "series", "tmdbId": 4343, "season": 1,
                "byNames": true, "origin": "dvd"}),
    )
    .await;
    finish(fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "placed", "{}", why(fx).await);
    let season = names(&fx.shows.join("Series"));
    for n in ["S01E01", "S01E02"] {
        assert!(season.iter().any(|f| f.contains(n)), "{season:?}");
    }
    // Their plain names say no quality the profile takes: the owner chose them all the same.
    let taken: Vec<Option<String>> =
        sqlx::query_scalar("SELECT confirmed_by FROM native_import_files WHERE kind = 'video'")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    assert!(
        taken
            .iter()
            .all(|by| by.as_deref() == Some("user:owner@example.com")),
        "{taken:?}"
    );
    // What the owner said of it, and what the file shows, is in its name.
    assert!(season.iter().any(|f| f.contains("DVD-")), "{season:?}");
    // Never in place of a file the library holds.
    let better = o.at("Other rips/Fixture Show/Season 1/01 - Name.mkv");
    old(&better);
    begin(
        fx,
        &json!({"files": [text(&better)], "library": "series", "tmdbId": 4343, "season": 1,
                "byNames": true}),
    )
    .await;
    finish(fx).await;
    assert_eq!(names(&fx.shows.join("Series")), season);
    // A name that says no episode is never guessed.
    let unnamed = o.at("Fixture Show/title_t03.mkv");
    old(&unnamed);
    begin(
        fx,
        &json!({"files": [text(&unnamed)], "library": "series", "tmdbId": 4343, "season": 1,
                "byNames": true}),
    )
    .await;
    finish(fx).await;
    let waiting: (String, Option<String>) =
        sqlx::query_as("SELECT state, wait_class FROM native_imports ORDER BY id DESC LIMIT 1")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_eq!(waiting.0, "unmatched", "{waiting:?}");
    assert_eq!(names(&fx.shows.join("Series")), season);
    o.fx.db.drop_db().await;
}

#[tokio::test]
async fn files_that_are_not_ready_or_not_videos_or_not_given_are_refused_with_why() {
    let Some(o) = own("folder_refused").await else {
        return;
    };
    let fx = &o.fx;
    let source = o.at(&format!("{FILM}.mkv"));
    old(&source);
    write(&o.at("notes.txt"), b"no video");
    let given = "Singularr is not given this folder.";
    for (path, why) in [
        (o.at("notes.txt"), "Choose video files."),
        (PathBuf::from("/etc/passwd"), given),
        (PathBuf::from("/etc/film.mkv"), given),
        (o.given.join("../film.mkv"), given),
        (o.given.clone(), given),
        (fx.movies.join("Films/x.mkv"), given),
    ] {
        assert_eq!(refused(fx, &film(&[&path])).await, why, "{}", text(&path));
    }
    assert_eq!(refused(fx, &film(&[])).await, "Choose at least one file.");
    // Not for anyone but the owner, and not by a key.
    let (status, _) = send(
        fx,
        "POST",
        FOLDER,
        &[("x-auth-request-email", "someone@example.com")],
        &film(&[&source]),
    )
    .await;
    assert!(status.is_client_error(), "{status}");
    // A download that is not finished holds its files back; a finished one's go in by any method.
    let part = fx.downloads.join(FILM).join(format!("{FILM}.mkv"));
    old(&part);
    download(fx, "HALF1", &fx.content(FILM), 0.5).await;
    assert_eq!(refused(fx, &film(&[&part])).await, "Still downloading");
    sqlx::query("UPDATE downloads SET progress = 1, status = 'seeding'")
        .execute(fx.pool())
        .await
        .unwrap();
    begin(fx, &film(&[&part])).await;
    // A chosen file that is gone, or is a link, is not imported.
    let link = o.at("Linked Film (1999).mkv");
    std::os::unix::fs::symlink("/etc/hostname", &link).unwrap();
    let mut body = film(&[&link]);
    body["tmdbId"] = json!(4244);
    begin(fx, &body).await;
    finish(fx).await;
    let state: String =
        sqlx::query_scalar("SELECT state FROM native_imports ORDER BY id DESC LIMIT 1")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_ne!(state, "placed");
    assert_eq!(placed(fx).len(), 1, "only the finished download's");
    o.fx.db.drop_db().await;
}

/// A torrent a person added in the client and imported from its folder belongs to nobody until the
/// import: then it has left the queue, and History says that it still seeds.
#[tokio::test]
async fn a_torrent_imported_from_its_folder_leaves_the_queue() {
    let client = [("QBIT_URL", QBIT), ("QBIT_PASS", "p")];
    let Some(o) = own_with("folder_torrent", &client).await else {
        return;
    };
    let fx = &o.fx;
    let source = fx.downloads.join(FILM).join(format!("{FILM}.mkv"));
    old(&source);
    let bytes = std::fs::metadata(&source).unwrap().len();
    let login = [("set-cookie", "SID=test; path=/")];
    fx.recorded
        .answer_with(Method::Post, "/api/v2/auth/login", 200, "Ok.", &login);
    let hash = "a".repeat(40);
    let read = async |size: u64| {
        let torrents = json!([{
            "hash": hash, "name": "Fixture Film as shared", "category": "", "state": "stalledUP",
            "progress": 1, "size": size, "added_on": 1763800000, "completion_on": 1763800100,
            "seeding_time": 60, "save_path": text(&fx.downloads), "content_path": fx.content(FILM),
            "ratio": 0, "tags": "", "dlspeed": 0, "eta": 0, "num_seeds": 0, "num_leechs": 0}]);
        fx.recorded.answer(
            Method::Get,
            "/api/v2/torrents/info",
            200,
            &torrents.to_string(),
        );
        let (jobs, sync) = start_sync_jobs(&fx.st).await;
        let ended = runtime::run_and_wait(fx.pool(), "qbittorrent:downloads", json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(ended.ok(), "{ended:?}");
        jobs.stop().await;
        sync.stop();
        let (_, answer) = send(fx, "GET", "/api/v1/activity/queue", OWNER, &Value::Null).await;
        answer["queue"].as_array().unwrap().clone()
    };
    // Nobody claims it. With every manager heard that is said, and it waits for the owner.
    read(bytes).await;
    sqlx::query("UPDATE downloads SET orphan = true, orphan_reason = 'Nobody claims it'")
        .execute(fx.pool())
        .await
        .unwrap();
    let waits = read(bytes).await;
    let [row] = &waits[..] else {
        panic!("one row: {waits:?}")
    };
    assert_eq!(row["stage"], "unassigned", "{row}");
    assert!(row["attention"]["reason"].is_string(), "{row}");

    begin(fx, &film(&[&source])).await;
    finish(fx).await;
    assert_eq!(placed(fx).len(), 1, "{}", why(fx).await);
    // The film is a small part of what this one holds: the rest still belongs to nobody.
    let left = read(bytes * 3).await;
    assert_eq!(left[0]["stage"], "unassigned", "{left:?}");
    let left = read(bytes).await;
    assert!(left.is_empty(), "{left:?}");
    let (_, one) = send(
        fx,
        "GET",
        &format!("/api/v1/activity/queue?ids=q-{hash}"),
        OWNER,
        &Value::Null,
    )
    .await;
    assert_eq!(one["queue"][0]["stage"], "seeding", "{one}");
    let (_, history) = send(fx, "GET", "/api/v1/activity/history", OWNER, &Value::Null).await;
    let row = &history["history"][0];
    assert_eq!(
        (&row["event"], &row["by"], &row["seeding"]),
        (&json!("imported"), &json!("person"), &json!("qBittorrent")),
        "{history}"
    );
    o.fx.db.drop_db().await;
}

#[tokio::test]
async fn each_method_leaves_the_source_as_it_says() {
    use std::os::unix::fs::MetadataExt;
    let Some(o) = own("folder_methods").await else {
        return;
    };
    let fx = &o.fx;
    let folder = text(&fx.movies.join("Films"));
    let ask = |query: String| async move {
        let path = format!("/api/v1/imports/methods?{query}");
        send(fx, "GET", &path, OWNER, &Value::Null).await
    };
    let (status, ways) = ask("library=films".to_string()).await;
    assert_eq!(status, StatusCode::OK, "{ways}");
    assert_eq!(ask(format!("folder={folder}")).await.1, ways);
    // A folder the worker does not write in allows none, and says so.
    let (status, none) = ask("folder=/etc".to_string()).await;
    assert_eq!(status, StatusCode::OK, "{none}");
    assert!(
        none.as_array()
            .unwrap()
            .iter()
            .all(|w| w["copy"] == false && w["problem"].is_string()),
        "{none}"
    );
    assert_eq!(
        ask("library=gone".to_string()).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(ask(String::new()).await.0, StatusCode::BAD_REQUEST);
    let mine = ways
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["source"] == json!(text(&o.given)))
        .unwrap();
    assert_eq!(
        (
            &mine["copy"],
            &mine["symlink"],
            &mine["move"],
            &mine["problem"]
        ),
        (&json!(true), &json!(true), &json!(true), &Value::Null),
        "{ways}"
    );
    for method in ["copy", "hardlink", "symlink", "move"] {
        let source = o.at(&format!("{method}/{FILM}.mkv"));
        old(&source);
        let bytes = std::fs::read(&source).unwrap();
        let before = std::fs::metadata(&source).unwrap();
        let mut body = film(&[&source]);
        body["method"] = json!(method);
        begin(fx, &body).await;
        finish(fx).await;
        let (state, reason): (String, Option<String>) = sqlx::query_as(
            "SELECT state, wait_reason FROM native_imports ORDER BY id DESC LIMIT 1",
        )
        .fetch_one(fx.pool())
        .await
        .unwrap();
        assert_eq!(state, "placed", "{method}: {reason:?}");
        let installed = placed(fx);
        assert_eq!(installed.len(), 1, "{method}: {installed:?}");
        let path = &installed[0];
        assert_eq!(std::fs::read(path).unwrap(), bytes, "{method}");
        let (own, through) = (
            std::fs::symlink_metadata(path).unwrap(),
            std::fs::metadata(path).unwrap(),
        );
        match method {
            "copy" => {
                assert!(source.is_file());
                assert_ne!(own.ino(), before.ino());
            }
            "hardlink" => {
                assert_eq!((own.ino(), own.nlink()), (before.ino(), 2));
            }
            "symlink" => {
                assert!(own.file_type().is_symlink());
                assert_eq!(std::fs::read_link(path).unwrap(), source);
                assert_eq!(through.ino(), before.ino());
            }
            _ => {
                assert!(!source.exists(), "a move leaves nothing behind");
                assert!(!own.file_type().is_symlink());
            }
        }
        // The next method starts from an empty library.
        std::fs::remove_file(path).unwrap();
        sqlx::query("DELETE FROM native_imports")
            .execute(fx.pool())
            .await
            .unwrap();
    }
    o.fx.db.drop_db().await;
}
