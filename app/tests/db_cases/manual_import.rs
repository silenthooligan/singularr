//! An import the owner starts for a finished download no grab names, and the owner's match of an
//! import's files (#654): shown first, written only as shown, placed by the same steps and the
//! same worker as every other import. The placement worker runs as its own process on the test's
//! folders.
use super::native_import::{
    FILM, Fx, OWNER, SHOW, download, feature_download, film, grab, imports, kinds_after, library,
    only, settle, video, wait_of, write,
};
use super::native_place::{
    allow_replacement, entries, episode_name, grow, look_now, switch_on, upgrade_act,
    upgrade_request, with_worker,
};
use super::{Area, Grant, StatusCode, call, granted, routes};
use serde_json::{Value, json};
use singularr::acquire::grabs::store::claimed;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, SystemTime};

const FILMS: &str = "Films/Fixture Film (1999) {tmdb-4242}";
const SEASON: &str = "Series/Fixture Show (2001) {tvdb-74343}/Season 01";
const CHANGED: &str = "The file, library or decision changed. Review this import again.";

async fn send(fx: &Fx, method: &str, path: &str, body: &Value) -> (StatusCode, Value) {
    let sent = (method != "GET").then(|| body.to_string());
    let (status, _, answer) = call(
        &routes::router(fx.st.clone()),
        method,
        path,
        OWNER,
        sent.as_deref(),
    )
    .await;
    (status, answer)
}

