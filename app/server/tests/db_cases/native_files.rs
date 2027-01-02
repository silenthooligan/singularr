//! A title's files in a Native library renamed and deleted by the owner (#650): reviewed first,
//! moved together with what carries a video's name, kept after a deletion for the library's days,
//! and taken back on request. The placement worker runs as its own process on the test's folders.
use super::library_reading::{aged, reader};
use super::native_import::{
    FILM, Fx, OWNER, kinds_after, library, long_video, settle, video, write,
};
use super::native_monitoring::first;
use super::native_place::{act_state, entries, grow, with_worker};
use super::native_replacements::{days_pass, held_film, read, rule};
use super::{Area, Grant, Method, StatusCode, call, granted, routes};
use serde_json::{Value, json};
use singularr::catalog::reading;
use singularr::import;

use std::path::{Path, PathBuf};

const FOLDER: &str = "Films/Fixture Film (1999) {tmdb-4242}";
const SERIES: &str = "Series/Fixture Show (2001) {tvdb-74343}";

pub(super) async fn allow(fx: &Fx, on: bool) {
    let to = if on { "act" } else { "read" };
    let body = json!({"actions": {"rename-files": to, "delete-files": to}});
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

pub(super) async fn known(fx: &Fx) {
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year) VALUES
            ('movie:4242','movie',4242,'Fixture Film','fixture film',1999),
            ('show:4343','show',4343,'Fixture Show','fixture show',2001)",
    )
    .execute(fx.pool())
    .await
    .unwrap();
}

pub(super) async fn monitor(fx: &Fx, library: &str, kind: &str, tmdb: i64) {
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
         VALUES($1,$2,$3,true,'user:owner@example.com')",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .execute(fx.pool())
    .await
    .unwrap();
}

