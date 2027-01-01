//! Subtitles a Native library's videos are missing (#662): off without settings, a trial that
//! downloads nothing, on; what is taken, written, refused and counted; one looked for by hand. Their
//! timing against the sound, those a Whisper service makes, and a weak one replaced (#665). Those an
//! AI service translates from another one of the video (#673). The provider and the services answer
//! from the test and the placement worker runs as its own process on the test's folders. Nothing here
//! reaches a real service.
use super::native_import::{FFMPEG, Fx, OWNER, deps_of, library, video};
use super::native_place::{grow, with_worker_and};
use super::native_replacements::finish;
use super::{Area, Folder, Grant, Method, StatusCode, call, granted, routes};
use crate::native_place::Worker;
use serde_json::{Value, json};
use singularr::subtitles::pass::{self, Passed};
use singularr::subtitles::work;
use std::path::Path;

const SCHEDULES: &str = "/api/v1/acquire/subtitles/schedules";
const LOGIN: &str = "api.opensubtitles.com/api/v1/login";
const DOWNLOAD: &str = "api.opensubtitles.com/api/v1/download";
const GROUP: &str = "Fixture.Film.1999.1080p.BluRay.x264-GRP";
const ACCOUNT: [(&str, &str); 5] = [
    ("SINGULARR_OPENSUBTITLES_API_KEY", "the-key"),
    ("SINGULARR_OPENSUBTITLES_USER", "the-user"),
    ("SINGULARR_OPENSUBTITLES_PASSWORD", "the-password"),
    ("SINGULARR_WHISPER_URL", "http://whisper.test:9000/"),
    ("SINGULARR_AI_URL", "http://ai.test:11434/"),
];

/// The Native movie library over its Plex section, the provider signed in, and the switches on.
async fn setup(name: &str) -> Option<(Fx, Folder, Worker)> {
    setup_with(name, &ACCOUNT).await
}

async fn setup_with(name: &str, env: &[(&str, &str)]) -> Option<(Fx, Folder, Worker)> {
    let (fx, top, worker) = with_worker_and(name, env).await?;
    library(&fx, "films", "movie", "Films", true).await;
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES('plex','plex');
         INSERT INTO libraries(id,name,kind,integration,section_key,machine_id)
         VALUES('s1','Cinema','movie','plex','films','m1');",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let token = json!({"token": "t1", "base_url": "api.opensubtitles.com"}).to_string();
    fx.recorded.answer(Method::Post, LOGIN, 200, &token);
    allow(&fx, true).await;
    Some((fx, top, worker))
}

async fn owner(fx: &Fx, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let body = body.map(|b| b.to_string());
    let app = routes::router(fx.st.clone());
    let (status, _, answer) = call(&app, method, path, OWNER, body.as_deref()).await;
    (status, answer)
}

async fn allow(fx: &Fx, download: bool) {
    let word = if download { "act" } else { "read" };
    for (id, action, word) in [
        ("placement", "write-subtitles", "act"),
        ("opensubtitles", "download-subtitles", word),
    ] {
        let signed_in = fx
            .st
            .engines
            .subtitles
            .as_ref()
            .is_some_and(|s| s.provider.is_some());
        if id == "opensubtitles" && !signed_in {
            continue;
        }
        let path = format!("/api/v1/integrations/{id}");
        let body = json!({"actions": {action: word}});
        let (status, detail) = owner(fx, "PATCH", &path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
    }
}

/// A movie with its video in the library, as its media server lists it. Its path.
async fn movie(fx: &Fx, tmdb: i64, name: &str) -> String {
    movie_of(fx, tmdb, name, video).await
}

async fn movie_of(fx: &Fx, tmdb: i64, name: &str, file: impl FnOnce(&Path)) -> String {
    let path = fx.movies.join(format!("Films/Film {tmdb}/{name}.mkv"));
    file(&path);
    let bytes = grow(&path, usize::try_from(tmdb).unwrap()).len();
    let path = path.display().to_string();
    sqlx::query(
        "WITH t AS (INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year)
            VALUES('movie:'||$1,'movie',$1,'Film '||$1,'film '||$1,1999) RETURNING id)
         INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
            episode_numbers,relative_path,release_name,name_source,size_bytes,parsed,held)
         SELECT id,'s1','plex',id,$1,'{}',$2,$3,'scene',$4,'{}','{}' FROM t",
    )
    .bind(tmdb)
    .bind(&path)
    .bind(name)
    .bind(i64::try_from(bytes).unwrap())
    .execute(fx.pool())
    .await
    .unwrap();
    path
}

/// What the provider has for a movie: each file with its release.
fn offers(fx: &Fx, tmdb: i64, list: &[(i64, &str)]) {
    let data: Vec<Value> = list
        .iter()
        .map(|(file, release)| {
            json!({"id": file.to_string(), "type": "subtitle", "attributes": {
                "language": "en", "release": release, "download_count": 10,
                "hearing_impaired": false, "foreign_parts_only": false, "fps": 25.0,
                "from_trusted": false, "ai_translated": false, "machine_translated": false,
                "moviehash_match": false, "upload_date": "2019-09-04T19:36:00Z",
                "feature_details": {"feature_type": "Movie", "tmdb_id": tmdb},
                "files": [{"file_id": file, "cd_number": 1, "file_name": "film.srt"}]}})
        })
        .collect();
    fx.recorded.answer(
        Method::Get,
        &format!("tmdb_id={tmdb}"),
        200,
        &json!({"total_pages": 1, "data": data}).to_string(),
    );
}

/// What a download of a file brings, and how many are left after it.
fn brings(fx: &Fx, file: i64, text: &str, left: i64) {
    let at = format!("https://www.opensubtitles.com/download/F{file}/subfile/film.srt");
    let reset = chrono::Utc::now() + chrono::TimeDelta::hours(5);
    let link = json!({"link": at, "file_name": "film.srt", "remaining": left,
        "reset_time_utc": reset.to_rfc3339()});
    fx.recorded.answer_body(
        Method::Post,
        DOWNLOAD,
        &format!("\"file_id\":{file}"),
        200,
        &link.to_string(),
    );
    fx.recorded
        .answer(Method::Get, &format!("/F{file}/"), 200, text);
}

fn srt(line: &str) -> String {
    format!("1\n00:00:00,200 --> 00:00:00,900\n{line}\n")
}

/// Save the library's settings as the page does: English, over the revision they are at.
async fn plan(fx: &Fx, mode: &str, limit: i32) -> Value {
    plan_of(fx, "films", mode, &["en"], limit).await
}

async fn plan_of(fx: &Fx, library: &str, mode: &str, languages: &[&str], limit: i32) -> Value {
    let wanted: Vec<Value> = languages
        .iter()
        .map(|l| json!({"language": l, "form": "full"}))
        .collect();
    let body = json!({"revision": row_of(fx, library).await["revision"], "mode": mode,
        "wanted": wanted, "embedded": "any", "least": 72, "machine": false, "dailyLimit": limit,
        "timing": true, "whisper": "off", "ai": false,
        "upgradeDays": 7});
    save(fx, library, body).await
}

