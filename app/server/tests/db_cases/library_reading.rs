//! Singularr reads the libraries it manages from their folders (#727): the files, their titles and
//! what is in them, without a media server. The libraries are temporary folders, the videos a second
//! of ffmpeg's test sources, TMDB answers recorded here.
use super::native_import::{
    FILM, Fx, OWNER, deps_of, download, film, fixture_with, grab, library, settle, video, wait_of,
    write,
};
use super::native_place::{deliver, look_now, switch_on, with_worker};
use super::{
    ActivePolicy, Assessor, Method, StatusCode, TestDb, call, count, get_ok, kinds, routes,
};
use serde_json::{Value, json};
use singularr::catalog::reading::{self, ReadingDeps, Report};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const OTHER: &str = "/api/v1/libraries/films/title-folders";

pub(super) fn reader(fx: &Fx) -> ReadingDeps {
    ReadingDeps {
        pool: fx.st.pool.clone(),
        journal: fx.st.journal.clone(),
        assess: Arc::new(Assessor::new(
            Arc::new(ActivePolicy::builtin()),
            "test-build",
        )),
        metadata: fx.st.metadata.clone(),
        roots: fx.st.config.native_storage.clone(),
    }
}

/// A file nobody writes to any more: `hours` old.
pub(super) fn aged(path: &Path, hours: u64) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))
        .unwrap();
}

fn held(path: &Path, hours: u64) {
    video(path);
    aged(path, hours);
}

/// The video with this title written into it.
fn titled(path: &Path, title: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let made = std::process::Command::new(singularr::core::media::FFMPEG)
        .args(["-v", "error", "-nostdin", "-y", "-i"])
        .arg(super::native_import::template().unwrap())
        .args(["-c", "copy", "-metadata", &format!("title={title}")])
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success(), "{title}");
    aged(path, 48);
}

/// A copy as the catalog has it: its row, the title's TMDB id, the path below the test's folder,
/// and the picture's size.
type Copy = (i64, Option<i64>, String, Option<String>);

async fn copies(fx: &Fx, library: &str) -> Vec<Copy> {
    let top = format!("{}/", fx.dir.0.display());
    let rows: Vec<Copy> = sqlx::query_as(
        "SELECT c.id, t.tmdb_id, c.relative_path, c.media_info->>'resolution' FROM copies c
         JOIN titles t ON t.id = c.title_id WHERE c.library_id = $1 ORDER BY c.relative_path",
    )
    .bind(library)
    .fetch_all(fx.pool())
    .await
    .unwrap();
    rows.into_iter()
        .map(|(id, tmdb, path, size)| (id, tmdb, path.replace(&top, ""), size))
        .collect()
}

async fn read(fx: &Fx) -> Report {
    reading::pass(&reader(fx)).await.unwrap()
}

/// Whether `libraries` lists this library as Singularr's own reading.
async fn own(fx: &Fx, library: &str) -> bool {
    reading::own_libraries(fx.pool())
        .await
        .unwrap()
        .contains(library)
}

