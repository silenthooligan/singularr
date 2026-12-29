//! Subtitles a Native library's videos are missing (#662): off without settings, a trial that
//! downloads nothing, on; what is taken, written, refused and counted; one looked for by hand. The
//! provider answers from the test and the placement worker runs as its own process on the test's
//! folders. Nothing here reaches a real service.
use super::native_import::{Fx, OWNER, library, video};
use super::native_place::{grow, with_worker_and};
use super::native_replacements::finish;
use super::{Area, Folder, Grant, Method, StatusCode, call, granted, routes};
use crate::native_place::Worker;
use serde_json::{Value, json};
use singularr::subtitles::pass::{self, Passed};

const SCHEDULES: &str = "/api/v1/acquire/subtitles/schedules";
const LOGIN: &str = "api.opensubtitles.com/api/v1/login";
const DOWNLOAD: &str = "api.opensubtitles.com/api/v1/download";
const GROUP: &str = "Fixture.Film.1999.1080p.BluRay.x264-GRP";
const ACCOUNT: [(&str, &str); 3] = [
    ("SINGULARR_OPENSUBTITLES_API_KEY", "the-key"),
    ("SINGULARR_OPENSUBTITLES_USER", "the-user"),
    ("SINGULARR_OPENSUBTITLES_PASSWORD", "the-password"),
];

/// The Native movie library over its Plex section, the provider signed in, and the switches on.
async fn setup(name: &str) -> Option<(Fx, Folder, Worker)> {
    let (fx, top, worker) = with_worker_and(name, &ACCOUNT).await?;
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
        let path = format!("/api/v1/integrations/{id}");
        let body = json!({"actions": {action: word}});
        let (status, detail) = owner(fx, "PATCH", &path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
    }
}

/// A movie with its video in the library, as its media server lists it. Its path.
async fn movie(fx: &Fx, tmdb: i64, name: &str) -> String {
    let path = fx.movies.join(format!("Films/Film {tmdb}/{name}.mkv"));
    video(&path);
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
        "wanted": wanted, "embedded": "any", "least": 72, "machine": false, "dailyLimit": limit});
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
    sqlx::query_as("SELECT state,error FROM acts WHERE integration='opensubtitles' ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

fn asked(fx: &Fx, part: &str) -> usize {
    let sent = fx.recorded.calls_sent();
    sent.iter().filter(|c| c.url.contains(part)).count()
}

/// The wait after a search, a day's limit and a read go into the past.
async fn days_pass(fx: &Fx, days: i32) {
    for sql in [
        "UPDATE subtitle_wants SET next_at=next_at-make_interval(days=>$1)",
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
    assert!(results(&fx, "missing").await[0]["open"].as_bool().unwrap());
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
        "machine": false, "dailyLimit": 20});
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