async fn save(fx: &Fx, library: &str, body: Value) -> Value {
    let (status, saved) = owner(fx, "PUT", &format!("{SCHEDULES}/{library}"), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    saved
}

async fn library_row(fx: &Fx) -> Value {
    row_of(fx, "films").await
}

async fn row_of(fx: &Fx, library: &str) -> Value {
    let (status, all) = owner(fx, "GET", SCHEDULES, None).await;
    assert_eq!(status, StatusCode::OK, "{all}");
    let rows = all["libraries"].as_array().unwrap();
    rows.iter()
        .find(|l| l["library"] == library)
        .unwrap()
        .clone()
}

async fn results(fx: &Fx, show: &str) -> Vec<Value> {
    results_of(fx, "films", show).await
}

async fn results_of(fx: &Fx, library: &str, show: &str) -> Vec<Value> {
    let path = format!("{SCHEDULES}/{library}/results?show={show}");
    let (status, page) = owner(fx, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["rows"].as_array().unwrap().clone()
}

async fn pass_once(fx: &Fx) -> Passed {
    pass::pass(&fx.st).await.unwrap()
}

/// Every open download sent, and read once when its answer was lost.
async fn deliver(fx: &Fx) -> Vec<(String, Option<String>)> {
    let outbox = fx.st.outbox();
    let open: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM acts WHERE integration='opensubtitles' AND state='pending' ORDER BY id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    for id in open {
        outbox.send(id).await.unwrap();
    }
    work_all(fx).await;
    sqlx::query_as("SELECT state,error FROM acts WHERE integration='opensubtitles' ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

/// Everything that came is timed, and what is made is made.
async fn work_all(fx: &Fx) {
    let mut last = work::Last::default();
    while work::step(&fx.st, &mut last).await.unwrap() {}
}

fn asked(fx: &Fx, part: &str) -> usize {
    let sent = fx.recorded.calls_sent();
    sent.iter().filter(|c| c.url.contains(part)).count()
}

/// The wait after a search, a day's limit and a read go into the past.
async fn days_pass(fx: &Fx, days: i32) {
    for sql in [
        "UPDATE subtitle_wants SET next_at=next_at-make_interval(days=>$1),
            taken_at=taken_at-make_interval(days=>$1),make_at=make_at-make_interval(days=>$1),
            translate_at=translate_at-make_interval(days=>$1)",
        "UPDATE subtitle_work SET next_at=next_at-make_interval(days=>$1),
            created_at=created_at-make_interval(days=>$1)",
        "UPDATE subtitle_videos SET next_at=next_at-make_interval(days=>$1)",
        "UPDATE subtitle_schedules SET listed_at=listed_at-make_interval(days=>$1)",
        "UPDATE subtitle_downloads SET asked_at=asked_at-make_interval(days=>$1)",
        "UPDATE subtitle_provider SET resets_at=resets_at-make_interval(days=>$1),
            read_at=read_at-make_interval(days=>$1),hold_until=hold_until-make_interval(days=>$1)",
    ] {
        sqlx::query(sql)
            .bind(days)
            .execute(fx.pool())
            .await
            .unwrap();
    }
}

fn beside(path: &str) -> String {
    format!("{}.en.srt", path.strip_suffix(".mkv").unwrap())
}

/// Without settings nothing is read or asked. A trial says what it would take, once, and downloads
/// nothing. A video with the subtitle beside it is not searched for.
#[tokio::test]
async fn a_trial_shows_its_choice_and_downloads_nothing() {
    let Some((fx, _top, _worker)) = setup("subsearch_trial").await else {
        return;
    };
    movie(&fx, 501, GROUP).await;
    let held = movie(&fx, 502, "Second.Film.1999.WEB-DL-GRP").await;
    std::fs::write(beside(&held), srt("There")).unwrap();
    offers(&fx, 501, &[(11, "Fixture.Film.1999.WEBRip"), (12, GROUP)]);
    assert_eq!(pass_once(&fx).await, Passed::default());
    assert_eq!(library_row(&fx).await["counts"]["videos"], 0);
    assert_eq!(asked(&fx, "opensubtitles"), 0);

    let saved = plan(&fx, "trial", 20).await;
    assert_eq!(saved["revision"], 1, "{saved}");
    let first = pass_once(&fx).await;
    assert_eq!((first.read, first.searched, first.trial), (2, 1, 1));
    let second = pass_once(&fx).await;
    assert_eq!((second.searched, second.trial), (0, 0));
    let row = library_row(&fx).await;
    assert_eq!(row["counts"]["videos"], 2, "{row}");
    assert_eq!(row["counts"]["missing"], 1, "{row}");
    assert_eq!(row["counts"]["trial"], 1, "{row}");
    assert_eq!(row["problem"], Value::Null, "{row}");
    let shown = results(&fx, "trial").await;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["offer"]["file"], "12", "{shown:?}");
    assert_eq!(shown[0]["offer"]["score"], 97, "{shown:?}");
    assert_eq!(shown[0]["file"], format!("{GROUP}.mkv"), "{shown:?}");
    assert!(deliver(&fx).await.is_empty());
    assert_eq!((asked(&fx, "/login"), asked(&fx, "/download")), (0, 0));

    // On, what the trial chose is due at once.
    brings(&fx, 12, &srt("Now"), 9);
    plan(&fx, "on", 20).await;
    assert_eq!(pass_once(&fx).await.asked, 1);
    fx.db.drop_db().await;
}

/// Settings saved before the library's folders were read: its first videos are searched for at the
/// next pass. After that a new one waits for the next listing.
#[tokio::test]
async fn a_library_without_videos_is_listed_at_each_pass() {
    let Some((fx, _top, _worker)) = setup("subsearch_first").await else {
        return;
    };
    offers(&fx, 501, &[(12, GROUP)]);
    plan(&fx, "trial", 20).await;
    assert_eq!(pass_once(&fx).await.read, 0);
    movie(&fx, 501, GROUP).await;
    let first = pass_once(&fx).await;
    assert_eq!((first.read, first.trial), (1, 1));
    movie(&fx, 502, "Second.Film.1999.WEB-DL-GRP").await;
    assert_eq!(pass_once(&fx).await.read, 0);
    fx.db.drop_db().await;
}

/// The chosen subtitle is downloaded once, written beside its video and counted. Taken away by the
/// owner, the next best one takes its place.
#[tokio::test]
async fn a_missing_subtitle_is_downloaded_once_and_written_beside_its_video() {
    let Some((fx, _top, _worker)) = setup("subsearch_take").await else {
        return;
    };
    let path = movie(&fx, 501, GROUP).await;
    offers(
        &fx,
        501,
        &[(11, "Fixture.Film.1999.720p.BluRay"), (12, GROUP)],
    );
    brings(&fx, 12, &srt("Best"), 9);
    brings(&fx, 11, &srt("Next"), 8);
    plan(&fx, "on", 20).await;
    assert_eq!(pass_once(&fx).await.asked, 1);
    assert_eq!(pass_once(&fx).await.asked, 0);
    assert_eq!(results(&fx, "missing").await[0]["open"], "download");
    assert_eq!(deliver(&fx).await, [("confirmed".to_string(), None)]);
    finish(&fx).await;
    let written = beside(&path);
    assert_eq!(std::fs::read_to_string(&written).unwrap(), srt("Best"));
    let taken = results(&fx, "taken").await;
    assert_eq!(taken.len(), 1, "{taken:?}");
    let (_, now) = owner(&fx, "GET", SCHEDULES, None).await;
    assert_eq!(now["provider"]["remaining"], 9, "{now}");
    assert_eq!(now["libraries"][0]["counts"]["downloads"], 1, "{now}");
    assert_eq!(now["libraries"][0]["counts"]["taken"], 1, "{now}");
    // Read again, it is held: nothing more is asked for.
    days_pass(&fx, 8).await;
    assert_eq!(pass_once(&fx).await.searched, 0);
    assert_eq!(asked(&fx, DOWNLOAD), 1);

    let id: i64 = sqlx::query_scalar("SELECT id FROM library_subtitles")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    let remove = format!("/api/v1/acquire/subtitles/{id}/remove");
    let (status, answer) = owner(&fx, "POST", &remove, None).await;
    assert!(status.is_success(), "{status} {answer}");
    finish(&fx).await;
    assert!(!std::path::Path::new(&written).exists());
    assert_eq!(pass_once(&fx).await.asked, 1);
    deliver(&fx).await;
    finish(&fx).await;
    assert_eq!(std::fs::read_to_string(&written).unwrap(), srt("Next"));
    fx.db.drop_db().await;
}

/// The media server sees the library's folder under another name: from now on it lists every file
/// there. Of the folders the library names, one holds the whole share and one is only spelled alike.
async fn served_elsewhere(fx: &Fx, library: &str, folder: &Path) {
    let folder = folder.display().to_string();
    let (root, below) = folder.rsplit_once('/').unwrap();
    let served = format!("/data/{library}");
    let destinations = json!([
        {"root": "/nowhere", "relative": "", "plexFolder": "/data"},
        {"root": root, "relative": below, "plexFolder": served},
        {"root": "/nowhere", "relative": "", "plexFolder": &served[..served.len() - 1]}]);
    sqlx::query(
        "UPDATE defined_libraries SET revision=revision+1,
            definition=jsonb_set(definition,'{destinations}',$2) WHERE id=$1",
    )
    .bind(library)
    .bind(destinations)
    .execute(fx.pool())
    .await
    .unwrap();
    let moved = sqlx::query(
        "UPDATE copies SET relative_path=$2||substr(relative_path,length($1)+1)
         WHERE starts_with(relative_path,$1||'/')",
    )
    .bind(&folder)
    .bind(&served)
    .execute(fx.pool())
    .await
    .unwrap();
    assert_eq!(moved.rows_affected(), 1);
}

/// A video is read, looked for and given its subtitle where this host has it, and the pages of its
/// library, its title and its season name the subtitle files beside it.
#[tokio::test]
async fn a_folder_the_server_sees_elsewhere_is_found_here() {
    let Some((fx, _top, _worker)) = setup("subsearch_folders").await else {
        return;
    };
    let path = movie(&fx, 4242, GROUP).await;
    served_elsewhere(&fx, "films", &fx.movies.join("Films")).await;
    offers(&fx, 4242, &[(12, GROUP)]);
    brings(&fx, 12, &srt("Best"), 9);
    plan(&fx, "on", 20).await;
    let passed = pass_once(&fx).await;
    assert_eq!((passed.read, passed.searched, passed.asked), (1, 1, 1));
    assert_eq!(deliver(&fx).await, [("confirmed".to_string(), None)]);
    finish(&fx).await;
    let written = std::fs::read_to_string(beside(&path)).unwrap();
    assert_eq!(written, srt("Best"));

    let one = json!([{"language": "en", "codec": "srt", "forced": false, "sdh": false}]);
    let page = "/api/v1/library/subtitles?library=films";
    let (status, page) = owner(&fx, "GET", page, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["files"][0]["folder"]["tracks"], one, "{page}");
    assert_eq!(page["files"][0]["written"][0]["language"], "en", "{page}");
    sqlx::raw_sql(
        "INSERT INTO title_editions(title_id,key,label,wanted,is_default,rank)
         SELECT title_id,edition_key,edition_label,true,true,edition_rank FROM copies",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let (status, title) = owner(&fx, "GET", "/api/v1/metadata/titles/movie/4242", None).await;
    assert_eq!(status, StatusCode::OK, "{title}");
    let file = &title["library"]["editions"][0]["files"][0];
    assert_eq!(file["media"]["sidecars"]["tracks"], one, "{title}");
    let shown = file["filePath"].as_str().unwrap();
    assert!(shown.starts_with("/data/films/"), "{shown}");

    // One file of two episodes: both name what is beside it.
    library(&fx, "tv", "show", "TV", true).await;
    let path = fx.shows.join("TV/Fixture Show/Season 01/S01E02E03.mkv");
    video(&path);
    std::fs::write(beside(&path.display().to_string()), srt("Two")).unwrap();
    sqlx::raw_sql(
        "INSERT INTO libraries(id,name,kind,integration,section_key,machine_id)
         VALUES('s2','Series','show','plex','tv','m1');
         INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year)
         VALUES('show:4343','show',4343,'Fixture Show','fixture show',2001);",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
            season_number,episode_numbers,relative_path,release_name,name_source,size_bytes,
            parsed,held)
         SELECT id,'s2','plex',id,1,1,'{2,3}',$1,'Fixture.Show.S01E02E03-GRP','scene',$2,'{}','{}'
         FROM titles
         WHERE tmdb_id=4343",
    )
    .bind(path.display().to_string())
    .bind(i64::try_from(std::fs::metadata(&path).unwrap().len()).unwrap())
    .execute(fx.pool())
    .await
    .unwrap();
    served_elsewhere(&fx, "tv", &fx.shows.join("TV")).await;
    let season = "/api/v1/metadata/shows/4343/seasons/1";
    let (status, season) = owner(&fx, "GET", season, None).await;
    assert_eq!(status, StatusCode::OK, "{season}");
    let episodes = season["episodes"].as_array().unwrap().iter();
    let held: Vec<&Value> = episodes.filter(|e| e["file"].is_object()).collect();
    assert_eq!(held.len(), 2, "{season}");
    for episode in held {
        let tracks = &episode["file"]["media"]["sidecars"]["tracks"];
        assert_eq!(*tracks, one, "{season}");
    }
    fx.db.drop_db().await;
}

/// The library's day and the provider's allowance hold across passes and a new start.
#[tokio::test]
async fn the_days_limit_and_the_allowance_hold_the_search_back() {
    let Some((fx, _top, _worker)) = setup("subsearch_limits").await else {
        return;
    };
    for tmdb in [501, 502, 503, 504] {
        let release = format!("Film.{tmdb}.1999.BluRay-GRP");
        movie(&fx, tmdb, &release).await;
        offers(&fx, tmdb, &[(tmdb, &release)]);
        brings(&fx, tmdb, &srt("Text"), 5);
    }
    plan(&fx, "on", 2).await;
    assert_eq!(pass_once(&fx).await.asked, 2);
    // Not made yet, they count already.
    assert_eq!(pass_once(&fx).await.asked, 0);
    let row = library_row(&fx).await;
    assert_eq!(row["problem"], "Daily limit reached", "{row}");
    assert!(deliver(&fx).await.iter().all(|a| a.0 == "confirmed"));
    assert_eq!(pass_once(&fx).await.asked, 0);
    assert_eq!(asked(&fx, DOWNLOAD), 2);
    // A day later the account has none left.
    days_pass(&fx, 1).await;
    sqlx::query("UPDATE subtitle_provider SET remaining=0,resets_at=now()+interval '3 hours'")
        .execute(fx.pool())
        .await
        .unwrap();
    let searches = asked(&fx, "/subtitles?");
    assert_eq!(pass_once(&fx).await.searched, 0);
    let row = library_row(&fx).await;
    assert_eq!(row["problem"], "No downloads left today", "{row}");
    assert_eq!(asked(&fx, "/subtitles?"), searches);
    days_pass(&fx, 1).await;
    assert_eq!(pass_once(&fx).await.asked, 2);
    fx.db.drop_db().await;
}

/// What comes and is no subtitle is not written and not taken again. A video that changed since is
/// not downloaded for.
#[tokio::test]
async fn what_does_not_fit_is_not_written() {
    let Some((fx, _top, _worker)) = setup("subsearch_unfit").await else {
        return;
    };
    let path = movie(&fx, 501, GROUP).await;
    offers(
        &fx,
        501,
        &[(11, "Fixture.Film.1999.720p.BluRay"), (12, GROUP)],
    );
    brings(&fx, 12, "<html>Try later</html>", 9);
    brings(&fx, 11, &srt("Next"), 8);
    plan(&fx, "on", 20).await;
    assert_eq!(pass_once(&fx).await.asked, 1);
    let acts = deliver(&fx).await;
    assert_eq!(acts[0].0, "failed");
    assert_eq!(acts[0].1.as_deref(), Some("Not a text subtitle"));
    let missing = results(&fx, "error").await;
    assert_eq!(missing[0]["reason"], "Not a text subtitle", "{missing:?}");
    days_pass(&fx, 1).await;
    assert_eq!(pass_once(&fx).await.asked, 1);
    // Its file is another one before the download goes out.
    grow(std::path::Path::new(&path), 7);
    let acts = deliver(&fx).await;
    assert_eq!(acts[1].1.as_deref(), Some("The video changed or is gone"));
    assert_eq!(asked(&fx, DOWNLOAD), 1);
    finish(&fx).await;
    assert!(!std::path::Path::new(&beside(&path)).exists());
    // The switch turned off: nothing is asked for, with the reason.
    allow(&fx, false).await;
    days_pass(&fx, 1).await;
    assert_eq!(pass_once(&fx).await.searched, 0);
    assert_eq!(library_row(&fx).await["problem"], "Downloads are off");
    fx.db.drop_db().await;
}

/// A refused account ends the pass and is not asked again within the hour, whatever starts.
#[tokio::test]
async fn a_refused_account_is_left_alone_for_an_hour() {
    let Some((fx, _top, _worker)) = setup("subsearch_refused").await else {
        return;
    };
    movie(&fx, 501, GROUP).await;
    offers(&fx, 501, &[(12, GROUP)]);
    fx.recorded.answer(Method::Post, LOGIN, 401, "");
    // Its last download of the day is not lost with it.
    sqlx::query(
        "INSERT INTO subtitle_provider(id,remaining,resets_at,read_at)
         VALUES('opensubtitles',1,now()+interval '3 hours',now())",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    plan(&fx, "on", 20).await;
    assert_eq!(pass_once(&fx).await.asked, 1);
    let acts = deliver(&fx).await;
    assert_eq!(acts[0].0, "failed");
    let row = library_row(&fx).await;
    assert_eq!(row["counts"]["downloads"], 0, "{row}");
    let (_, now) = owner(&fx, "GET", SCHEDULES, None).await;
    assert_eq!(now["provider"]["remaining"], 1, "{now}");
    sqlx::query("UPDATE subtitle_wants SET next_at=now()")
        .execute(fx.pool())
        .await
        .unwrap();
    let before = asked(&fx, "opensubtitles");
    assert_eq!(pass_once(&fx).await.searched, 0);
    assert_eq!(asked(&fx, "opensubtitles"), before);
    let row = library_row(&fx).await;
    assert_eq!(
        row["problem"], "OpenSubtitles.com refused the account",
        "{row}"
    );
    fx.db.drop_db().await;
}

/// An episode's file is searched for by its season and number and takes no other episode's. A file of
/// several is said to be one, and not searched for.
#[tokio::test]
async fn an_episode_takes_its_own_subtitle() {
    let Some((fx, _top, _worker)) = setup("subsearch_episode").await else {
        return;
    };
    library(&fx, "tv", "show", "TV", true).await;
    sqlx::raw_sql(
        "INSERT INTO libraries(id,name,kind,integration,section_key,machine_id)
         VALUES('s2','Series','show','plex','tv','m1');
         INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year)
         VALUES('show:700','show',700,'Fixture Show','fixture show',1999);",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let mut paths = Vec::new();
    for (n, name, episodes) in [
        (1, "Fixture.Show.S01E02.1080p.WEB-DL.x264-GRP", vec![2]),
        (
            2,
            "Fixture.Show.S01E03E04.1080p.WEB-DL.x264-GRP",
            vec![3, 4],
        ),
    ] {
        let path = fx
            .shows
            .join(format!("TV/Fixture Show/Season 01/{name}.mkv"));
        video(&path);
        let bytes = i64::try_from(grow(&path, n).len()).unwrap();
        let path = path.display().to_string();
        sqlx::query(
            "INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
                season_number,episode_numbers,relative_path,release_name,name_source,size_bytes,
                parsed,held)
             SELECT id,'s2','plex',id,$1,1,$2,$3,$4,'scene',$5,'{}','{}' FROM titles
             WHERE tmdb_id=700",
        )
        .bind(i64::try_from(n).unwrap())
        .bind(&episodes)
        .bind(&path)
        .bind(name)
        .bind(bytes)
        .execute(fx.pool())
        .await
        .unwrap();
        paths.push(path);
    }
    let entry = |file: i64, episode: i32| {
        json!({"id": file.to_string(), "type": "subtitle", "attributes": {
            "language": "en", "release": "Fixture.Show.S01E02.1080p.WEB-DL.x264-GRP",
            "download_count": 10, "hearing_impaired": false, "foreign_parts_only": false,
            "fps": 25.0, "from_trusted": true, "ai_translated": false,
            "machine_translated": false, "moviehash_match": false,
            "feature_details": {"feature_type": "Episode", "tmdb_id": 9000 + episode,
                "parent_tmdb_id": 700, "season_number": 1, "episode_number": episode},
            "files": [{"file_id": file, "cd_number": 1, "file_name": "e.srt"}]}})
    };
    fx.recorded.answer(
        Method::Get,
        "parent_tmdb_id=700",
        200,
        &json!({"total_pages": 1, "data": [entry(21, 5), entry(22, 2)]}).to_string(),
    );
    brings(&fx, 22, &srt("Second"), 9);
    plan_of(&fx, "tv", "on", &["en"], 20).await;
    let passed = pass_once(&fx).await;
    assert_eq!((passed.read, passed.searched, passed.asked), (2, 1, 1));
    let search = fx.recorded.calls_sent();
    let search = search
        .iter()
        .find(|c| c.url.contains("/subtitles?"))
        .unwrap();
    assert!(
        search.url.contains("episode_number=2") && search.url.contains("season_number=1"),
        "{}",
        search.url
    );
    assert_eq!(deliver(&fx).await, [("confirmed".to_string(), None)]);
    finish(&fx).await;
    let written = std::fs::read_to_string(beside(&paths[0])).unwrap();
    assert_eq!(written, srt("Second"));
    let several = results_of(&fx, "tv", "unclear").await;
    assert_eq!(several.len(), 1, "{several:?}");
    assert_eq!(several[0]["episodes"], json!([3, 4]));
    assert_eq!(several[0]["reason"], "Several episodes in one file");
    let copy: i64 = sqlx::query_scalar("SELECT id FROM copies WHERE engine_file_id=2")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    let by_hand = json!({"library": "tv", "copy": copy.to_string(), "language": "en",
        "form": "full"});
    let path = "/api/v1/acquire/subtitles/search";
    let (status, answer) = owner(&fx, "POST", path, Some(by_hand)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["title"], "Several episodes in one file", "{answer}");
    fx.db.drop_db().await;
}

/// Another language is worked out from what was read before. While the workspace waits after a
/// restore nothing is searched, and an archived library is left alone.
#[tokio::test]
async fn changed_settings_count_at_once_and_a_restore_holds_the_search() {
    let Some((fx, _top, _worker)) = setup("subsearch_changed").await else {
        return;
    };
    let held = movie(&fx, 501, GROUP).await;
    std::fs::write(beside(&held), srt("There")).unwrap();
    offers(&fx, 501, &[(12, GROUP)]);
    plan(&fx, "trial", 20).await;
    let first = pass_once(&fx).await;
    assert_eq!((first.read, first.searched), (1, 0));
    assert_eq!(library_row(&fx).await["counts"]["missing"], 0);

    plan_of(&fx, "films", "trial", &["en", "fr"], 20).await;
    super::restore_hold::held_by_restore(fx.pool(), &fx.st.journal).await;
    assert_eq!(pass_once(&fx).await, Passed::default());
    assert_eq!(asked(&fx, "opensubtitles"), 0);
    sqlx::query("DELETE FROM workspace_holds")
        .execute(fx.pool())
        .await
        .unwrap();
    let second = pass_once(&fx).await;
    assert_eq!((second.read, second.searched), (0, 1));
    let missing = results(&fx, "missing").await;
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert_eq!(missing[0]["language"], "fr", "{missing:?}");
    assert_eq!(missing[0]["reason"], "None offered", "{missing:?}");

    // Two tabs: the later one read the settings before the first saved.
    let stale = json!({"revision": 1, "mode": "on", "wanted": [], "embedded": "any", "least": 72,
        "machine": false, "dailyLimit": 20, "timing": true, "whisper": "off", "ai": false,
        "upgradeDays": 7});
    let path = format!("{SCHEDULES}/films");
    let (status, answer) = owner(&fx, "PUT", &path, Some(stale.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let mut stale = stale;
    stale["wanted"] = json!([{"language": "en", "form": "full"}]);
    let (status, answer) = owner(&fx, "PUT", &path, Some(stale)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(library_row(&fx).await["mode"], "trial");

    days_pass(&fx, 8).await;
    sqlx::query("UPDATE defined_libraries SET archived=true,revision=revision+1 WHERE id='films'")
        .execute(fx.pool())
        .await
        .unwrap();
    assert_eq!(pass_once(&fx).await, Passed::default());
    fx.db.drop_db().await;
}

/// The owner looks for one by hand and takes any whole one of the right title. A key does not, and
/// a video of another library is not found.
#[tokio::test]
async fn the_owner_chooses_one_by_hand() {
    let Some((fx, _top, _worker)) = setup("subsearch_hand").await else {
        return;
    };
    let path = movie(&fx, 501, GROUP).await;
    offers(&fx, 501, &[(11, "Fixture.Film.1999.WEBRip"), (12, GROUP)]);
    brings(&fx, 11, &srt("Mine"), 9);
    let copy: i64 = sqlx::query_scalar("SELECT id FROM copies")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    let search = "/api/v1/acquire/subtitles/search";
    let take = "/api/v1/acquire/subtitles/take";
    let ask = json!({"library": "films", "copy": copy.to_string(), "language": "en",
        "form": "full"});
    let (status, found) = owner(&fx, "POST", search, Some(ask.clone())).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let files: Vec<&Value> = found["offers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| &o["file"])
        .collect();
    assert_eq!(files, ["12", "11"], "{found}");
    assert_eq!(found["offers"][0]["why"], Value::Null, "{found}");
    assert_eq!(found["offers"][1]["why"], "Score below 72", "{found}");
    assert_eq!(found["offers"][1]["takeable"], true, "{found}");
    assert!(!found.to_string().contains(&fx.movies.display().to_string()));
    let chosen = json!({"library": "films", "video": found["video"], "language": "en",
        "form": "full", "file": "11"});
    for (body, expected) in [
        (
            json!({"library": "other", "video": found["video"], "language": "en", "form": "full",
            "file": "11"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"library": "films", "video": found["video"], "language": "en", "form": "full",
            "file": "99"}),
            StatusCode::CONFLICT,
        ),
        (
            json!({"library": "films", "video": found["video"], "language": "english",
            "form": "full", "file": "11"}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, answer) = owner(&fx, "POST", take, Some(body)).await;
        assert_eq!(status, expected, "{answer}");
    }
    let (key, _) = granted(&fx.st, "Everything", vec![Grant::whole(Area::Acquire)]).await;
    let app = routes::router(fx.st.clone());
    for (method, path, body) in [
        ("POST", search, Some(ask.to_string())),
        ("POST", take, Some(chosen.to_string())),
        ("GET", SCHEDULES, None),
    ] {
        let headers = [("authorization", key.as_str())];
        let (status, _, _) = call(&app, method, path, &headers, body.as_deref()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    allow(&fx, false).await;
    let (status, _) = owner(&fx, "POST", take, Some(chosen.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    allow(&fx, true).await;
    let (status, answer) = owner(&fx, "POST", take, Some(chosen.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let (status, _) = owner(&fx, "POST", take, Some(chosen)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(deliver(&fx).await, [("confirmed".to_string(), None)]);
    finish(&fx).await;
    assert_eq!(std::fs::read_to_string(beside(&path)).unwrap(), srt("Mine"));
    fx.db.drop_db().await;
}

// The sound ----------------------------------------------------------------------------------------

/// When somebody speaks in a made-up video of so many seconds: words and pauses of uneven length.
fn speech(seconds: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let (mut at, mut seed) = (4.0, 7_u64);
    let mut next = |least: f64, most: f64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        least + (seed >> 40) as f64 / (1 << 24) as f64 * (most - least)
    };
    while at < seconds - 8.0 {
        let long = next(0.8, 3.0);
        out.push((at, at + long));
        at += long + next(0.4, 5.0);
    }
    out
}

/// A video whose sound is a voice at those times, and near silence between them.
fn sounded(path: &Path, seconds: f64, said: &[(f64, f64)]) {
    const RATE: f64 = 8000.0;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut samples = vec![0_i16; (seconds * RATE) as usize];
    let mut seed = 1_u32;
    for (from, to) in said {
        for sample in &mut samples[(from * RATE) as usize..(to * RATE) as usize] {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *sample = ((seed >> 16) as i16) / 6;
        }
    }
    let raw = path.with_extension("raw");
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    std::fs::write(&raw, bytes).unwrap();
    let made = std::process::Command::new(FFMPEG)
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i"])
        .arg(format!("color=size=64x64:rate=5:duration={seconds}"))
        .args(["-f", "s16le", "-ar", "8000", "-ac", "1", "-i"])
        .arg(&raw)
        .args(["-map", "0:v", "-map", "1:a", "-c:v", "ffv1"])
        .args(["-c:a", "flac", "-metadata:s:a:0", "language=eng"])
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::remove_file(raw).unwrap();
}

/// A line for each time, moved by so many seconds.
fn lines(said: &[(f64, f64)], shift: impl Fn(f64) -> f64) -> String {
    let time = |s: f64| {
        let ms = (s * 1000.0).round() as u64;
        let (h, m, s) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60);
        format!("{h:02}:{m:02}:{s:02},{:03}", ms % 1000)
    };
    said.iter()
        .enumerate()
        .map(|(n, (from, to))| {
            let by = shift(*from);
            format!(
                "{}\n{} --> {}\nLine {n}\n\n",
                n + 1,
                time(from + by),
                time(to + by)
            )
        })
        .collect()
}

/// When the first line of a written subtitle comes.
fn first_line(path: &str) -> f64 {
    let text = std::fs::read_to_string(path).unwrap();
    singularr_core::timing::spoken(&text)[0].from
}

/// A subtitle that comes late is moved to where it belongs. One for another cut is not written, not
/// taken again, and the next best is asked for at once. Chosen by hand it is written, and said so.
#[tokio::test]
async fn a_subtitle_is_timed_by_the_sound_of_its_video() {
    let Some((fx, _top, _worker)) = setup("subsearch_timing").await else {
        return;
    };
    let said = speech(600.0);
    let path = movie_of(&fx, 501, GROUP, |p| sounded(p, 600.0, &said)).await;
    offers(
        &fx,
        501,
        &[(11, "Fixture.Film.1999.1080p.BluRay"), (12, GROUP)],
    );
    // The best offer lacks twelve seconds in the middle, the next one is three seconds late.
    let cut = lines(&said, |at| if at > 300.0 { 12.0 } else { 0.0 });
    brings(&fx, 12, &cut, 9);
    brings(&fx, 11, &lines(&said, |_| 3.0), 8);
    plan(&fx, "on", 20).await;
    assert_eq!(pass_once(&fx).await.asked, 1);
    assert_eq!(deliver(&fx).await, [("confirmed".to_string(), None)]);
    let missing = results(&fx, "error").await;
    assert_eq!(missing[0]["reason"], "For another cut", "{missing:?}");
    finish(&fx).await;
    let written = beside(&path);
    assert!(!Path::new(&written).exists());

    assert_eq!(pass_once(&fx).await.asked, 1);
    // While it waits for its timing it is not asked for again.
    let outbox = fx.st.outbox();
    let act: i64 = sqlx::query_scalar(
        "SELECT id FROM acts WHERE state='pending' AND action LIKE '%subtitles'",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    outbox.send(act).await.unwrap();
    assert_eq!(results(&fx, "missing").await[0]["open"], "timing");
    days_pass(&fx, 1).await;
    assert_eq!(pass_once(&fx).await.asked, 0);
    work_all(&fx).await;
    finish(&fx).await;
    assert!(
        (first_line(&written) - said[0].0).abs() < 0.15,
        "{}",
        first_line(&written)
    );
    let taken = results(&fx, "taken").await;
    assert_eq!(taken[0]["timing"], "moved", "{taken:?}");
    assert_eq!(taken[0]["timingNote"], "Moved 3.0 s earlier", "{taken:?}");
    assert_eq!(library_row(&fx).await["counts"]["moved"], 1);

    // The owner takes the first one all the same: nothing is held back, and it stays.
    let chosen = json!({"library": "films", "video": taken[0]["video"], "language": "en",
        "form": "full", "file": "12"});
    let (status, answer) = owner(&fx, "POST", "/api/v1/acquire/subtitles/take", Some(chosen)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    deliver(&fx).await;
    finish(&fx).await;
    let taken = results(&fx, "taken").await;
    assert_eq!(taken[0]["timing"], "other_cut", "{taken:?}");
    assert_eq!(taken[0]["better"], false, "{taken:?}");
    assert_eq!(std::fs::read_to_string(&written).unwrap(), cut);
    fx.db.drop_db().await;
}

/// The Whisper service of these tests: it hears English, and writes one line for each stretch.
fn whisper(fx: &Fx) {
    let about = json!({"paths": {"/asr": {"post": {}}, "/detect-language": {"post": {}}}});
    fx.recorded
        .answer(Method::Get, "/openapi.json", 200, &about.to_string());
    let english = json!({"language_code": "en", "detected_language": "english"});
    fx.recorded
        .answer(Method::Post, "/detect-language", 200, &english.to_string());
}

async fn with_whisper(fx: &Fx, mode: &str) {
    let (status, detail) = owner(
        fx,
        "PATCH",
        "/api/v1/integrations/whisper",
        Some(json!({"actions": {"make-subtitles": "act"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let body = json!({"revision": library_row(fx).await["revision"], "mode": "on",
        "wanted": [{"language": "en", "form": "full"}], "embedded": "any", "least": 72,
        "machine": false, "dailyLimit": 20, "timing": true, "whisper": mode, "ai": false,
        "upgradeDays": 7});
    save(fx, "films", body).await;
}

/// What the owner allowed on a service that is no source of titles stands after a restart, and goes
/// when the service does.
#[tokio::test]
async fn a_restart_keeps_what_the_owner_allowed_on_the_subtitle_services() {
    use singularr::api::state::prune_unconfigured;
    const ALLOWED: [(&str, &str); 4] = [
        ("placement", "write-subtitles"),
        ("opensubtitles", "download-subtitles"),
        ("whisper", "make-subtitles"),
        ("ai", "translate-subtitles"),
    ];
    let env = [
        &ACCOUNT[..],
        &[("QBIT_URL", "http://downloads.example:8080")],
    ]
    .concat();
    let Some((fx, _top, _worker)) = setup_with("subtitles_restart", &env).await else {
        return;
    };
    for (id, action) in &ALLOWED[2..] {
        let path = format!("/api/v1/integrations/{id}");
        let body = json!({"actions": {*action: "act"}});
        let (status, detail) = owner(&fx, "PATCH", &path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
    }
    let config = &fx.st.config;
    assert!(!config.integrations.is_empty());
    let stand = || async {
        let book = deps_of(&fx.st).access;
        book.load(fx.pool()).await.unwrap();
        ALLOWED.map(|(id, action)| book.allows(id, action))
    };
    assert_eq!(stand().await, [true; 4]);
    let kept = prune_unconfigured(fx.pool(), &fx.st.journal, config)
        .await
        .unwrap();
    assert_eq!(kept.access, 0, "{kept:?}");
    assert_eq!(stand().await, [true; 4]);

    // Without Whisper its permission goes, and Whisper does not find it when it comes back.
    let mut without = config.clone();
    without.whisper = None;
    let removed = prune_unconfigured(fx.pool(), &fx.st.journal, &without)
        .await
        .unwrap();
    assert_eq!(removed.access, 1, "{removed:?}");
    assert_eq!(stand().await, [true, true, false, true]);
    fx.db.drop_db().await;
}

async fn made(fx: &Fx) -> Vec<(String, Option<String>)> {
    sqlx::query_as("SELECT state,error FROM acts WHERE integration='whisper' ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

async fn send_making(fx: &Fx) {
    let id: i64 =
        sqlx::query_scalar("SELECT id FROM acts WHERE integration='whisper' AND state='pending'")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    fx.st.outbox().send(id).await.unwrap();
}

/// What nobody offers after two searches is written down from the sound, part by part. A part that
/// failed is asked for again and none that is done. It counts for the day, and gives way to one from
/// the provider later.
#[tokio::test]
async fn what_nobody_offers_is_made_from_the_sound() {
    let Some((fx, _top, _worker)) = setup("subsearch_whisper").await else {
        return;
    };
    let said = speech(1200.0);
    let path = movie_of(&fx, 501, GROUP, |p| sounded(p, 1200.0, &said)).await;
    offers(&fx, 501, &[]);
    whisper(&fx);
    with_whisper(&fx, "transcribe").await;
    let first = pass_once(&fx).await;
    assert_eq!((first.searched, first.made), (1, 0));
    days_pass(&fx, 1).await;
    let second = pass_once(&fx).await;
    assert_eq!((second.searched, second.made), (1, 1));
    assert_eq!(pass_once(&fx).await.made, 0);
    send_making(&fx).await;
    assert_eq!(made(&fx).await[0].0, "sent");

    let line = |n: usize, text: &str| {
        let (from, to) = said[n];
        format!("1\n00:00:{from:06.3} --> 00:00:{to:06.3}\n{text}\n").replace('.', ",")
    };
    let mut last = work::Last::default();
    fx.recorded
        .answer_once(Method::Post, "/asr", 200, &line(0, "The first part"), &[]);
    assert!(work::step(&fx.st, &mut last).await.unwrap());
    let row = &results(&fx, "missing").await[0];
    assert_eq!(
        (&row["open"], &row["part"], &row["parts"]),
        (&json!("making"), &json!(1), &json!(2)),
        "{row}"
    );
    // The service is gone for a while.
    fx.recorded.answer(Method::Post, "/asr", 500, "");
    assert!(work::step(&fx.st, &mut last).await.unwrap());
    assert!(!work::step(&fx.st, &mut last).await.unwrap());
    fx.recorded
        .answer(Method::Post, "/asr", 200, &line(0, "The second part"));
    sqlx::query("UPDATE subtitle_work SET next_at=now()")
        .execute(fx.pool())
        .await
        .unwrap();
    // As after a new start: nothing is known of the sound.
    work_all(&fx).await;
    assert_eq!(asked(&fx, "/asr"), 3);
    assert_eq!(made(&fx).await, [("confirmed".to_string(), None)]);
    finish(&fx).await;
    let written = std::fs::read_to_string(beside(&path)).unwrap();
    let at = written.find("The first part").unwrap();
    assert!(written[at..].contains("The second part"), "{written}");
    let taken = results(&fx, "taken").await;
    assert_eq!(taken[0]["source"], "whisper", "{taken:?}");
    assert_eq!(taken[0]["better"], true, "{taken:?}");
    let counts = &library_row(&fx).await["counts"];
    assert_eq!(
        (&counts["made"], &counts["downloads"]),
        (&json!(1), &json!(1)),
        "{counts}"
    );
    let sent = fx.recorded.calls_sent();
    let first = sent.iter().find(|c| c.url.contains("/asr")).unwrap();
    assert!(
        first.url.contains("task=transcribe") && first.url.contains("language=en"),
        "{}",
        first.url
    );

    // The provider has one the next day.
    offers(&fx, 501, &[(12, GROUP)]);
    brings(&fx, 12, &lines(&said, |_| 0.0), 9);
    days_pass(&fx, 1).await;
    assert_eq!(pass_once(&fx).await.asked, 1);
    deliver(&fx).await;
    finish(&fx).await;
    let taken = results(&fx, "taken").await;
    assert_eq!(taken[0]["source"], "opensubtitles", "{taken:?}");
    assert_eq!(taken[0]["timing"], "right", "{taken:?}");
    let written = std::fs::read_to_string(beside(&path)).unwrap();
    assert!(!written.contains("The first part"));
    // It is a good one: nothing better is looked for.
    let searches = asked(&fx, "/subtitles?");
    days_pass(&fx, 1).await;
    pass_once(&fx).await;
    assert_eq!(asked(&fx, "/subtitles?"), searches);
    fx.db.drop_db().await;
}

/// A film in another language is not made into the wanted one, unless it may be translated. Without a
/// provider the service is asked at once. A service with OpenAI's interface is called its way.
#[tokio::test]
async fn another_language_is_translated_only_when_allowed() {
    let env = [
        ("SINGULARR_WHISPER_URL", "http://whisper.test:9000/v1"),
        ("SINGULARR_WHISPER_API_KEY", "the-whisper-key"),
        ("SINGULARR_WHISPER_MODEL", "large-v3"),
    ];
    let Some((fx, _top, _worker)) = setup_with("subsearch_translate", &env).await else {
        return;
    };
    let said = speech(300.0);
    let path = movie_of(&fx, 501, GROUP, |p| sounded(p, 300.0, &said)).await;
    fx.recorded
        .answer(Method::Get, "/openapi.json", 404, "Not Found");
    fx.recorded.answer(
        Method::Post,
        "/v1/audio/transcriptions",
        200,
        &json!({"language": "german", "text": "Ja"}).to_string(),
    );
    fx.recorded.answer(
        Method::Post,
        "/v1/audio/translations",
        200,
        &lines(&said[..5], |_| 0.0),
    );
    with_whisper(&fx, "transcribe").await;
    assert_eq!(pass_once(&fx).await.made, 1);
    send_making(&fx).await;
    work_all(&fx).await;
    let acts = made(&fx).await;
    assert_eq!(
        acts[0],
        ("failed".to_string(), Some("Spoken in German".to_string()))
    );
    assert_eq!(asked(&fx, "/translations"), 0);
    days_pass(&fx, 1).await;
    assert_eq!(pass_once(&fx).await.made, 0);

    with_whisper(&fx, "translate").await;
    assert_eq!(pass_once(&fx).await.made, 1);
    send_making(&fx).await;
    work_all(&fx).await;
    assert_eq!(made(&fx).await[1].0, "confirmed");
    finish(&fx).await;
    let written = std::fs::read_to_string(beside(&path)).unwrap();
    assert!(written.contains("Line 4"), "{written}");
    let sent = fx.recorded.calls_sent();
    let call = sent
        .iter()
        .find(|c| c.url.ends_with("/translations"))
        .unwrap();
    assert_eq!(call.url, "http://whisper.test:9000/v1/audio/translations");
    assert!(
        call.headers
            .iter()
            .any(|(name, value)| name == "Authorization" && value == "Bearer the-whisper-key")
    );
    fx.db.drop_db().await;
}

/// The owner has one made by hand. Not in a language nobody speaks in the video, not by a key, and
/// not while the action is off.
#[tokio::test]
async fn the_owner_has_one_made_by_hand() {
    let Some((fx, _top, _worker)) = setup("subsearch_make").await else {
        return;
    };
    let said = speech(300.0);
    let path = movie_of(&fx, 501, GROUP, |p| sounded(p, 300.0, &said)).await;
    whisper(&fx);
    fx.recorded
        .answer(Method::Post, "/asr", 200, &lines(&said[..5], |_| 0.0));
    offers(&fx, 501, &[]);
    plan(&fx, "trial", 20).await;
    pass_once(&fx).await;
    let copy: i64 = sqlx::query_scalar("SELECT id FROM copies")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    let make = "/api/v1/acquire/subtitles/make";
    let ask = |language: &str, form: &str| json!({"library": "films", "copy": copy.to_string(), "language": language, "form": form});
    let (status, answer) = owner(&fx, "POST", make, Some(ask("en", "full"))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["title"], "Making subtitles is off", "{answer}");
    let (status, _) = owner(
        &fx,
        "PATCH",
        "/api/v1/integrations/whisper",
        Some(json!({"actions": {"make-subtitles": "act"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for (body, expected) in [
        (ask("en", "forced"), StatusCode::BAD_REQUEST),
        (ask("fr", "full"), StatusCode::CONFLICT),
    ] {
        let (status, answer) = owner(&fx, "POST", make, Some(body)).await;
        assert_eq!(status, expected, "{answer}");
    }
    let (key, _) = granted(&fx.st, "Everything", vec![Grant::whole(Area::Acquire)]).await;
    let app = routes::router(fx.st.clone());
    let headers = [("authorization", key.as_str())];
    let body = ask("en", "full").to_string();
    let (status, _, _) = call(&app, "POST", make, &headers, Some(&body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, answer) = owner(&fx, "POST", make, Some(ask("en", "full"))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let (status, _) = owner(&fx, "POST", make, Some(ask("en", "full"))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    send_making(&fx).await;
    work_all(&fx).await;
    finish(&fx).await;
    assert!(Path::new(&beside(&path)).exists());
    // Asked for by hand, it counts for no day.
    assert_eq!(library_row(&fx).await["counts"]["downloads"], 0);
    fx.db.drop_db().await;
}

// Translated ---------------------------------------------------------------------------------------

const CHAT: &str = "ai.test:11434/v1/chat/completions";
const TRANSLATE: &str = "/api/v1/acquire/subtitles/translate";

/// What a model says, as the service of these tests sends it.
fn says(text: &str) -> String {
    json!({"choices": [{"index": 0, "message": {"role": "assistant", "content": text}}]})
        .to_string()
}

/// Asked for some lines, the first of which is this one, the model answers with so many.
fn translates(fx: &Fx, first: usize, count: usize) {
    let lines: serde_json::Map<String, Value> = (0..count)
        .map(|n| ((n + 1).to_string(), json!(format!("Zeile {}", first + n))))
        .collect();
    let asked = format!(r#"\"lines\":{{\"1\":\"Line {first}\""#);
    let answer = says(&Value::Object(lines).to_string());
    fx.recorded
        .answer_body(Method::Post, CHAT, &asked, 200, &answer);
}

/// The service has one model and may translate.
async fn with_ai(fx: &Fx) {
    let models = json!({"object": "list", "data": [{"id": "small", "object": "model"}]});
    fx.recorded
        .answer(Method::Get, "/v1/models", 200, &models.to_string());
    let body = json!({"actions": {"translate-subtitles": "act"}});
    let (status, detail) = owner(fx, "PATCH", "/api/v1/integrations/ai", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
}

/// The library wants this language, translated when nobody offers it.
async fn wants_translated(fx: &Fx, language: &str, ai: bool) {
    let body = json!({"revision": library_row(fx).await["revision"], "mode": "on",
        "wanted": [{"language": language, "form": "full"}], "embedded": "any", "least": 72,
        "machine": false, "dailyLimit": 20, "timing": true, "whisper": "off", "ai": ai,
        "upgradeDays": 7});
    save(fx, "films", body).await;
}

async fn translated(fx: &Fx) -> Vec<(String, Option<String>)> {
    sqlx::query_as("SELECT state,error FROM acts WHERE integration='ai' ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

async fn send_translating(fx: &Fx) {
    let id: i64 =
        sqlx::query_scalar("SELECT id FROM acts WHERE integration='ai' AND state='pending'")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    fx.st.outbox().send(id).await.unwrap();
}

/// The wait of the open work is over.
async fn due(fx: &Fx) {
    sqlx::query("UPDATE subtitle_work SET next_at=now()")
        .execute(fx.pool())
        .await
        .unwrap();
}

fn german(path: &str) -> String {
    format!("{}.de.srt", path.strip_suffix(".mkv").unwrap())
}

/// What nobody offers after two searches is translated from the subtitle beside the video, some lines
/// at a time. An answer that lacks a line is not used: fewer are asked for. Lines that are done are
/// not asked for again. A translation is never translated again.
#[tokio::test]
async fn what_nobody_offers_is_translated_from_another_subtitle() {
    let Some((fx, _top, _worker)) = setup("subsearch_ai").await else {
        return;
    };
    let said = speech(300.0);
    let all = said.len();
    assert!((61..=100).contains(&all), "{all}");
    let path = movie(&fx, 501, GROUP).await;
    std::fs::write(beside(&path), lines(&said, |_| 0.0)).unwrap();
    offers(&fx, 501, &[]);
    with_ai(&fx).await;
    wants_translated(&fx, "de", true).await;
    let first = pass_once(&fx).await;
    assert_eq!((first.searched, first.made), (1, 0));
    days_pass(&fx, 1).await;
    let second = pass_once(&fx).await;
    assert_eq!((second.searched, second.made), (1, 1));
    assert_eq!(pass_once(&fx).await.made, 0);
    send_translating(&fx).await;

    let mut last = work::Last::default();
    let parts = all.div_ceil(40);
    assert!(work::step(&fx.st, &mut last).await.unwrap());
    let row = &results(&fx, "missing").await[0];
    assert_eq!(
        (&row["open"], &row["part"], &row["parts"]),
        (&json!("translating"), &json!(0), &json!(parts)),
        "{row}"
    );
    assert_eq!(asked(&fx, CHAT), 0);
    // One line is missing in the first answer.
    let lacking = says(r#"{"1": "Zeile 0", "3": "Zeile 2"}"#);
    fx.recorded
        .answer_once(Method::Post, CHAT, 200, &lacking, &[]);
    translates(&fx, 0, 20);
    translates(&fx, 20, 40);
    translates(&fx, 60, all - 60);
    assert!(work::step(&fx.st, &mut last).await.unwrap());
    assert_eq!(asked(&fx, CHAT), 2);
    let row = &results(&fx, "missing").await[0];
    let left = (all - 20).div_ceil(40);
    assert_eq!(
        (&row["part"], &row["parts"]),
        (&json!(1), &json!(1 + left)),
        "{row}"
    );
    // The service is gone for a while.
    fx.recorded.answer_once(Method::Post, CHAT, 500, "", &[]);
    assert!(work::step(&fx.st, &mut last).await.unwrap());
    assert!(!work::step(&fx.st, &mut last).await.unwrap());
    due(&fx).await;
    work_all(&fx).await;
    assert_eq!(asked(&fx, CHAT), 5);
    assert_eq!(translated(&fx).await, [("confirmed".to_string(), None)]);
    let sent = fx.recorded.calls_sent();
    let next = sent.iter().filter(|c| c.url.contains(CHAT)).nth(3).unwrap();
    let singularr_sdk::http::Body::Json(question) = &next.body else {
        panic!("{:?}", next.body);
    };
    let question: Value = serde_json::from_str(question).unwrap();
    assert_eq!(question["model"], "small");
    let rules = question["messages"][0]["content"].as_str().unwrap();
    assert!(rules.contains("from English to German"), "{rules}");
    let text = question["messages"][1]["content"].as_str().unwrap();
    let text: Value = serde_json::from_str(text).unwrap();
    assert_eq!(text["title"], "Film 501");
    assert_eq!(text["before"][3], json!(["Line 19", "Zeile 19"]), "{text}");
    assert_eq!(text["lines"]["1"], "Line 20", "{text}");

    finish(&fx).await;
    let written = std::fs::read_to_string(german(&path)).unwrap();
    assert_eq!(written, lines(&said, |_| 0.0).replace("Line", "Zeile"));
    let taken = results(&fx, "taken").await;
    assert_eq!(taken[0]["source"], "ai", "{taken:?}");
    assert_eq!(taken[0]["better"], true, "{taken:?}");
    let counts = &library_row(&fx).await["counts"];
    assert_eq!(
        (&counts["translated"], &counts["made"], &counts["downloads"]),
        (&json!(1), &json!(0), &json!(1)),
        "{counts}"
    );
    let from: String = sqlx::query_scalar("SELECT origin FROM library_subtitles")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    assert_eq!(from, "English");

    // Only the translation is left: French is not made of it.
    std::fs::remove_file(beside(&path)).unwrap();
    days_pass(&fx, 8).await;
    wants_translated(&fx, "fr", true).await;
    let mut asked_again = 0;
    for _ in 0..3 {
        asked_again += pass_once(&fx).await.made;
        days_pass(&fx, 3).await;
    }
    assert_eq!(asked_again, 1);
    send_translating(&fx).await;
    work_all(&fx).await;
    let why = Some("No text to translate".to_string());
    assert_eq!(translated(&fx).await[1], ("failed".to_string(), why));
    assert_eq!(asked(&fx, CHAT), 5);
    fx.db.drop_db().await;
}

/// A video whose English text is a track of its own.
fn titled(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let track = path.with_extension("track.srt");
    std::fs::write(&track, text).unwrap();
    let made = std::process::Command::new(FFMPEG)
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i"])
        .arg("color=size=64x64:rate=5:duration=300")
        .arg("-i")
        .arg(&track)
        .args(["-map", "0:v", "-map", "1:s", "-c:v", "ffv1", "-c:s", "srt"])
        .args(["-metadata:s:s:0", "language=eng"])
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::remove_file(track).unwrap();
}

/// Without a provider the service is asked at once. A model that never answers as asked is given up
/// after four tries, and tried again only when the setting is turned on anew. The text may be inside
/// the video.
#[tokio::test]
async fn a_model_that_cannot_translate_is_given_up() {
    let env = [("SINGULARR_AI_URL", "http://ai.test:11434/v1")];
    let Some((fx, _top, _worker)) = setup_with("subsearch_ai_bad", &env).await else {
        return;
    };
    let text = lines(&speech(300.0), |_| 0.0);
    let path = movie_of(&fx, 501, GROUP, |p| titled(p, &text)).await;
    with_ai(&fx).await;
    wants_translated(&fx, "de", false).await;
    assert_eq!(pass_once(&fx).await.made, 0);
    wants_translated(&fx, "de", true).await;
    assert_eq!(pass_once(&fx).await.made, 1);
    send_translating(&fx).await;
    fx.recorded
        .answer(Method::Post, CHAT, 200, &says("I cannot help with that."));
    for tries in 1..=4 {
        work_all(&fx).await;
        // 40 lines, 20, 10 and 5.
        assert_eq!(asked(&fx, CHAT), tries * 4);
        due(&fx).await;
    }
    let why = "The AI service's answer could not be used";
    assert_eq!(
        translated(&fx).await,
        [("failed".to_string(), Some(why.to_string()))]
    );
    assert!(!Path::new(&german(&path)).exists());
    days_pass(&fx, 1).await;
    assert_eq!(pass_once(&fx).await.made, 0);
    wants_translated(&fx, "de", false).await;
    wants_translated(&fx, "de", true).await;
    assert_eq!(pass_once(&fx).await.made, 1);
    fx.db.drop_db().await;
}

/// The owner has one translated by hand. Not without a text in another language, not by a key, and
/// not while the action is off.
#[tokio::test]
async fn the_owner_has_one_translated_by_hand() {
    let Some((fx, _top, _worker)) = setup("subsearch_ai_hand").await else {
        return;
    };
    let said = speech(120.0);
    assert!(said.len() <= 40);
    let bare = movie(&fx, 501, "Second.Film.1999.WEB-DL-GRP").await;
    let path = movie(&fx, 502, GROUP).await;
    std::fs::write(beside(&path), lines(&said, |_| 0.0)).unwrap();
    offers(&fx, 501, &[]);
    offers(&fx, 502, &[]);
    plan(&fx, "trial", 20).await;
    pass_once(&fx).await;
    let copy = |path: String| async {
        let id: i64 = sqlx::query_scalar("SELECT id FROM copies WHERE relative_path=$1")
            .bind(path)
            .fetch_one(fx.pool())
            .await
            .unwrap();
        id.to_string()
    };
    let (bare, held) = (copy(bare).await, copy(path.clone()).await);
    let ask = |copy: &str, language: &str, form: &str| json!({"library": "films", "copy": copy, "language": language, "form": form});
    let (status, answer) = owner(&fx, "POST", TRANSLATE, Some(ask(&held, "de", "full"))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["title"], "Translating subtitles is off", "{answer}");
    with_ai(&fx).await;
    for (body, expected) in [
        (ask(&held, "de", "forced"), StatusCode::BAD_REQUEST),
        // It is there already in this language.
        (ask(&held, "en", "full"), StatusCode::CONFLICT),
        (ask(&bare, "de", "full"), StatusCode::CONFLICT),
    ] {
        let (status, answer) = owner(&fx, "POST", TRANSLATE, Some(body)).await;
        assert_eq!(status, expected, "{answer}");
    }
    let (key, _) = granted(&fx.st, "Everything", vec![Grant::whole(Area::Acquire)]).await;
    let app = routes::router(fx.st.clone());
    let headers = [("authorization", key.as_str())];
    let body = ask(&held, "de", "full").to_string();
    let (status, _, _) = call(&app, "POST", TRANSLATE, &headers, Some(&body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, answer) = owner(&fx, "POST", TRANSLATE, Some(ask(&held, "de", "full"))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let (status, _) = owner(&fx, "POST", TRANSLATE, Some(ask(&held, "de", "full"))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    translates(&fx, 0, said.len());
    send_translating(&fx).await;
    work_all(&fx).await;
    finish(&fx).await;
    assert!(Path::new(&german(&path)).exists());
    // Asked for by hand, it counts for no day.
    assert_eq!(library_row(&fx).await["counts"]["downloads"], 0);
    fx.db.drop_db().await;
}