/// The owner imports a download by hand.
async fn begin(fx: &Fx, library: &str, hash: &str, tmdb: i64, season: Option<i32>) -> Value {
    let (status, answer) = send(
        fx,
        "POST",
        "/api/v1/imports",
        &ask(library, hash, tmdb, season),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    answer
}

fn ask(library: &str, hash: &str, tmdb: i64, season: Option<i32>) -> Value {
    json!({"client": "qbittorrent", "downloadId": hash, "library": library, "tmdbId": tmdb,
        "season": season})
}

/// Why it is not begun.
async fn not_begun(fx: &Fx, body: &Value, expected: StatusCode) -> String {
    let (status, answer) = send(fx, "POST", "/api/v1/imports", body).await;
    assert_eq!(status, expected, "{answer}");
    answer["detail"].as_str().unwrap().to_string()
}

/// What the one import's files can be.
async fn choices(fx: &Fx) -> Value {
    let (row, _) = only(fx.pool()).await;
    let path = format!("/api/v1/imports/{}/match", row.id);
    let (status, answer) = send(fx, "GET", &path, &Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

/// The ordinal of a file of the one import.
async fn at(fx: &Fx, name: &str) -> i32 {
    let (_, files) = only(fx.pool()).await;
    super::native_import::file(&files, name).ordinal
}

async fn matched(fx: &Fx, files: &Value, confirm: Value, expected: StatusCode) -> Value {
    let (row, _) = only(fx.pool()).await;
    let body = json!({"revision": row.revision, "files": files, "confirm": confirm});
    let path = format!("/api/v1/imports/{}/match", row.id);
    let (status, answer) = send(fx, "POST", &path, &body).await;
    assert_eq!(status, expected, "{answer}");
    answer
}

async fn preview(fx: &Fx, files: &Value) -> Value {
    matched(fx, files, Value::Null, StatusCode::OK).await
}

/// Why these files cannot be matched so.
async fn refused(fx: &Fx, files: Value) -> String {
    let answer = matched(fx, &files, Value::Null, StatusCode::BAD_REQUEST).await;
    answer["detail"].as_str().unwrap().to_string()
}

/// The one row Downloads shows.
async fn queued(fx: &Fx) -> Value {
    let (status, answer) = send(fx, "GET", "/api/v1/activity/queue", &Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let rows = answer["queue"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{answer}");
    rows[0].clone()
}

/// Every pass and every act there is to do now.
async fn finish(fx: &Fx) {
    for _ in 0..2 {
        look_now(fx).await;
        settle(&fx.deps).await;
        super::native_place::deliver(fx).await;
    }
    look_now(fx).await;
    settle(&fx.deps).await;
}

fn names(folder: &Path) -> Vec<String> {
    let mut out: Vec<String> = entries(folder).into_iter().map(|e| e.0).collect();
    out.sort();
    out
}

async fn acts(fx: &Fx) -> Vec<(String, String)> {
    sqlx::query_as("SELECT action, actor FROM acts WHERE integration = 'placement' ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

/// A finished torrent of these files in a folder of its own, under a name the client lists.
async fn torrent(fx: &Fx, hash: &str, name: &str, files: &[&str]) {
    for f in files {
        video(&fx.downloads.join(name).join(f));
    }
    download(fx, hash, &fx.content(name), 1.0).await;
    sqlx::query("UPDATE downloads SET name = $2 WHERE hash = $1")
        .bind(hash)
        .bind(name)
        .execute(fx.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_download_no_grab_names_goes_in_once_the_owner_said_what_it_is() {
    let Some((fx, _top, _worker)) = with_worker("manual_film").await else {
        return;
    };
    switch_on(&fx).await;
    library(&fx, "films", "movie", "Films", true).await;
    torrent(&fx, "HAND1", FILM, &[&format!("{FILM}.mkv"), "extras.mkv"]).await;
    sqlx::query("UPDATE downloads SET orphan = true, orphan_reason = 'No manager'")
        .execute(fx.pool())
        .await
        .unwrap();
    let shown = queued(&fx).await;
    assert_eq!(
        (&shown["stage"], &shown["import"]),
        (&json!("unassigned"), &Value::Null)
    );
    // Downloads names it in lower case.
    let begun = begin(&fx, "films", "hand1", 4242, None).await;
    assert_eq!(
        (&begun["state"], &begun["byHand"], &begun["title"]),
        (&json!("found"), &json!(true), &json!("Fixture Film"))
    );
    // One import of a download at a time, however often it is asked for.
    let why = not_begun(
        &fx,
        &ask("films", "HAND1", 4242, None),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(why, "Another import of this download is open.");
    // Read like any other, it waits for the owner and places nothing.
    finish(&fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        wait_of(&row),
        ("unmatched", Some("unmatched"), Some("Needs a match"))
    );
    assert!(acts(&fx).await.is_empty());
    // Downloads shows it as the title the owner named, with what it waits for.
    let shown = queued(&fx).await;
    assert_eq!(shown["title"]["id"], "movie-4242", "{shown}");
    assert_eq!(shown["title"]["title"], "Fixture Film");
    assert_eq!(shown["nativeLibraryId"], "films");
    assert_eq!(shown["stage"], "importing");
    assert_eq!(shown["attention"]["reason"], "Needs a match");
    assert_eq!(shown["import"]["byHand"], true);
    assert_eq!(shown["import"]["actions"][0], "match");
    // The download is Singularr's now, no manager's.
    let ids = ["HAND1".to_string()];
    let claimed = claimed(fx.pool(), "qbittorrent", &ids).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].0, "HAND1");
    let offered = choices(&fx).await;
    assert_eq!(offered["kind"], "movie");
    assert!(
        offered["editions"].as_array().unwrap().len() > 3,
        "{offered}"
    );
    let main = at(&fx, &format!("{FILM}.mkv")).await;
    let pick = json!([{"ordinal": main, "edition": "extended"}]);
    // Shown first: its cut is the owner's word, whatever its name says.
    let shown = preview(&fx, &pick).await;
    assert_eq!(shown["ready"], true, "{shown}");
    assert_eq!(shown["files"][0]["outcome"], "place");
    assert_eq!(shown["files"][0]["decision"], "No file held");
    let target = shown["files"][0]["target"].as_str().unwrap().to_string();
    assert!(
        target.starts_with("Fixture Film (1999) {imdb-tt0004242} {edition-Extended} [WEBDL-1080p]"),
        "{target}"
    );
    finish(&fx).await;
    assert!(names(&fx.movies.join("Films")).is_empty());
    let sent = matched(&fx, &pick, shown.clone(), StatusCode::OK).await;
    assert_eq!(sent["queued"], true);
    // Pressed twice: the import moved on, nothing more is written.
    let again = matched(&fx, &pick, shown, StatusCode::BAD_REQUEST).await;
    assert_eq!(again["detail"], "This import takes no match now.");
    finish(&fx).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(row.state, "placed", "{row:?} {files:?}");
    assert_eq!(row.matched_by.as_deref(), Some("user:owner@example.com"));
    assert_eq!(names(&fx.movies.join(FILMS)), [target]);
    assert_eq!(
        acts(&fx).await,
        [("place".to_string(), "user:owner@example.com".to_string())]
    );
    // The download stays as it is, and the other video was left out.
    assert!(fx.downloads.join(FILM).join("extras.mkv").is_file());
    let shown = queued(&fx).await;
    assert_eq!(shown["import"]["state"], "placed", "{shown}");
    assert_eq!(shown["attention"], Value::Null);
    // Added again later under its id, it is another download.
    sqlx::query("UPDATE downloads SET added_at = now() + interval '1 hour'")
        .execute(fx.pool())
        .await
        .unwrap();
    let shown = queued(&fx).await;
    assert_eq!(
        (&shown["stage"], &shown["import"]),
        (&json!("unassigned"), &Value::Null)
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_season_is_matched_file_by_file() {
    let Some((fx, _top, _worker)) = with_worker("manual_season").await else {
        return;
    };
    switch_on(&fx).await;
    library(&fx, "series", "show", "Series", true).await;
    let double = "Fixture.Show.S01E01E02.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv";
    let odd = "Untold.1080p.WEB-DL.mkv";
    let third = episode_name(3);
    torrent(&fx, "HAND2", SHOW, &[double, odd, &third]).await;
    begin(&fx, "series", "HAND2", 4343, Some(1)).await;
    finish(&fx).await;
    let offered = choices(&fx).await;
    let file = |name: &str| {
        offered["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(file(double)["episodes"], json!([1, 2]));
    assert_eq!(file(&third)["episodes"], json!([3]));
    assert_eq!(file(odd)["suggested"], false);
    assert_eq!(offered["episodes"].as_array().unwrap().len(), 10);
    let (a, b, c) = (
        at(&fx, double).await,
        at(&fx, odd).await,
        at(&fx, &third).await,
    );
    let of = |ordinal: i32, episodes: &[i32]| json!({"ordinal": ordinal, "episodes": episodes});
    for (files, why) in [
        (json!([]), "Choose at least one file."),
        (json!([of(99, &[1])]), "Choose a video of this download."),
        (json!([of(a, &[1]), of(a, &[2])]), "A file is named twice."),
        (
            json!([of(a, &[1, 2]), of(b, &[2])]),
            "Two files for one episode.",
        ),
        (
            json!([of(b, &[11])]),
            "Episode 11 is not listed in this season.",
        ),
        (
            json!([of(b, &[4, 6])]),
            "One file holds episodes that follow one another.",
        ),
        (
            json!([{"ordinal": b, "episodes": [4], "edition": "extended"}]),
            "An episode has no edition.",
        ),
    ] {
        assert_eq!(refused(&fx, files).await, why);
    }
    assert!(
        refused(&fx, json!([of(b, &[])]))
            .await
            .starts_with("Choose the episode")
    );
    let picks = json!([of(a, &[2, 1]), of(b, &[5])]);
    let shown = preview(&fx, &picks).await;
    assert_eq!(shown["ready"], true, "{shown}");
    matched(&fx, &picks, shown, StatusCode::OK).await;
    finish(&fx).await;
    let season = names(&fx.shows.join(SEASON));
    assert_eq!(season.len(), 2, "{season:?}");
    assert!(
        season[0].starts_with("Fixture Show (2001) - S01E01-E02 - Episode 1 [WEBDL-1080p]"),
        "{season:?}"
    );
    assert!(
        season[1].starts_with("Fixture Show (2001) - S01E05 - Episode 5 [WEBDL-1080p]"),
        "{season:?}"
    );
    let (_, files) = only(fx.pool()).await;
    let left = files.iter().find(|f| f.ordinal == c).unwrap();
    assert_eq!(
        (left.state.as_str(), left.reason.as_deref()),
        ("skipped", Some("Not requested"))
    );
    fx.db.drop_db().await;
}

/// The film in a source the library's profile does not take, grabbed and refused.
async fn off_profile(fx: &Fx, hash: &str) -> i32 {
    library(fx, "films", "movie", "Films", true).await;
    let name = "Fixture.Film.1999.1080p.CAM.x264-GRP.mkv";
    video(&fx.downloads.join(FILM).join(name));
    grab(fx, &film("films", hash), "confirmed", true).await;
    download(fx, hash, &fx.content(FILM), 1.0).await;
    finish(fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "refused", "{row:?}");
    at(fx, name).await
}

#[tokio::test]
async fn a_refused_file_goes_in_only_when_the_owner_confirms_that_file() {
    let Some((fx, _top, _worker)) = with_worker("manual_refused").await else {
        return;
    };
    switch_on(&fx).await;
    let ordinal = off_profile(&fx, "HAND3").await;
    let plain = json!([{"ordinal": ordinal}]);
    let shown = preview(&fx, &plain).await;
    assert_eq!(
        (
            &shown["ready"],
            &shown["files"][0]["outcome"],
            &shown["files"][0]["acceptable"]
        ),
        (&json!(false), &json!("refused"), &json!(true)),
        "{shown}"
    );
    matched(&fx, &plain, shown, StatusCode::BAD_REQUEST).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "refused");
    let taken = json!([{"ordinal": ordinal, "accept": true}]);
    let shown = preview(&fx, &taken).await;
    assert_eq!(
        (&shown["ready"], &shown["files"][0]["outcome"]),
        (&json!(true), &json!("place")),
        "{shown}"
    );
    matched(&fx, &taken, shown, StatusCode::OK).await;
    finish(&fx).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!((row.state.as_str(), row.closed_at), ("placed", None));
    let placed = files.iter().find(|f| f.ordinal == ordinal).unwrap();
    assert_eq!(
        placed.confirmed_by.as_deref(),
        Some("user:owner@example.com")
    );
    assert_eq!(names(&fx.movies.join(FILMS)).len(), 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_refused_file_never_takes_the_place_of_one_the_library_holds() {
    let Some((fx, _top, _worker)) = with_worker("manual_held").await else {
        return;
    };
    switch_on(&fx).await;
    let held = fx
        .movies
        .join(FILMS)
        .join("Fixture Film (1999) [WEBDL-720p]-OLD.mkv");
    video(&held);
    let ordinal = off_profile(&fx, "HAND4").await;
    let taken = json!([{"ordinal": ordinal, "accept": true}]);
    let shown = preview(&fx, &taken).await;
    assert_eq!(
        (
            &shown["ready"],
            &shown["files"][0]["outcome"],
            &shown["files"][0]["acceptable"]
        ),
        (&json!(false), &json!("refused"), &json!(false)),
        "{shown}"
    );
    matched(&fx, &taken, shown, StatusCode::BAD_REQUEST).await;
    assert_eq!(names(held.parent().unwrap()).len(), 1);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_better_file_matched_by_hand_replaces_after_its_own_confirmation() {
    let Some((fx, _top, _worker)) = with_worker("manual_replace").await else {
        return;
    };
    switch_on(&fx).await;
    allow_replacement(&fx, true).await;
    library(&fx, "films", "movie", "Films", true).await;
    let held = fx
        .movies
        .join(FILMS)
        .join("Fixture Film (1999) [WEBDL-720p]-OLD.mkv");
    video(&held);
    grow(&held, 320);
    // A name that says nothing of the film.
    let odd = "abcdef.1080p.WEB-DL.H.264-GRP.mkv";
    torrent(&fx, "HAND5", "abcdef", &[odd]).await;
    begin(&fx, "films", "HAND5", 4242, None).await;
    finish(&fx).await;
    let picks = json!([{"ordinal": at(&fx, odd).await}]);
    let shown = preview(&fx, &picks).await;
    assert_eq!(
        (&shown["ready"], &shown["files"][0]["outcome"]),
        (&json!(true), &json!("replace")),
        "{shown}"
    );
    matched(&fx, &picks, shown, StatusCode::OK).await;
    finish(&fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        wait_of(&row),
        ("decided", Some("upgrade_held"), Some("Upgrade held"))
    );
    assert!(held.is_file());
    let review = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
    upgrade_request(&fx, review, StatusCode::OK).await;
    let act = upgrade_act(&fx).await;
    fx.deps.outbox.send(act).await.unwrap();
    let (_, sends) = super::native_place::act_state(&fx, act).await;
    fx.deps.outbox.confirm(act, sends, 1).await.unwrap();
    finish(&fx).await;
    let now = names(held.parent().unwrap());
    assert_eq!(now.len(), 1, "{now:?}");
    assert!(
        now[0].starts_with("Fixture Film (1999) {imdb-tt0004242} [WEBDL-1080p]"),
        "{now:?}"
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn what_changed_since_the_preview_writes_nothing() {
    let Some((fx, _top, _worker)) = with_worker("manual_changed").await else {
        return;
    };
    switch_on(&fx).await;
    library(&fx, "films", "movie", "Films", true).await;
    let name = format!("{FILM}.mkv");
    torrent(&fx, "HAND6", FILM, &[&name]).await;
    begin(&fx, "films", "HAND6", 4242, None).await;
    finish(&fx).await;
    let picks = json!([{"ordinal": at(&fx, &name).await}]);
    let shown = preview(&fx, &picks).await;
    // Another match than the one shown.
    let other = json!([{"ordinal": at(&fx, &name).await, "edition": "extended"}]);
    let answer = matched(&fx, &other, shown.clone(), StatusCode::BAD_REQUEST).await;
    assert_eq!(answer["detail"], CHANGED);
    // The library holds a file now.
    let held = fx
        .movies
        .join(FILMS)
        .join("Fixture Film (1999) [WEBDL-1080p]-OLD.mkv");
    video(&held);
    let answer = matched(&fx, &picks, shown.clone(), StatusCode::BAD_REQUEST).await;
    assert_eq!(answer["detail"], CHANGED);
    std::fs::remove_dir_all(held.parent().unwrap()).unwrap();
    // The download's file is another one.
    grow(&fx.downloads.join(FILM).join(&name), 64);
    let answer = matched(&fx, &picks, shown, StatusCode::BAD_REQUEST).await;
    assert_eq!(answer["detail"], CHANGED);
    let (row, files) = only(fx.pool()).await;
    assert_eq!((row.state.as_str(), row.matched_by), ("unmatched", None));
    assert!(files.iter().all(|f| !f.by_hand()));
    // The pass reads the changed download again, and it needs its match again.
    finish(&fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "unmatched");
    assert!(acts(&fx).await.is_empty());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_download_that_is_not_ready_or_not_its_own_is_refused_with_why() {
    let Some((fx, _top, _worker)) = with_worker("manual_refusals").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    library(&fx, "series", "show", "Series", true).await;
    let set = |sql: &'static str| sqlx::query(sql).execute(fx.pool());
    torrent(&fx, "HAND7", FILM, &[&format!("{FILM}.mkv")]).await;
    let bad = StatusCode::BAD_REQUEST;
    let body = ask("films", "HAND7", 4242, None);
    set("UPDATE downloads SET progress = 0.99").await.unwrap();
    assert_eq!(
        not_begun(&fx, &body, bad).await,
        "The download is not finished."
    );
    set("UPDATE downloads SET progress = 1, owner = 'radarr', owner_source = 'queue'")
        .await
        .unwrap();
    assert!(not_begun(&fx, &body, bad).await.starts_with("Claimed by"));
    set("UPDATE downloads SET owner = NULL, owner_source = NULL, content_path = '/elsewhere/film'")
        .await
        .unwrap();
    assert_eq!(
        not_begun(&fx, &body, bad).await,
        "Download folder not mapped"
    );
    sqlx::query("UPDATE downloads SET content_path = $1")
        .bind(fx.content(FILM))
        .execute(fx.pool())
        .await
        .unwrap();
    for (body, status, why) in [
        (
            ask("films", "NONE", 4242, None),
            StatusCode::NOT_FOUND,
            "The download client no longer lists this download.",
        ),
        (
            ask("nowhere", "HAND7", 4242, None),
            StatusCode::NOT_FOUND,
            "Library not found.",
        ),
        (
            ask("films", "HAND7", 4242, Some(1)),
            bad,
            "A movie has no season.",
        ),
        (ask("series", "HAND7", 4343, None), bad, "Choose a season."),
    ] {
        assert_eq!(not_begun(&fx, &body, status).await, why);
    }
    // A key does none of it, whatever it may do with imports.
    let (token, _) = granted(&fx.st, "imports", vec![Grant::whole(Area::Acquire)]).await;
    let key: &[(&str, &str)] = &[("authorization", token.as_str())];
    let app = routes::router(fx.st.clone());
    let sent = body.to_string();
    for (method, path, sent) in [
        ("POST", "/api/v1/imports", Some(sent.as_str())),
        ("GET", "/api/v1/imports/1/match", None),
        (
            "POST",
            "/api/v1/imports/1/match",
            Some(r#"{"revision":1,"files":[]}"#),
        ),
    ] {
        let (status, _, answer) = call(&app, method, path, key, sent).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} {answer}");
    }
    assert!(imports(fx.pool()).await.is_empty());
    // A program in the download refuses all of it, by hand too.
    write(&fx.downloads.join(FILM).join("setup.exe"), b"MZ");
    begin(&fx, "films", "HAND7", 4242, None).await;
    finish(&fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.closed_why.as_deref()),
        ("refused", Some("Executable in download"))
    );
    let answer = matched(&fx, &json!([{"ordinal": 0}]), Value::Null, bad).await;
    assert_eq!(answer["detail"], "This import takes no match now.");
    fx.db.drop_db().await;
}

/// A file of this many bytes, none of them written, last changed long ago.
fn sparse(path: &Path, bytes: u64) {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .unwrap();
    file.set_len(bytes).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

#[tokio::test]
async fn a_torrent_unpacked_in_place_is_taken_and_a_packed_one_waits() {
    let Some((fx, _top, _worker)) = with_worker("manual_unpacked").await else {
        return;
    };
    let folder = fx.downloads.join(FILM);
    let main = folder.join(format!("{FILM}.mkv"));
    let archive = folder.join(format!("{FILM}.rar"));
    feature_download(&fx, "films", "PACK1").await;
    std::fs::remove_file(&main).unwrap();
    const LISTED: u64 = 200 << 20;
    sparse(&archive, LISTED);
    sqlx::query("UPDATE downloads SET size_bytes = $1")
        .bind(i64::try_from(LISTED).unwrap())
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    let packed = (
        "found",
        Some("unpacking"),
        Some("Archives not unpacked yet"),
    );
    assert_eq!(wait_of(&row), packed);
    // Unpacked beside its archives: the folder holds twice what the client lists. Not taken while
    // it was written to a moment ago.
    video(&main);
    sparse(&main, LISTED);
    File::options()
        .write(true)
        .open(&main)
        .unwrap()
        .set_modified(SystemTime::now())
        .unwrap();
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(
        wait_of(&row),
        ("found", Some("incomplete"), Some("Download incomplete"))
    );
    sparse(&main, LISTED);
    look_now(&fx).await;
    settle(&fx.deps).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "named", "{row:?}");
    assert_eq!(kinds_after(fx.pool(), "import_refused").await, 0);
    // Far more than its archives can hold is another download's too.
    sparse(&folder.join("other.bin"), LISTED);
    sqlx::query("UPDATE native_imports SET state = 'found', next_look_at = NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    import_pass(&fx).await;
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.wait_reason.as_deref(), Some("Download folder shared"));
    fx.db.drop_db().await;
}

async fn import_pass(fx: &Fx) {
    singularr::import::pass(&fx.deps).await.unwrap();
}