#[tokio::test]
async fn a_movie_library_is_read_from_its_folders_alone() {
    let Some(fx) = fixture_with("read_movies", &[]).await else {
        return;
    };
    let films = fx.movies.join("Films");
    let name = "Fixture Film (1999) {tmdb-4242}";
    let main = films.join(name).join(format!("{name} [WEBDL-1080p].mkv"));
    held(&main, 48);
    write(&main.with_extension("de.srt"), b"1\n");
    held(&films.join(name).join("Trailers/Teaser.mkv"), 48);
    // Named by its name and year, asked of TMDB.
    held(
        &films.join("Second Film (2003)/Second.Film.2003.720p.HDTV.x264-GRP.mkv"),
        48,
    );
    // Two titles have this name; another says no year; a third is not a video at all.
    held(&films.join("Twice Told (2005)/movie.mkv"), 48);
    held(&films.join("Holiday/tape.mkv"), 48);
    write(
        &films.join("Broken Film (2004) {tmdb-4244}/broken.mkv"),
        b"no video",
    );
    aged(&films.join("Broken Film (2004) {tmdb-4244}/broken.mkv"), 48);
    // Still being copied.
    video(&films.join("Fresh Film (2006) {tmdb-4242}/fresh.mkv"));
    let tmdb = "https://api.themoviedb.org/3";
    let found = |rows: Value| json!({"page": 1, "results": rows, "total_results": 2}).to_string();
    let film = |id: i64, title: &str, on: &str| json!({"id": id, "title": title, "original_title": title, "release_date": on});
    fx.recorded.answer(
        Method::Get,
        &format!("{tmdb}/search/movie?query=Second%20Film&"),
        200,
        &found(json!([
            film(4300, "Second Film", "2003-02-01"),
            film(4301, "Second Films", "2003-01-01")
        ])),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{tmdb}/search/movie?query=Twice%20Told&"),
        200,
        &found(json!([
            film(4310, "Twice Told", "2005-02-01"),
            film(4311, "Twice Told", "2005-09-01")
        ])),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{tmdb}/movie/4300?"),
        200,
        &json!({"id": 4300, "title": "Second Film", "release_date": "2003-02-01", "imdb_id": "tt0004300",
                "original_language": "en"}).to_string(),
    );
    library(&fx, "films", "movie", "Films", false).await;

    let report = read(&fx).await;
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!((report.files, report.unnamed), (5, 2), "{report:?}");
    assert!(report.again, "the fresh file is due soon: {report:?}");
    assert!(own(&fx, "films").await);
    let got: Vec<(Option<i64>, String, Option<String>)> = copies(&fx, "films")
        .await
        .into_iter()
        .map(|(_, tmdb, path, size)| (tmdb, path, size))
        .collect();
    assert_eq!(
        got,
        [
            (
                Some(4244),
                "movies/Films/Broken Film (2004) {tmdb-4244}/broken.mkv".into(),
                None
            ),
            (
                Some(4242),
                format!("movies/Films/{name}/{name} [WEBDL-1080p].mkv"),
                Some("320x240".into())
            ),
            (
                Some(4300),
                "movies/Films/Second Film (2003)/Second.Film.2003.720p.HDTV.x264-GRP.mkv".into(),
                Some("320x240".into())
            ),
        ]
    );
    let facts: Value = sqlx::query_scalar(
        "SELECT media_info FROM copies c JOIN titles t ON t.id = c.title_id WHERE t.tmdb_id = 4242",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert_eq!(
        (
            &facts["audioLanguages"],
            &facts["subtitles"],
            &facts["videoCodec"]
        ),
        (&json!("English"), &json!("German"), &json!("ffv1")),
        "{facts}"
    );
    // What a first reading finds was there before.
    let told = kinds(fx.pool(), 0).await;
    assert_eq!(count(&told, "copy_added"), 0, "{told:?}");

    // The owner sees what has no title, says what it is, and leaves the tape out.
    let app = routes::router(fx.st.clone());
    let put = |body: Value| {
        let app = app.clone();
        async move { call(&app, "PUT", OTHER, OWNER, Some(&body.to_string())).await }
    };
    let list = |v: &Value| -> Vec<(String, bool, Value)> {
        v["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let folder = f["folder"].as_str().unwrap();
                let last = folder.rsplit('/').next().unwrap().to_string();
                (last, f["chosen"].as_bool().unwrap(), f["title"].clone())
            })
            .collect()
    };
    let seen = call(&app, "GET", OTHER, OWNER, None).await.2;
    assert_eq!(seen["unnamed"], 2, "{seen}");
    // A file that is no whole video is listed with why.
    let broken = &seen["unreadFiles"][0];
    assert_eq!(
        (&seen["unread"], &broken["problem"], &broken["tmdbId"]),
        (&json!(1), &json!("Damaged, or not a video"), &json!(4244)),
        "{seen}"
    );
    assert!(
        broken["path"]
            .as_str()
            .is_some_and(|p| p.ends_with("broken.mkv")),
        "{seen}"
    );
    assert_eq!(
        list(&seen),
        [
            ("Holiday".into(), false, Value::Null),
            ("Twice Told (2005)".into(), false, Value::Null)
        ]
    );
    assert!(
        seen["folders"][0]["problem"]
            .as_str()
            .is_some_and(|w| w.contains("year")),
        "{seen}"
    );
    let (twice, holiday) = (
        films.join("Twice Told (2005)").display().to_string(),
        films.join("Holiday").display().to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{tmdb}/movie/4311?"),
        200,
        &json!({"id": 4311, "title": "Twice Told", "release_date": "2005-09-01"}).to_string(),
    );
    let (status, _, said) = put(json!({"folder": twice, "tmdbId": 4311})).await;
    assert_eq!(
        (status, &said["title"]),
        (StatusCode::OK, &json!("Twice Told")),
        "{said}"
    );
    let (status, _, said) = put(json!({"folder": holiday, "ignore": true})).await;
    assert_eq!(
        (status, &said["chosen"]),
        (StatusCode::OK, &json!(true)),
        "{said}"
    );
    let (status, _, _) = put(json!({"folder": "/elsewhere", "ignore": true})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = put(json!({"folder": holiday, "ignore": true, "tmdbId": 1})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let report = read(&fx).await;
    assert_eq!(report.unnamed, 0, "{report:?}");
    assert!(copies(&fx, "films").await.iter().any(|c| c.1 == Some(4311)));
    let panel = get_ok(&app, "/api/v1/libraries").await;
    let row = panel["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == "films")
        .unwrap();
    assert_eq!(
        (&row["have"], row["unnamed"].is_null(), &row["unread"]),
        (&json!(5), true, &json!(1)),
        "{row}"
    );
    assert!(
        row["size"].as_i64().unwrap() > 0 && row["scanned"].is_string(),
        "{row}"
    );
    fx.db.drop_db().await;
}

/// TVDB has one show with two seasons, TMDB two shows of one: the folder's files are of TVDB's.
#[tokio::test]
async fn a_folder_of_a_show_tmdb_splits_is_read_as_one() {
    let Some(fx) = fixture_with("read_split", &[("SINGULARR_TVDB_KEY", "fixture")]).await else {
        return;
    };
    let folder = fx.shows.join("Series/Marsh Lights (2018) {tvdb-700}");
    for season in [1, 2] {
        let name = format!("Season 0{season}/Marsh Lights (2018) - S0{season}E01.mkv");
        held(&folder.join(name), 48);
    }
    let tmdb = "https://api.themoviedb.org/3";
    let tvdb = "https://api4.thetvdb.com/v4";
    let answer = |method: Method, url: String, body: Value| {
        fx.recorded.answer(method, &url, 200, &body.to_string());
    };
    answer(
        Method::Get,
        format!("{tmdb}/find/700?"),
        json!({"tv_results": [{"id": 8001}]}),
    );
    answer(
        Method::Get,
        format!("{tmdb}/tv/8001?"),
        json!({"id": 8001, "name": "The House", "first_air_date": "2018-10-12",
            "external_ids": {"tvdb_id": 700},
            "seasons": [{"season_number": 1, "episode_count": 1}]}),
    );
    answer(
        Method::Post,
        format!("{tvdb}/login"),
        json!({"data": {"token": "session"}}),
    );
    answer(
        Method::Get,
        format!("{tvdb}/series/700/extended"),
        json!({"data": {"id": 700, "name": "Marsh Lights", "firstAired": "2018-10-12",
            "seasons": [{"number": 1, "type": {"type": "official"}},
                        {"number": 2, "type": {"type": "official"}}]}}),
    );
    let episode = |season: i64| {
        json!({"id": 7000 + season, "seasonNumber": season, "number": 1, "isMovie": 0,
            "name": "One", "aired": "2018-10-12"})
    };
    answer(
        Method::Get,
        format!("{tvdb}/series/700/episodes/default/eng?page=0"),
        json!({"data": {"episodes": [episode(1), episode(2)]}}),
    );
    library(&fx, "series", "show", "Series", false).await;
    let report = read(&fx).await;
    assert_eq!((report.files, report.unnamed), (2, 0), "{report:?}");
    let number = singularr_sdk::numbers::Source::Tvdb(700).number();
    let of: Vec<Option<i64>> = copies(&fx, "series").await.iter().map(|c| c.1).collect();
    assert_eq!(of, [Some(number), Some(number)]);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn the_title_inside_a_movie_names_the_edition_its_name_leaves_out() {
    let Some(fx) = fixture_with("read_editions", &[]).await else {
        return;
    };
    let films = fx.movies.join("Films");
    let inside = "Fixture Film 1999 Directors Cut 1080p BluRay x264-GRP";
    titled(
        &films.join("Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [Bluray-1080p].mkv"),
        inside,
    );
    // A title of another film says nothing about this one.
    titled(
        &films.join("Long Film (1999) {tmdb-4244}/Long Film (1999) [Bluray-1080p].mkv"),
        inside,
    );
    library(&fx, "films", "movie", "Films", false).await;
    let editions = || async {
        sqlx::query_as::<_, (i64, String, Option<String>)>(
            "SELECT t.tmdb_id, c.edition_key, c.edition_tag FROM copies c
             JOIN titles t ON t.id = c.title_id ORDER BY t.tmdb_id",
        )
        .fetch_all(fx.pool())
        .await
        .unwrap()
    };
    let report = read(&fx).await;
    assert_eq!((report.files, report.errors.len()), (2, 0), "{report:?}");
    let first = editions().await;
    assert_eq!(
        first,
        [
            (4242, "directors-cut".into(), Some(inside.into())),
            (4244, "theatrical".into(), Some(inside.into()))
        ]
    );
    // Nothing changed: the rows stay as they are.
    let written: String = "SELECT string_agg(updated_at::text, ' ' ORDER BY id) FROM copies".into();
    let at = || async {
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(written.clone()))
            .fetch_one(fx.pool())
            .await
            .unwrap()
    };
    let before = at().await;
    read(&fx).await;
    assert_eq!((editions().await, at().await), (first, before));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_show_library_is_read_by_its_episodes() {
    let Some(fx) = fixture_with("read_shows", &[]).await else {
        return;
    };
    let show = fx.shows.join("Series/Fixture Show (2001) {tvdb-74343}");
    let season = show.join("Season 01");
    held(
        &season.join("Fixture Show (2001) - S01E01-E02 - Two [WEBDL-1080p]-GRP.mkv"),
        48,
    );
    held(&season.join("03 - Third.mkv"), 48);
    held(
        &show.join("Specials/Fixture Show - S00E01 - Making.mkv"),
        48,
    );
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/find/74343?",
        200,
        &json!({"movie_results": [], "tv_results": [{"id": 4343, "name": "Fixture Show"}]})
            .to_string(),
    );
    library(&fx, "series", "show", "Series", false).await;
    let report = read(&fx).await;
    assert_eq!(
        (report.files, report.unnamed, report.errors.len()),
        (3, 0, 0),
        "{report:?}"
    );
    let rows: Vec<(Option<i64>, Option<i32>, Vec<i32>)> = sqlx::query_as(
        "SELECT t.tmdb_id, c.season_number, c.episode_numbers FROM copies c
         JOIN titles t ON t.id = c.title_id
         WHERE c.library_id = 'series' ORDER BY c.season_number, c.episode_numbers",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            (Some(4343), Some(0), vec![1]),
            (Some(4343), Some(1), vec![1, 2]),
            (Some(4343), Some(1), vec![3])
        ]
    );
    fx.db.drop_db().await;
}

/// Two films, read. TMDB gives both one IMDb id: each is listed all the same.
async fn two_films(name: &str) -> Option<Fx> {
    let fx = fixture_with(name, &[]).await?;
    let films = fx.movies.join("Films");
    held(&films.join("Fixture Film (1999) {tmdb-4242}/one.mkv"), 48);
    held(&films.join("Long Film (1999) {tmdb-4244}/two.mkv"), 24);
    library(&fx, "films", "movie", "Films", false).await;
    let report = read(&fx).await;
    assert_eq!((report.files, report.errors.len()), (2, 0), "{report:?}");
    let held: Vec<Option<i64>> = copies(&fx, "films").await.iter().map(|c| c.1).collect();
    assert_eq!(held, [Some(4242), Some(4244)]);
    Some(fx)
}

#[tokio::test]
async fn a_library_folder_that_is_not_mounted_takes_nothing_away() {
    let Some(fx) = two_films("read_refused").await else {
        return;
    };
    let films = fx.movies.join("Films");
    let before = copies(&fx, "films").await;
    // Another folder is there now, and it is empty.
    std::fs::rename(&films, fx.movies.join("Away")).unwrap();
    std::fs::create_dir(&films).unwrap();
    let report = read(&fx).await;
    assert_eq!((report.files, report.errors.len()), (2, 1), "{report:?}");
    assert_eq!(copies(&fx, "films").await, before);
    let app = routes::router(fx.st.clone());
    let panel = get_ok(&app, "/api/v1/libraries").await;
    let refused = &panel["libraries"][0]["scanRefused"];
    assert_eq!(
        (&refused["known"], &refused["found"]),
        (&json!(2), &json!(0)),
        "{panel}"
    );
    // Back: nothing was lost and nothing is new.
    std::fs::remove_dir(&films).unwrap();
    std::fs::rename(fx.movies.join("Away"), &films).unwrap();
    let report = read(&fx).await;
    assert_eq!((report.opened, report.errors.len()), (0, 0), "{report:?}");
    assert_eq!(copies(&fx, "films").await, before);
    // It is empty for good: the owner says so, with the count.
    std::fs::rename(&films, fx.movies.join("Away")).unwrap();
    std::fs::create_dir(&films).unwrap();
    read(&fx).await;
    let apply = "/api/v1/libraries/films/apply-scan";
    let (status, _, said) = call(&app, "POST", apply, OWNER, Some(r#"{"gone": 1}"#)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    let (status, _, said) = call(&app, "POST", apply, OWNER, Some(r#"{"gone": 2}"#)).await;
    assert_eq!(
        (status, &said["removed"]),
        (StatusCode::OK, &json!(2)),
        "{said}"
    );
    let report = read(&fx).await;
    assert_eq!((report.files, report.errors.len()), (0, 0), "{report:?}");
    assert_eq!(copies(&fx, "films").await, []);
    fx.db.drop_db().await;
}

/// A library that is added while another is read has its own turn right after, not an hour later.
#[tokio::test]
async fn a_library_added_during_a_run_is_read_after_it() {
    let Some(t) = TestDb::new("read_asked").await else {
        return;
    };
    let pool = &t.pool;
    sqlx::query(
        "INSERT INTO job_schedules (key, kind, queue, every_secs, floor_secs, next_run_at)
         VALUES ($1, $2, 'scans', 3600, 60, now() + interval '1 hour')",
    )
    .bind(reading::JOB)
    .bind(reading::KIND)
    .execute(pool)
    .await
    .unwrap();
    let jobs = || async {
        sqlx::query_scalar::<_, String>("SELECT state FROM jobs WHERE kind = $1 ORDER BY id")
            .bind(reading::KIND)
            .fetch_all(pool)
            .await
            .unwrap()
    };
    reading::ask(pool).await;
    assert_eq!(jobs().await, ["queued"]);
    sqlx::query("UPDATE jobs SET state = 'running', locked_until = now() + interval '1 hour'")
        .execute(pool)
        .await
        .unwrap();
    reading::ask(pool).await;
    assert_eq!(jobs().await, ["running"]);
    sqlx::query("UPDATE jobs SET state = 'done', locked_until = NULL, finished_at = now()")
        .execute(pool)
        .await
        .unwrap();
    for _ in 0..100 {
        if jobs().await.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(jobs().await, ["done", "queued"]);
    t.drop_db().await;
}

#[tokio::test]
async fn a_file_keeps_its_row_under_another_name_and_leaves_when_it_is_deleted() {
    let Some(fx) = two_films("read_renamed").await else {
        return;
    };
    let films = fx.movies.join("Films");
    let before = copies(&fx, "films").await;
    // The new folder's name says nothing: the title goes with the file.
    std::fs::rename(
        films.join("Fixture Film (1999) {tmdb-4242}"),
        films.join("Misc"),
    )
    .unwrap();
    let report = read(&fx).await;
    assert_eq!((report.opened, report.unnamed), (0, 0), "{report:?}");
    let after = copies(&fx, "films").await;
    let one = |rows: &[Copy]| rows.iter().find(|c| c.1 == Some(4242)).cloned().unwrap();
    assert_eq!(one(&after).0, one(&before).0, "the same row");
    assert_eq!(one(&after).2, "movies/Films/Misc/one.mkv");
    // The same folder may lose every file.
    std::fs::remove_dir_all(films.join("Misc")).unwrap();
    std::fs::remove_dir_all(films.join("Long Film (1999) {tmdb-4244}")).unwrap();
    let report = read(&fx).await;
    assert_eq!((report.files, report.errors.len()), (0, 0), "{report:?}");
    assert_eq!(copies(&fx, "films").await, []);
    fx.db.drop_db().await;
}

/// Listing a library takes a while. What an import changes in the meantime is seen as it is, and
/// so is what somebody deletes.
#[tokio::test]
async fn what_changes_while_a_library_is_listed_is_seen_as_it_is() {
    let Some(fx) = two_films("read_meanwhile").await else {
        return;
    };
    let films = fx.movies.join("Films");
    let before = copies(&fx, "films").await;
    // An import has its turn to write what is known of the library.
    let mut import = fx.pool().begin().await.unwrap();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('singularr.library.files:films', 0))",
    )
    .execute(&mut *import)
    .await
    .unwrap();
    let deps = reader(&fx);
    let pass = tokio::spawn(async move { reading::pass(&deps).await.unwrap() });
    // The reading has listed the folders and waits.
    let mut waits = false;
    for _ in 0..200 {
        waits = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_locks WHERE locktype = 'advisory' AND NOT granted
                AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(fx.pool())
        .await
        .unwrap();
        if waits {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(waits, "the reading did not get to its turn");
    // One file gets another name, another comes beside it, and the second film is deleted, each on
    // the disk and in what is known.
    let fixture = films.join("Fixture Film (1999) {tmdb-4242}");
    std::fs::rename(fixture.join("one.mkv"), fixture.join("better.mkv")).unwrap();
    sqlx::query("UPDATE library_files SET path = replace(path, 'one.mkv', 'better.mkv')")
        .execute(&mut *import)
        .await
        .unwrap();
    let cut = fixture.join("cut.mkv");
    held(&cut, 12);
    sqlx::query(
        "INSERT INTO library_files (library_id, path, folder, size_bytes, modified_at)
         VALUES ('films', $1, $2, $3, date_trunc('microseconds', to_timestamp($4)))",
    )
    .bind(cut.to_str().unwrap())
    .bind(fixture.to_str().unwrap())
    .bind(i64::try_from(cut.metadata().unwrap().len()).unwrap())
    .bind(
        cut.metadata()
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64(),
    )
    .execute(&mut *import)
    .await
    .unwrap();
    std::fs::remove_dir_all(films.join("Long Film (1999) {tmdb-4244}")).unwrap();
    sqlx::query("DELETE FROM library_files WHERE path LIKE '%Long Film%'")
        .execute(&mut *import)
        .await
        .unwrap();
    import.commit().await.unwrap();
    let report = pass.await.unwrap();
    assert_eq!((report.files, report.errors.len()), (2, 0), "{report:?}");
    let after = copies(&fx, "films").await;
    let names: Vec<&str> = after
        .iter()
        .map(|c| c.2.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(names, ["better.mkv", "cut.mkv"]);
    assert_eq!(after[0].0, before[0].0, "the same row");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_linked_section_hands_its_files_over_and_keeps_the_plays() {
    let Some(fx) = fixture_with("read_takeover", &[]).await else {
        return;
    };
    let path = fx
        .movies
        .join("Films/Fixture Film (1999) {tmdb-4242}/one.mkv");
    held(&path, 48);
    library(&fx, "films", "movie", "Films", true).await;
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
         INSERT INTO libraries (id, name, kind, integration, machine_id, section_key, locations)
         VALUES ('plex-films', 'Films', 'movie', 'plex', 'm1', 'films', '{}');
         INSERT INTO titles (kind, title, sort_title, year, tmdb_id, ext_key)
         VALUES ('movie', 'Fixture Film', 'fixture film', 1999, 4242, 'movie:4242');
         INSERT INTO title_server (server, server_kind, rating_key, library_id, title_id, native_holding, plays, added_at)
         SELECT 'plex', 'plex', '77', 'plex-films', id, true, 3, '2020-02-03 10:00+00' FROM titles;",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let old: i64 = sqlx::query_scalar(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             episode_numbers, relative_path, release_name, name_source, parsed, held)
         SELECT id, 'plex-films', 'plex', 77, 771, '{}', $1, 'one', 'file', '{}', '{}' FROM titles
         RETURNING id",
    )
    .bind(path.display().to_string())
    .fetch_one(fx.pool())
    .await
    .unwrap();
    // Until the first reading is complete, the section's listing says what the library holds.
    let source = "SELECT source FROM defined_plex_sections WHERE id = 'films'";
    let before: String = sqlx::query_scalar(source)
        .fetch_one(fx.pool())
        .await
        .unwrap();
    assert_eq!(before, "plex");
    read(&fx).await;
    let after: String = sqlx::query_scalar(source)
        .fetch_one(fx.pool())
        .await
        .unwrap();
    assert_eq!(after, "singularr");
    let rows = copies(&fx, "films").await;
    assert_eq!(
        rows.iter().map(|c| c.0).collect::<Vec<_>>(),
        [old],
        "the row stays"
    );
    assert_eq!(copies(&fx, "plex-films").await, []);
    let servers: Vec<(String, bool, i32)> = sqlx::query_as(
        "SELECT server, native_holding, plays::int FROM title_server ORDER BY server",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    assert_eq!(
        servers,
        [("plex".into(), false, 3), ("singularr".into(), true, 0)]
    );
    let told = kinds(fx.pool(), 0).await;
    assert_eq!(told, Vec::<String>::new(), "nothing happened to the files");
    // The title is as old as the server said, also with a new file once the server is gone.
    let since = "SELECT to_char(added_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')
                 FROM title_server WHERE server = 'singularr'";
    for _ in 0..2 {
        let day: String = sqlx::query_scalar(since)
            .fetch_one(fx.pool())
            .await
            .unwrap();
        assert_eq!(day, "2020-02-03 10:00");
        sqlx::raw_sql(
            "UPDATE title_server SET added_at = NULL WHERE server = 'plex';
             UPDATE library_files SET added_at = now();",
        )
        .execute(fx.pool())
        .await
        .unwrap();
        read(&fx).await;
    }
    // The library goes to a manager: the section lists it again.
    sqlx::query(
        "UPDATE defined_libraries SET revision = revision + 1, definition = jsonb_set(jsonb_set(
             definition, '{choices,mode}', '\"catalog\"'), '{choices,profile}', 'null')",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    read(&fx).await;
    let again: String = sqlx::query_scalar(source)
        .fetch_one(fx.pool())
        .await
        .unwrap();
    assert_eq!(again, "plex");
    assert!(!own(&fx, "films").await);
    fx.db.drop_db().await;
}

/// The titles by TMDB id, with their tags.
async fn tagged(fx: &Fx) -> Vec<(i64, i64, Vec<String>)> {
    sqlx::query_as(
        "SELECT t.id, t.tmdb_id, coalesce(array_agg(g.tag ORDER BY g.tag)
                                          FILTER (WHERE g.tag IS NOT NULL), '{}')
         FROM titles t LEFT JOIN title_tags g ON g.title_id = t.id GROUP BY t.id ORDER BY t.tmdb_id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// Nobody follows these two films: the library holds them by their files alone. Plex lists one.
#[tokio::test]
async fn an_archived_library_sets_aside_what_its_files_alone_held() {
    let Some(fx) = two_films("read_archive").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO title_tags (title_id, tag, set_by) SELECT id, 'keep', 'owner' FROM titles;
         INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
         INSERT INTO libraries (id, name, kind, integration, machine_id, section_key, locations)
         VALUES ('plex-films', 'Films', 'movie', 'plex', 'm1', 'films', '{}');
         INSERT INTO title_server (server, server_kind, rating_key, library_id, title_id, native_holding)
         SELECT 'plex', 'plex', '77', 'plex-films', id, false FROM titles WHERE tmdb_id = 4244;",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let whole = tagged(&fx).await;
    let files = copies(&fx, "films").await;
    assert_eq!((whole.len(), files.len()), (2, 2));
    let app = routes::router(fx.st.clone());
    let effect = "/api/v1/libraries/films/archive";
    let (status, _, told) = call(&app, "GET", effect, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(
        (&told["titles"], &told["leaving"], &told["beside"]),
        (&json!(2), &json!(1), &json!(["plex"])),
        "{told}"
    );

    let archive = format!("/api/v1/libraries/films?revision={}", told["revision"]);
    let (status, _, said) = call(&app, "DELETE", &archive, OWNER, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{said}");
    // What Plex lists stays as it is, before and after the folders are read again.
    for _ in 0..2 {
        assert_eq!(tagged(&fx).await, whole[1..]);
        let aside: i64 = sqlx::query_scalar("SELECT count(*) FROM shelved_titles")
            .fetch_one(fx.pool())
            .await
            .unwrap();
        assert_eq!(aside, 1);
        read(&fx).await;
    }
    assert_eq!(copies(&fx, "films").await, []);

    let revision = told["revision"].as_i64().unwrap() + 1;
    let (status, _, back) = call(
        &app,
        "POST",
        "/api/v1/libraries/films/restore",
        OWNER,
        Some(&json!({"revision": revision}).to_string()),
    )
    .await;
    assert_eq!(
        (status, &back["titles"]),
        (StatusCode::OK, &json!(1)),
        "{back}"
    );
    assert_eq!(tagged(&fx).await, whole);
    read(&fx).await;
    assert_eq!(tagged(&fx).await, whole);
    let again: Vec<(Option<i64>, String)> = copies(&fx, "films")
        .await
        .into_iter()
        .map(|c| (c.1, c.2))
        .collect();
    let before: Vec<(Option<i64>, String)> = files.into_iter().map(|c| (c.1, c.2)).collect();
    assert_eq!(again, before);
    fx.db.drop_db().await;
}

/// A library that becomes another manager's gives its titles up as well.
#[tokio::test]
async fn a_library_singularr_gives_up_leaves_what_plex_lists() {
    let Some(fx) = two_films("read_give_up").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
         INSERT INTO libraries (id, name, kind, integration, machine_id, section_key, locations)
         VALUES ('plex-films', 'Films', 'movie', 'plex', 'm1', 'films', '{}');
         INSERT INTO title_server (server, server_kind, rating_key, library_id, title_id, native_holding)
         SELECT 'plex', 'plex', '77', 'plex-films', id, false FROM titles WHERE tmdb_id = 4244;
         UPDATE defined_libraries SET revision = revision + 1, definition = jsonb_set(jsonb_set(
             definition, '{choices,mode}', '\"catalog\"'), '{choices,profile}', 'null');",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let whole = tagged(&fx).await;
    read(&fx).await;
    assert_eq!(tagged(&fx).await, whole[1..]);
    fx.db.drop_db().await;
}

/// What the readings found that others did: the kind of change and the number of files.
pub(super) async fn outside(fx: &Fx) -> Vec<(String, i32)> {
    sqlx::query_as("SELECT what, count FROM library_outside_changes ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

/// What others do in the library's folders has its row: a folder's first reading is one, then each
/// title's files that came, got another name, were replaced or went, with the title.
#[tokio::test]
async fn what_others_do_in_a_library_is_in_its_history() {
    let Some(fx) = two_films("read_outside").await else {
        return;
    };
    let app = routes::router(fx.st.clone());
    let films = fx.movies.join("Films");
    let seen = async || {
        let all = get_ok(&app, "/api/v1/activity/history?by=outside").await;
        all["history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let of = |v: &Value| v.as_str().unwrap_or("-").to_string();
                (of(&r["event"]), of(&r["title"]["id"]), r["files"].clone())
            })
            .collect::<Vec<_>>()
    };
    let first = ("read".to_string(), "-".to_string(), Value::Null);
    assert_eq!(
        seen().await,
        std::slice::from_ref(&first),
        "one row, not one for each file"
    );
    read(&fx).await;
    assert_eq!(seen().await.len(), 1, "nothing happened");

    // A disc somebody ripped, and a file written to again that is as large as before.
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/4245?",
        200,
        &json!({"id": 4245, "title": "Third Film", "release_date": "1999-05-01",
                "original_language": "en"})
        .to_string(),
    );
    held(&films.join("Third Film (1999) {tmdb-4245}/ripped.mkv"), 24);
    aged(&films.join("Long Film (1999) {tmdb-4244}/two.mkv"), 12);
    read(&fx).await;
    let found = (
        "found".to_string(),
        "movie-4245".to_string(),
        json!([{"name": "ripped.mkv"}]),
    );
    assert_eq!(seen().await, [found.clone(), first.clone()]);

    // Another name, another content, and gone with its folder: the title stays with the row.
    let disc = films.join("Third Film (1999) {tmdb-4245}");
    std::fs::rename(disc.join("ripped.mkv"), disc.join("Third Film.mkv")).unwrap();
    titled(
        &films.join("Long Film (1999) {tmdb-4244}/two.mkv"),
        &"longer ".repeat(400),
    );
    std::fs::remove_dir_all(films.join("Fixture Film (1999) {tmdb-4242}")).unwrap();
    read(&fx).await;
    let mut now = seen().await;
    now.truncate(3);
    now.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        now,
        [
            (
                "changed".to_string(),
                "movie-4244".to_string(),
                json!([{"name": "two.mkv"}])
            ),
            (
                "removed".to_string(),
                "movie-4242".to_string(),
                json!([{"name": "one.mkv"}])
            ),
            (
                "renamed".to_string(),
                "movie-4245".to_string(),
                json!([{"name": "ripped.mkv", "to": "Third Film.mkv"}])
            ),
        ]
    );
    // A folder that is no longer the library's lost nothing.
    let before = outside(&fx).await.len();
    sqlx::raw_sql(
        "UPDATE defined_libraries SET definition=jsonb_set(definition,'{destinations}','[]'),
             revision=revision+1",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    read(&fx).await;
    assert_eq!(outside(&fx).await.len(), before);
    fx.db.drop_db().await;
}

#[tokio::test]
async fn an_import_ends_in_the_library_without_a_media_server() {
    let Some((fx, _top, _worker)) = with_worker("read_import").await else {
        return;
    };
    switch_on(&fx).await;
    library(&fx, "films", "movie", "Films", false).await;
    held(
        &fx.movies.join("Films/Long Film (1999) {tmdb-4244}/two.mkv"),
        48,
    );
    read(&fx).await;
    let release = fx.downloads.join(FILM);
    video(&release.join(format!("{FILM}.mkv")));
    // The scheduled search read the movie as missing and looks at it again in an hour.
    sqlx::query(
        "WITH s AS (
             INSERT INTO native_search_schedules(library_id,mode,live_source,daily_limit,
                                                 repeat_hours,changed_by)
             VALUES('films','trial','none',1,72,'owner') RETURNING library_id
         )
         INSERT INTO native_search_titles(library_id,tmdb_id,next_at)
         SELECT s.library_id,t.id,now()+interval '1 hour'
         FROM s,unnest(ARRAY[4242,4244]::bigint[]) AS t(id)",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    grab(&fx, &film("films", "READ1"), "confirmed", true).await;
    download(&fx, "READ1", &fx.content(FILM), 1.0).await;
    let assess = reader(&fx).assess;
    let deps = deps_of(&fx.st).with_reading(&fx.st.config, assess);
    settle(&deps).await;
    deliver(&fx).await;
    settle(&deps).await;
    look_now(&fx).await;
    settle(&deps).await;
    let (row, _) = super::native_import::only(fx.pool()).await;
    assert_eq!(wait_of(&row).0, "imported", "{:?}", wait_of(&row));
    let held: Vec<Option<i64>> = copies(&fx, "films").await.iter().map(|c| c.1).collect();
    assert_eq!(held, [Some(4242), Some(4244)]);
    let due: Vec<i64> =
        sqlx::query_scalar("SELECT tmdb_id FROM native_search_titles WHERE next_at<=now()")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    assert_eq!(due, [4242], "the imported movie alone is read again");
    // What Singularr put there is its import, never a file from outside.
    assert_eq!(outside(&fx).await, [("read".to_string(), 1)]);
    let history = get_ok(&routes::router(fx.st.clone()), "/api/v1/activity/history").await;
    let words: Vec<(&str, &str)> = history["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["event"].as_str().unwrap(), r["by"].as_str().unwrap()))
        .collect();
    assert_eq!(
        words,
        [
            ("imported", "download"),
            ("grabbed", "download"),
            ("read", "outside")
        ],
        "{history:#}"
    );
    // The next reading of the whole library finds nothing new.
    let events = kinds(fx.pool(), 0).await.len();
    let report = read(&fx).await;
    assert_eq!(
        (report.files, report.opened, report.again),
        (2, 0, false),
        "{report:?}"
    );
    assert_eq!(kinds(fx.pool(), 0).await.len(), events);
    fx.db.drop_db().await;
}