/// Each monitoring choice: season, episode, monitored.
async fn choices(fx: &Fx) -> Vec<(Option<i32>, Option<i32>, bool)> {
    sqlx::query_as(
        "SELECT season,episode,monitored FROM native_monitoring
         ORDER BY season NULLS FIRST,episode NULLS FIRST",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// The film's folder: a video under a release name, its subtitle, and a poster of its own.
fn film_folder(fx: &Fx) -> PathBuf {
    let folder = fx.movies.join(FOLDER);
    video(&folder.join(format!("{FILM}.mkv")));
    write(&folder.join(format!("{FILM}.en.srt")), b"1\n");
    write(&folder.join("poster.jpg"), b"poster");
    folder
}

pub(super) fn names(folder: &Path) -> Vec<String> {
    entries(folder).into_iter().map(|e| e.0).collect()
}

/// The path of a library's files, of the film or of the show's first season.
fn path(library: &str) -> String {
    format!("/api/v1/acquire/libraries/{library}/files")
}

fn film_files() -> String {
    format!("{}?kind=movie&tmdb=4242", path("films"))
}

async fn post(fx: &Fx, path: &str, body: Option<&Value>, expected: StatusCode) -> Value {
    let (status, _, answer) = call(
        &routes::router(fx.st.clone()),
        "POST",
        path,
        OWNER,
        body.map(Value::to_string).as_deref(),
    )
    .await;
    assert_eq!(status, expected, "{answer}");
    answer
}

/// The change the owner confirms: these files as the review showed them.
fn confirmed(review: &Value, action: &str, pick: impl Fn(&Value) -> bool) -> Value {
    let files: Vec<Value> = review["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| pick(f))
        .map(|f| json!({"path": f["path"], "review": f["review"]}))
        .collect();
    json!({"kind": review["kind"], "tmdb": review["tmdb"], "season": review["season"],
        "action": action, "files": files})
}

async fn change(fx: &Fx, library: &str, body: &Value, expected: StatusCode) -> Value {
    post(
        fx,
        &format!("{}/changes", path(library)),
        Some(body),
        expected,
    )
    .await
}

/// The library's changes, the newest first.
async fn changes(fx: &Fx, library: &str) -> Vec<Value> {
    let list = read(fx, &format!("{}/changes", path(library))).await;
    list["rows"].as_array().unwrap().clone()
}

/// Every act of the worker sent and read, then the pass that takes note of it.
pub(super) async fn finish(fx: &Fx) {
    for states in [&["pending"][..], &["sent", "unknown"][..]] {
        let open: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM acts WHERE integration='placement' AND state=ANY($1) ORDER BY id",
        )
        .bind(states)
        .fetch_all(fx.pool())
        .await
        .unwrap();
        for id in open {
            if states[0] == "pending" {
                fx.deps.outbox.send(id).await.unwrap();
            } else {
                let (_, sends) = act_state(fx, id).await;
                fx.deps.outbox.confirm(id, sends, 1).await.unwrap();
            }
        }
    }
    import::pass(&fx.deps).await.unwrap();
}

/// A review shows what a rename does and changes nothing. Confirmed, the video and its subtitle
/// move together, the poster stays, and both names come back on request.
#[tokio::test]
async fn a_reviewed_rename_takes_the_subtitles_along_and_can_be_taken_back() {
    let Some((fx, _top, _worker)) = with_worker("files_rename").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    known(&fx).await;
    let folder = film_folder(&fx);
    let before = entries(&folder);

    let review = read(&fx, &film_files()).await;
    assert_eq!(review["canRename"], false, "off until the owner allows it");
    let body = confirmed(&review, "rename", |_| true);
    change(&fx, "films", &body, StatusCode::FORBIDDEN).await;
    allow(&fx, true).await;
    let review = read(&fx, &film_files()).await;
    let file = &review["files"][0];
    assert_eq!(review["files"].as_array().unwrap().len(), 1, "{review}");
    assert_eq!(file["status"], "changed", "{review}");
    assert_eq!(review["others"], 1, "the poster stays: {review}");
    let to = file["proposed"].as_str().unwrap().to_string();
    let subtitle = file["companions"][0]["proposed"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(subtitle, to.replace(".mkv", ".en.srt"));
    assert!(to.starts_with("Fixture Film (1999)"), "{to}");
    // How it was released, as a manager left it.
    let old = file["name"].as_str().unwrap().to_string();
    sqlx::query(
        "INSERT INTO file_releases (title_id, file, scene_name)
         SELECT id, $1, 'Fixture.Film.1999.1080p.BluRay.x265-NTb' FROM titles WHERE tmdb_id = 4242",
    )
    .bind(&old)
    .execute(fx.pool())
    .await
    .unwrap();
    let released = |file: String| {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM file_releases WHERE file = $1 AND scene_name IS NOT NULL",
        )
        .bind(file)
        .fetch_one(fx.pool())
    };
    assert_eq!(released(old.clone()).await.unwrap(), 1);
    assert_eq!(entries(&folder), before);

    // A key without the grant sees none of it.
    let (token, _) = granted(
        &fx.st,
        "operator",
        vec![Grant::whole(Area::Acquire), Grant::whole(Area::Library)],
    )
    .await;
    let key = [("authorization", token.as_str())];
    let app = routes::router(fx.st.clone());
    let (status, _, _) = call(&app, "GET", &film_files(), &key, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let body = confirmed(&review, "rename", |_| true);
    let queued = change(&fx, "films", &body, StatusCode::ACCEPTED).await;
    assert_eq!(queued["queued"], 1);
    assert_eq!(changes(&fx, "films").await[0]["state"], "waiting");
    // The same ask again waits for the first.
    change(&fx, "films", &body, StatusCode::BAD_REQUEST).await;
    finish(&fx).await;
    let mut now = names(&folder);
    let mut wanted = vec![to.clone(), subtitle.clone(), "poster.jpg".to_string()];
    now.sort();
    wanted.sort();
    assert_eq!(now, wanted);
    let row = changes(&fx, "films").await[0].clone();
    assert_eq!(
        (&row["state"], &row["goesAt"]),
        (&json!("done"), &Value::Null),
        "{row}"
    );
    assert_eq!(row["files"][0]["to"], json!(to));
    assert_eq!(kinds_after(fx.pool(), "library_files_renamed").await, 1);
    assert_eq!(
        released(to.clone()).await.unwrap(),
        1,
        "it goes with the file"
    );
    let review = read(&fx, &film_files()).await;
    assert_eq!(review["files"][0]["status"], "unchanged", "{review}");

    let undo = format!(
        "/api/v1/acquire/file-changes/{}/undo",
        row["id"].as_str().unwrap()
    );
    for _ in 0..2 {
        post(&fx, &undo, None, StatusCode::ACCEPTED).await;
    }
    assert_eq!(changes(&fx, "films").await[0]["state"], "restoring");
    finish(&fx).await;
    assert_eq!(entries(&folder), before);
    assert_eq!(changes(&fx, "films").await[0]["state"], "restored");
    assert_eq!(kinds_after(fx.pool(), "library_files_restored").await, 1);
    post(&fx, &undo, None, StatusCode::BAD_REQUEST).await;
    fx.db.drop_db().await;
}

/// The catalog names a file as it is called now, right after Singularr gave it the name, took it
/// away or brought it back. No page waits for the library's next reading.
#[tokio::test]
async fn a_changed_file_is_read_again_at_once() {
    let Some((mut fx, _top, _worker)) = with_worker("files_read_again").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    known(&fx).await;
    aged(&film_folder(&fx).join(format!("{FILM}.mkv")), 48);
    allow(&fx, true).await;
    fx.deps.reading = Some(reader(&fx));
    reading::pass(&reader(&fx)).await.unwrap();
    let pool = fx.pool().clone();
    let listed = || async {
        let paths: Vec<String> =
            sqlx::query_scalar("SELECT path FROM library_files WHERE library_id='films'")
                .fetch_all(&pool)
                .await
                .unwrap();
        let name = |p: &String| p.rsplit('/').next().unwrap().to_string();
        paths.iter().map(name).collect::<Vec<_>>()
    };
    let old = format!("{FILM}.mkv");
    assert_eq!(listed().await, std::slice::from_ref(&old));

    let review = read(&fx, &film_files()).await;
    let new = review["files"][0]["proposed"].as_str().unwrap().to_string();
    assert_ne!(new, old);
    let body = confirmed(&review, "rename", |_| true);
    change(&fx, "films", &body, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(listed().await, std::slice::from_ref(&new));
    let undo = |row: &Value| {
        let id = row["id"].as_str().unwrap();
        format!("/api/v1/acquire/file-changes/{id}/undo")
    };
    let path = undo(&changes(&fx, "films").await[0]);
    post(&fx, &path, None, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(listed().await, std::slice::from_ref(&old));

    let review = read(&fx, &film_files()).await;
    let body = confirmed(&review, "delete", |_| true);
    change(&fx, "films", &body, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert!(listed().await.is_empty());
    let path = undo(&changes(&fx, "films").await[0]);
    post(&fx, &path, None, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(listed().await, [old]);
    fx.db.drop_db().await;
}

/// A deleted movie leaves its folder but not the disk: it comes back while its days run, with its
/// monitoring, and is gone after them.
#[tokio::test]
async fn a_deleted_movie_is_kept_for_its_days_and_the_library_stops_looking() {
    for back in [true, false] {
        let Some((fx, _top, _worker)) = with_worker(&format!("files_delete_{back}")).await else {
            return;
        };
        library(&fx, "films", "movie", "Films", true).await;
        known(&fx).await;
        monitor(&fx, "films", "movie", 4242).await;
        allow(&fx, true).await;
        let folder = film_folder(&fx);
        let before = entries(&folder);
        let review = read(&fx, &film_files()).await;
        assert_eq!(review["files"][0]["monitored"], true, "{review}");
        let mut body = confirmed(&review, "delete", |_| true);
        body["stopLooking"] = json!(true);
        change(&fx, "films", &body, StatusCode::ACCEPTED).await;
        assert_eq!(
            choices(&fx).await,
            [(None, None, true)],
            "not before it is done"
        );
        finish(&fx).await;
        assert_eq!(names(&folder), ["poster.jpg"]);
        assert_eq!(choices(&fx).await, [(None, None, false)]);
        let row = changes(&fx, "films").await[0].clone();
        assert_eq!(
            (&row["state"], &row["stopped"], &row["goesAt"]),
            (&json!("done"), &json!(true), &Value::Null),
            "{row}"
        );
        let undo = format!(
            "/api/v1/acquire/file-changes/{}/undo",
            row["id"].as_str().unwrap()
        );
        // No days were set: it stays, however old. Then the days count from when they were set.
        days_pass(&fx, 400).await;
        import::pass(&fx.deps).await.unwrap();
        rule(&fx, "films", json!({"keepDays": 7})).await;
        days_pass(&fx, 6).await;
        import::pass(&fx.deps).await.unwrap();
        let row = changes(&fx, "films").await[0].clone();
        assert!(row["goesAt"].is_string(), "{row}");
        assert_eq!(row["state"], "done", "{row}");
        if back {
            post(&fx, &undo, None, StatusCode::ACCEPTED).await;
            days_pass(&fx, 30).await;
            import::pass(&fx.deps).await.unwrap();
            finish(&fx).await;
            assert_eq!(entries(&folder), before);
            assert_eq!(choices(&fx).await, [(None, None, true)]);
        } else {
            days_pass(&fx, 1).await;
            import::pass(&fx.deps).await.unwrap();
            let row = changes(&fx, "films").await[0].clone();
            assert_eq!(row["state"], "removed", "{row}");
            assert_eq!(kinds_after(fx.pool(), "library_files_removed").await, 1);
            post(&fx, &undo, None, StatusCode::BAD_REQUEST).await;
            let kept = fx.movies.join(".singularr-recovery");
            let left: Vec<_> = entries(&kept)
                .into_iter()
                .filter(|e| e.1.len() > 4096)
                .map(|e| e.0)
                .collect();
            assert!(left.is_empty(), "the space is free: {left:?}");
        }
        fx.db.drop_db().await;
    }
}

/// Every file of a season deleted: its folders go with it and come back with it, and the library
/// stops looking for these episodes alone.
#[tokio::test]
async fn a_deleted_season_takes_its_empty_folders_and_only_its_episodes() {
    let Some((fx, _top, _worker)) = with_worker("files_season").await else {
        return;
    };
    library(&fx, "series", "show", "Series", true).await;
    known(&fx).await;
    monitor(&fx, "series", "show", 4343).await;
    allow(&fx, true).await;
    let show = fx.shows.join(SERIES);
    for n in 1..=3 {
        let name = format!("Fixture Show (2001) - S01E0{n} - Episode {n} [WEBDL-720p]-OLD.mkv");
        video(&show.join("Season 01").join(name));
    }
    let before = names(&show);
    let at = format!("{}?kind=show&tmdb=4343", path("series"));
    let review = read(&fx, &at).await;
    assert_eq!(
        (&review["season"], &review["others"]),
        (&json!(1), &json!(0)),
        "{review}"
    );
    assert_eq!(review["files"].as_array().unwrap().len(), 3, "{review}");
    // One episode first: the others stay, and so does their folder.
    let mut body = confirmed(&review, "delete", |f| f["episodes"] == json!([2]));
    body["stopLooking"] = json!(true);
    change(&fx, "series", &body, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(names(&show.join("Season 01")).len(), 2);
    assert_eq!(
        choices(&fx).await,
        [(None, None, true), (Some(1), Some(2), false)]
    );

    let review = read(&fx, &at).await;
    let body = confirmed(&review, "delete", |_| true);
    change(&fx, "series", &body, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert!(!show.exists(), "nothing was left in it");
    assert!(
        fx.shows.join("Series").exists(),
        "the library's own folder stays"
    );
    assert_eq!(choices(&fx).await.len(), 2, "still looked for");
    for row in changes(&fx, "series").await {
        let undo = format!(
            "/api/v1/acquire/file-changes/{}/undo",
            row["id"].as_str().unwrap()
        );
        post(&fx, &undo, None, StatusCode::ACCEPTED).await;
        finish(&fx).await;
    }
    assert_eq!(names(&show), before);
    assert_eq!(choices(&fx).await, [(None, None, true)]);
    fx.db.drop_db().await;
}

/// An episode whose title TMDB does not have yet: the catalog's own counts, then the one its name
/// has. One that nobody knows a title of keeps its name.
#[tokio::test]
async fn a_placeholder_is_no_episode_title() {
    let Some((fx, _top, _worker)) = with_worker("files_placeholder").await else {
        return;
    };
    library(&fx, "series", "show", "Series", true).await;
    known(&fx).await;
    sqlx::query(
        "INSERT INTO episodes(title_id,season_number,episode_number,name)
         SELECT id,1,n,CASE n WHEN 2 THEN 'The Long Way Home' ELSE 'Episode '||n END
         FROM titles,generate_series(1,3) n WHERE kind='show'",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let season = fx.shows.join(SERIES).join("Season 01");
    for episode in ["E01 - Episode 1", "E02 - Episode 2", "E03 - A Known Title"] {
        let name = format!("Fixture Show (2001) - S01{episode} [WEBDL-720p]-OLD.mkv");
        video(&season.join(name));
    }
    let review = read(&fx, &format!("{}?kind=show&tmdb=4343", path("series"))).await;
    let named: Vec<&str> = review["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["proposed"].as_str().unwrap_or_else(|| panic!("{f}")))
        .collect();
    for (name, title) in named
        .iter()
        .zip(["Episode 1", "The Long Way Home", "A Known Title"])
    {
        assert!(name.contains(&format!(" - {title} [")), "{name}: {title}");
    }
    fx.db.drop_db().await;
}

/// A file named as the first episode that runs as long as three: its length says so, the owner gives
/// it the three, and the library then holds all of them and looks for none. The way back is the
/// rename's own. An episode with a file of its own, and one the season lacks, cannot be given. The
/// record lists no episode's running time, only how long the show's episodes usually run.
#[tokio::test]
async fn a_file_can_be_named_as_the_episodes_it_holds() {
    let Some((mut fx, _top, _worker)) = with_worker("files_episodes").await else {
        return;
    };
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/tv/4343?",
        200,
        &json!({"id": 4343, "name": "Fixture Show", "first_air_date": "2001-01-01",
                "seasons": [{"season_number": 1, "episode_count": 3}], "episode_run_time": [33],
                "external_ids": {"tvdb_id": 74343}, "original_language": "en"})
        .to_string(),
    );
    library(&fx, "series", "show", "Series", true).await;
    known(&fx).await;
    monitor(&fx, "series", "show", 4343).await;
    allow(&fx, true).await;
    let listed: Vec<Value> = (1..=3)
        .map(|n| {
            json!({"id": 9000 + n, "episode_number": n, "name": format!("Part {n}"),
                "runtime": null, "air_date": "2001-01-01"})
        })
        .collect();
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/tv/4343/season/1",
        200,
        &json!({"season_number": 1, "name": "Season 1", "episodes": listed}).to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/find/74343?",
        200,
        r#"{"tv_results": [{"id": 4343, "name": "Fixture Show"}]}"#,
    );
    let season = fx.shows.join(SERIES).join("Season 01");
    let old = "Fixture Show (2001) - S01E01 - Part 1 [WEBDL-720p]-OLD.mkv";
    long_video(&season.join(old), 100);
    write(&season.join(old.replace(".mkv", ".en.srt")), b"1");
    aged(&season.join(old), 48);
    fx.deps.reading = Some(reader(&fx));
    reading::pass(&reader(&fx)).await.unwrap();

    let have = async || {
        let page = read(&fx, "/api/v1/metadata/shows/4343/seasons/1").await;
        let monitored = read(&fx, "/api/v1/titles/show-4343/monitoring?season=1").await;
        let missing: Vec<bool> = first(&monitored)["seasons"][0]["episodes"]
            .as_array()
            .unwrap_or_else(|| panic!("{monitored}"))
            .iter()
            .map(|e| e["state"] == "missing")
            .collect();
        let likely = page["episodes"][0]["file"]["likely"].clone();
        (page["have"].clone(), likely, missing)
    };
    let three = json!({"first": 1, "last": 3});
    let two = vec![false, true, true];
    assert_eq!(have().await, (json!(1), three.clone(), two.clone()));

    let at = format!("{}?kind=show&tmdb=4343", path("series"));
    let review = read(&fx, &at).await;
    let file = &review["files"][0];
    assert_eq!(review["episodes"], json!([1, 2, 3]), "{review}");
    assert_eq!(
        (&file["episodes"], &file["likely"]),
        (&json!([1]), &three),
        "{review}"
    );
    let asked = |first: i32, last: i32| {
        let file = file["path"].as_str().unwrap().replace(' ', "%20");
        format!("{at}&file={file}&firstEpisode={first}&lastEpisode={last}")
    };
    // Two of them are as good, should the owner say so; a fourth there is not.
    let given = read(&fx, &asked(1, 2)).await;
    assert_eq!(given["files"][0]["episodes"], json!([1, 2]), "{given}");
    let given = read(&fx, &asked(1, 4)).await;
    assert_eq!(
        (&given["files"][0]["status"], &given["files"][0]["reason"]),
        (&json!("skipped"), &json!("Season 1 has no episode 4.")),
        "{given}"
    );
    let routes = routes::router(fx.st.clone());
    for path in [
        asked(3, 1),
        format!("{at}&firstEpisode=1&lastEpisode=2"),
        format!("{}&edition=imax", asked(1, 2)),
    ] {
        let (status, _, body) = call(&routes, "GET", &path, OWNER, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
    }

    let given = read(&fx, &asked(1, 3)).await;
    let file = &given["files"][0];
    let new = file["proposed"]
        .as_str()
        .unwrap_or_else(|| panic!("{given}"));
    assert!(new.contains("S01E01-E03 - Part 1"), "{new}");
    assert_eq!(
        (&file["status"], &file["likely"]),
        (&json!("changed"), &three)
    );
    // Without the episodes it was reviewed with, it is not the file that was shown.
    let mut body = confirmed(&given, "rename", |_| true);
    change(&fx, "series", &body, StatusCode::BAD_REQUEST).await;
    body["files"][0]["episodes"] = three.clone();
    change(&fx, "series", &body, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    let mut both = vec![new.to_string(), new.replace(".mkv", ".en.srt")];
    both.sort();
    assert_eq!(names(&season), both);
    assert_eq!(have().await, (json!(3), Value::Null, vec![false; 3]));

    let row = changes(&fx, "series").await.remove(0);
    assert_eq!(row["files"][0]["episodes"], json!([1, 2, 3]), "{row}");
    let undo = format!(
        "/api/v1/acquire/file-changes/{}/undo",
        row["id"].as_str().unwrap()
    );
    post(&fx, &undo, None, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(have().await, (json!(1), three, two));

    // The second episode arrives in a file of its own: the first is a long one, and no more.
    let second = season.join("Fixture Show (2001) - S01E02 - Part 2 [WEBDL-720p]-OLD.mkv");
    video(&second);
    aged(&second, 48);
    reading::pass(&reader(&fx)).await.unwrap();
    assert_eq!(have().await.1, Value::Null);
    let given = read(&fx, &asked(1, 3)).await;
    let first = &given["files"][0];
    assert_eq!(
        (&first["status"], &first["likely"], &first["reason"]),
        (
            &json!("skipped"),
            &Value::Null,
            &json!("Episode 2 has a file of its own.")
        ),
        "{given}"
    );
    fx.db.drop_db().await;
}

/// What changed after the review, a name in use, a protected title and an import under way: the
/// files stay, and each says why.
#[tokio::test]
async fn a_change_that_may_not_be_made_moves_nothing_and_says_why() {
    let Some((fx, _top, _worker)) = with_worker("files_stay").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    known(&fx).await;
    allow(&fx, true).await;
    let folder = film_folder(&fx);
    let film = folder.join(format!("{FILM}.mkv"));

    // Changed before the ask, and changed between the ask and the worker.
    let review = read(&fx, &film_files()).await;
    grow(&film, 10);
    let body = confirmed(&review, "delete", |_| true);
    change(&fx, "films", &body, StatusCode::BAD_REQUEST).await;
    let review = read(&fx, &film_files()).await;
    let to = review["files"][0]["proposed"].as_str().unwrap().to_string();
    change(
        &fx,
        "films",
        &confirmed(&review, "rename", |_| true),
        StatusCode::ACCEPTED,
    )
    .await;
    grow(&film, 10);
    let before = entries(&folder);
    finish(&fx).await;
    assert_eq!(entries(&folder), before);
    let row = changes(&fx, "films").await[0].clone();
    assert_eq!(
        (&row["state"], &row["problem"]),
        (&json!("failed"), &json!("A file changed since the review")),
        "{row}"
    );

    // The new name taken by the time the worker looks, and by the time of a review.
    let review = read(&fx, &film_files()).await;
    change(
        &fx,
        "films",
        &confirmed(&review, "rename", |_| true),
        StatusCode::ACCEPTED,
    )
    .await;
    write(&folder.join(&to), b"another");
    let before = entries(&folder);
    finish(&fx).await;
    assert_eq!(
        entries(&folder),
        before,
        "all or none, and nothing overwritten"
    );
    assert_eq!(changes(&fx, "films").await[0]["problem"], "Name in use");
    let review = read(&fx, &film_files()).await;
    let mine = |f: &Value| f["name"].as_str().unwrap().starts_with(FILM);
    let shown = review["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| mine(f))
        .unwrap();
    assert_eq!(shown["status"], "conflict", "{review}");
    change(
        &fx,
        "films",
        &confirmed(&review, "rename", mine),
        StatusCode::BAD_REQUEST,
    )
    .await;
    std::fs::remove_file(folder.join(&to)).unwrap();

    // Protected: it may get its name, but it is not deleted.
    sqlx::query("INSERT INTO processing_protections (kind,tmdb_id,reason,set_by) VALUES ('movie',4242,'Keep','user:owner')")
        .execute(fx.pool())
        .await
        .unwrap();
    let review = read(&fx, &film_files()).await;
    assert!(review["files"][0]["kept"].is_string(), "{review}");
    assert_eq!(review["files"][0]["status"], "changed", "{review}");
    change(
        &fx,
        "films",
        &confirmed(&review, "delete", |_| true),
        StatusCode::BAD_REQUEST,
    )
    .await;
    sqlx::query("DELETE FROM processing_protections")
        .execute(fx.pool())
        .await
        .unwrap();

    // Another library, another kind, a title nobody holds.
    let missing = format!("{}?kind=movie&tmdb=1", path("films"));
    let app = routes::router(fx.st.clone());
    for (path, expected) in [
        (missing, StatusCode::NOT_FOUND),
        (
            format!("{}?kind=movie&tmdb=4242", path("none")),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("{}?kind=show&tmdb=4343", path("films")),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, _, answer) = call(&app, "GET", &path, OWNER, None).await;
        assert_eq!(status, expected, "{answer}");
    }
    fx.db.drop_db().await;
}

/// A better file waits for the owner: the held file cannot be deleted under it but can get its
/// name, and the import is decided again against the new name.
#[tokio::test]
async fn a_file_with_a_better_one_waiting_can_be_renamed_not_deleted() {
    let Some((fx, _top, _worker)) = with_worker("files_waiting").await else {
        return;
    };
    let folder = fx.movies.join(FOLDER);
    held_film(&fx, "FILES1").await;
    known(&fx).await;
    allow(&fx, true).await;
    let review = read(&fx, &film_files()).await;
    let file = &review["files"][0];
    assert_eq!(file["kept"], "An import is under way", "{review}");
    change(
        &fx,
        "films",
        &confirmed(&review, "delete", |_| true),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(file["status"], "changed", "{review}");
    change(
        &fx,
        "films",
        &confirmed(&review, "rename", |_| true),
        StatusCode::ACCEPTED,
    )
    .await;
    finish(&fx).await;
    settle(&fx.deps).await;
    assert_eq!(names(&folder), [file["proposed"].as_str().unwrap()]);
    let held: String = sqlx::query_scalar(
        "SELECT wait_reason FROM native_imports WHERE closed_at IS NULL AND state='decided'",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert_eq!(held, "Upgrade held");
    fx.db.drop_db().await;
}

/// A key that holds the grant deletes and restores as the owner does, under its own name. One narrowed
/// to subtitles reads the files and changes none.
#[tokio::test]
async fn a_key_changes_files_only_with_the_grant_for_it() {
    let Some((fx, _top, _worker)) = with_worker("files_key").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    known(&fx).await;
    let folder = film_folder(&fx);
    let app = routes::router(fx.st.clone());
    let singularr = singularr::core::model::SINGULARR;
    let (none, _) = granted(
        &fx.st,
        "Before",
        vec![Grant::whole(Area::Acquire), Grant::whole(Area::Library)],
    )
    .await;
    let (reader, _) = granted(
        &fx.st,
        "Subtitles",
        vec![Grant::only(Area::Files, &[(singularr, &["subtitles"])])],
    )
    .await;
    let (files, _) = granted(
        &fx.st,
        "Phone",
        vec![Grant::only(Area::Files, &[(singularr, &["files"])])],
    )
    .await;
    let as_key = |token: &str| [("authorization", token.to_string())];
    let send = async |token: &str, method: &str, path: &str, body: Option<&Value>| {
        let [(name, value)] = as_key(token);
        let body = body.map(Value::to_string);
        let (status, _, answer) = call(
            &app,
            method,
            path,
            &[(name, value.as_str())],
            body.as_deref(),
        )
        .await;
        (status, answer)
    };

    let (status, answer) = send(&none, "GET", &film_files(), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        answer["detail"], "This key has no `files` grant.",
        "{answer}"
    );
    let (status, review) = send(&reader, "GET", &film_files(), None).await;
    assert_eq!(status, StatusCode::OK, "{review}");
    let body = confirmed(&review, "delete", |_| true);
    let at = format!("{}/changes", path("films"));
    let (status, answer) = send(&reader, "POST", &at, Some(&body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        answer["detail"], "This key's `files` grant does not cover `singularr: files`.",
        "{answer}"
    );
    // The worker's own permission decides for a key as it does for the owner.
    allow(&fx, false).await;
    assert_eq!(
        send(&files, "POST", &at, Some(&body)).await.0,
        StatusCode::FORBIDDEN
    );
    allow(&fx, true).await;
    let (_, review) = send(&files, "GET", &film_files(), None).await;
    let body = confirmed(&review, "delete", |_| true);
    let (status, answer) = send(&files, "POST", &at, Some(&body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    finish(&fx).await;
    assert_eq!(names(&folder), ["poster.jpg"]);
    let by: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT actor FROM acts WHERE integration='placement'")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    assert_eq!(by.len(), 1, "{by:?}");
    assert!(
        by[0].starts_with("key:") && by[0].ends_with(":Phone"),
        "{by:?}"
    );
    let id = changes(&fx, "films").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let undo = format!("/api/v1/acquire/file-changes/{id}/undo");
    assert_eq!(
        send(&reader, "POST", &undo, None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&files, "POST", &undo, None).await.0,
        StatusCode::ACCEPTED
    );
    finish(&fx).await;
    assert_eq!(names(&folder).len(), 3);
    // What stays the owner's is refused with every grant there is.
    let (all, _) = granted(&fx.st, "All", vec![Grant::whole(Area::All)]).await;
    for path in [
        "/api/v1/keys",
        "/api/v1/requests/viewers",
        "/api/v1/account",
        "/api/v1/setup",
    ] {
        assert_eq!(
            send(&all, "GET", path, None).await.0,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    fx.db.drop_db().await;
}
