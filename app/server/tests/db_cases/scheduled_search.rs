//! The searches a Native library makes by itself (#648): off without a schedule, a trial that
//! sends nothing, on; the collected releases first, then the live source within the day's limit;
//! what a request asks the live source for. The fixture is the automatic search's: a fake
//! qBittorrent, a fake Prowlarr and a feed. Nothing here reaches a real service.

use super::auto::{Fx, JACKETT, adds, decided, found, grabs, hook, offer, setup, setup_with};
use super::*;
use crate::{ActivePolicy, Arc, Area, BUILTIN, Grant, PolicySource, granted};
use singularr::acquire::inbox;
use singularr::acquire::schedule::{self, Settings};
use singularr::catalog::cuts::Cut;
use singularr::engines::feeds::Sources;
use singularr::workflows::scheduled::{self, Passed};
use singularr_sdk::indexers::IndexerOffer;

const TMDB_TV: &str = "https://api.themoviedb.org/3/tv/1396?";
const SCHEDULES: &str = "/api/v1/acquire/schedules";

/// Monitor a movie, or a whole show.
async fn monitor(pool: &PgPool, library: &str, kind: &str, tmdb: i64, on: bool) {
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
         VALUES($1,$2,$3,$4,'user:owner@example.com')
         ON CONFLICT ON CONSTRAINT native_monitoring_scope
         DO UPDATE SET monitored=excluded.monitored,set_at=clock_timestamp()",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .bind(on)
    .execute(pool)
    .await
    .unwrap();
}

/// The fixture's show with its first season: three episodes, two of them aired.
fn show_record(fx: &Fx) {
    let mut show: Value = serde_json::from_str(&fixture("tmdb_tv_1396.json")).unwrap();
    show["seasons"] = json!([{"season_number": 1, "name": "Season 1", "episode_count": 3, "air_date": "2008-01-20"}]);
    fx.recorded
        .answer(Method::Get, TMDB_TV, 200, &show.to_string());
}

/// The folders of a library without a media server were read once, and hold nothing.
pub(super) async fn folders_read(pool: &PgPool, library: &str) {
    sqlx::query(
        "INSERT INTO libraries (id, name, kind, integration, section_key)
         SELECT id, id, definition->>'kind', 'singularr', id FROM defined_libraries
         WHERE id=$1 AND coalesce(definition->'plexSource','null'::jsonb)='null'::jsonb
         ON CONFLICT DO NOTHING",
    )
    .bind(library)
    .execute(pool)
    .await
    .unwrap();
}

/// Save a library's schedule as the owner's page does, over the revision it is at.
async fn plan(fx: &Fx, library: &str, mode: &str, source: &str, limit: i32) -> Value {
    folders_read(&fx.st.pool, library).await;
    saved_plan(fx, library, mode, source, limit).await
}

async fn saved_plan(fx: &Fx, library: &str, mode: &str, source: &str, limit: i32) -> Value {
    let now = get_ok(&fx.app, SCHEDULES).await;
    let row = now["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["library"] == library)
        .unwrap_or_else(|| panic!("{now}"));
    let body = json!({"revision": row["revision"], "mode": mode, "liveSource": source,
        "dailyLimit": limit, "repeatHours": 72});
    let (status, _, saved) = call(
        &fx.app,
        "PUT",
        &format!("{SCHEDULES}/{library}"),
        &OWNER,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    saved
}

async fn pass_once(fx: &Fx) -> Passed {
    scheduled::pass(&fx.st).await.unwrap()
}

/// The results the owner reads: each scope's episode, outcome, reason and release.
async fn results(fx: &Fx, library: &str) -> Vec<(Option<i64>, String, String, Option<String>)> {
    let page = get_ok(&fx.app, &format!("{SCHEDULES}/{library}/results")).await;
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["episode"].as_i64(),
                r["outcome"].as_str().unwrap().to_string(),
                r["reason"].as_str().unwrap_or_default().to_string(),
                r["release"].as_str().map(str::to_string),
            )
        })
        .collect()
}

/// Choose the editions of a movie a library wants, as the owner's title page does. None: any.
async fn editions(app: &axum::Router, library: &str, tmdb: i64, names: &[&str]) -> Value {
    let body = json!({"library": library, "editions": names});
    let path = format!("/api/v1/titles/movie-{tmdb}/monitoring/editions");
    let (status, _, answer) = call(app, "PUT", &path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

/// What is still wanted of a library's movies, by edition: its outcome, its release, an upgrade.
async fn by_edition(fx: &Fx, library: &str) -> Vec<(String, String, String, bool)> {
    let page = get_ok(&fx.app, &format!("{SCHEDULES}/{library}/results")).await;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let mut rows: Vec<_> = page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["wanted"] == true)
        .map(|r| {
            (
                text(&r["edition"]),
                text(&r["outcome"]),
                text(&r["release"]),
                r["upgrade"] == true,
            )
        })
        .collect();
    rows.sort();
    rows
}

/// The live searches Prowlarr was sent.
fn asked_live(fx: &Fx) -> usize {
    fx.recorded
        .calls_sent()
        .iter()
        .filter(|c| c.url.contains("/api/v1/search?"))
        .count()
}

/// Move the live searches made so far, and when each title was asked for, into the past.
async fn hours_pass(pool: &PgPool, hours: i32) {
    for sql in [
        "UPDATE native_live_searches SET asked_at=asked_at-make_interval(hours=>$1)",
        "UPDATE native_search_checks SET live_at=live_at-make_interval(hours=>$1),
                checked_at=checked_at-make_interval(hours=>$1),
                hold_until=hold_until-make_interval(hours=>$1)",
    ] {
        sqlx::query(sql).bind(hours).execute(pool).await.unwrap();
    }
}

/// Nothing is searched for a library without a schedule, turned off, archived, or while the
/// workspace waits after a restore.
#[tokio::test]
async fn nothing_is_searched_until_the_owner_turns_it_on() {
    let Some(fx) = setup("scheduled_off").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    assert_eq!(pass_once(&fx).await, Passed::default());
    let saved = plan(&fx, "films", "off", "prowlarr", 50).await;
    assert_eq!(saved["revision"], 1, "{saved}");
    assert_eq!(pass_once(&fx).await, Passed::default());

    plan(&fx, "films", "on", "prowlarr", 50).await;
    super::super::restore_hold::held_by_restore(pool, &fx.journal).await;
    assert_eq!(pass_once(&fx).await, Passed::default());
    sqlx::query("DELETE FROM workspace_holds")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE defined_libraries SET archived=true,revision=revision+1 WHERE id='films'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(pass_once(&fx).await, Passed::default());
    assert_eq!((grabs(pool).await, asked_live(&fx)), (0, 0));
    assert!(decided(pool).await.is_empty());

    // Active again, it searches: the checks above held it, not a missing title.
    sqlx::query("UPDATE defined_libraries SET archived=false,revision=revision+1 WHERE id='films'")
        .execute(pool)
        .await
        .unwrap();
    let running = acts_runtime(&fx.st);
    assert_eq!(pass_once(&fx).await.taken, 1);
    running.stop().await;
    assert_eq!(grabs(pool).await, 1);
    fx.t.drop_db().await;
}

/// A new library whose folders were not read yet would miss everything that lies there: nothing of it
/// is searched or tried, and its schedule says why, until they were.
#[tokio::test]
async fn a_library_is_searched_only_once_its_folders_were_read() {
    let Some(fx) = setup("scheduled_unread_library").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    for mode in ["trial", "on"] {
        saved_plan(&fx, "films", mode, "prowlarr", 50).await;
        assert_eq!(pass_once(&fx).await, Passed::default(), "{mode}");
        let all = get_ok(&fx.app, SCHEDULES).await;
        let mut libraries = all["libraries"].as_array().unwrap().iter();
        let films = libraries.find(|l| l["library"] == "films").unwrap();
        assert_eq!(films["problem"], scheduled::UNREAD_LIBRARY, "{films}");
    }
    assert!(results(&fx, "films").await.is_empty());
    assert_eq!((grabs(pool).await, asked_live(&fx)), (0, 0));

    folders_read(pool, "films").await;
    let running = acts_runtime(&fx.st);
    assert_eq!(pass_once(&fx).await.taken, 1);
    running.stop().await;
    fx.t.drop_db().await;
}

/// A library brought back is read again from its folders. The media server's list stands in
/// meanwhile, and what that lacks would read as missing: nothing is searched before the reading.
#[tokio::test]
async fn a_library_brought_back_waits_for_its_own_reading() {
    let Some(fx) = setup("scheduled_brought_back").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex-a', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
           VALUES ('s1', 'Cinema', 'movie', 'plex-a', '1', 'm1');
         UPDATE defined_libraries SET revision = revision + 1, definition = jsonb_set(definition, '{plexSource}',
           '{\"source\":\"plex-a\",\"machine\":\"m1\",\"section\":\"1\",\"kind\":\"movie\"}') WHERE id = 'films';
         INSERT INTO library_scans (library_id, folders, ok, last_scan_at, last_ok_at, took_ms, counts)
           VALUES ('films', '{}', true, now(), now(), 1, '{}');",
    )
    .execute(pool)
    .await
    .unwrap();
    saved_plan(&fx, "films", "on", "prowlarr", 50).await;
    assert_eq!(pass_once(&fx).await, Passed::default());
    let all = get_ok(&fx.app, SCHEDULES).await;
    let mut libraries = all["libraries"].as_array().unwrap().iter();
    let films = libraries.find(|l| l["library"] == "films").unwrap();
    assert_eq!(films["problem"], scheduled::UNREAD_LIBRARY, "{films}");
    assert_eq!((grabs(pool).await, asked_live(&fx)), (0, 0));

    sqlx::query(
        "INSERT INTO libraries (id, name, kind, integration, section_key)
         VALUES ('films', 'films', 'movie', 'singularr', 'films')",
    )
    .execute(pool)
    .await
    .unwrap();
    let running = acts_runtime(&fx.st);
    assert_eq!(pass_once(&fx).await.taken, 1);
    running.stop().await;
    fx.t.drop_db().await;
}

/// A trial makes the whole decision and leaves no act; turned on, the same choice is sent once,
/// and neither the next pass nor two at once send it again.
#[tokio::test]
async fn a_trial_sends_nothing_and_on_sends_once() {
    let Some(fx) = setup("scheduled_trial").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    plan(&fx, "films", "trial", "prowlarr", 50).await;
    let first = pass_once(&fx).await;
    assert_eq!((first.titles, first.collected, first.trial), (1, 1, 1));
    assert_eq!(
        results(&fx, "films").await[0].1,
        "trial",
        "{:?}",
        results(&fx, "films").await
    );
    let page = get_ok(&fx.app, &format!("{SCHEDULES}/films/results?outcome=trial")).await;
    assert_eq!(page["rows"][0]["title"], "Fixture Film", "{page}");
    assert!(page["rows"][0]["release"].is_string(), "{page}");
    // It rests for the schedule's 72 hours, the live source never asked.
    let again: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(page["rows"][0]["liveAgain"].clone()).unwrap();
    let hours = (again - chrono::Utc::now()).num_minutes();
    assert!((72 * 60 - 5..=72 * 60).contains(&hours), "{page}");
    assert!(page["rows"][0]["liveAt"].is_null(), "{page}");
    // Chosen among the collected releases: the live source is not asked for it, as after a grab.
    assert_eq!((first.live, asked_live(&fx)), (0, 0));
    pass_once(&fx).await;
    assert_eq!(asked_live(&fx), 0);
    let acts: i64 = sqlx::query_scalar("SELECT count(*) FROM acts")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!((acts, adds(&fx.recorded)), (0, 0));
    let journal = decided(pool).await;
    assert!(
        journal
            .iter()
            .all(|(who, b)| who == "user:scheduled-search" && b["not_sent"] == "Trial"),
        "{journal:?}"
    );

    plan(&fx, "films", "on", "prowlarr", 50).await;
    let running = acts_runtime(&fx.st);
    let (one, two) = tokio::join!(pass_once(&fx), pass_once(&fx));
    assert_eq!(one.taken + two.taken, 1, "{one:?} {two:?}");
    assert_eq!(pass_once(&fx).await.taken, 0);
    running.stop().await;
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    // Hours later the grab still holds it.
    hours_pass(pool, 100).await;
    let later = pass_once(&fx).await;
    assert_eq!((later.taken, later.live), (0, 0));
    assert_eq!(grabs(pool).await, 1);
    fx.t.drop_db().await;
}

/// The first reading of a large library takes many passes: the titles without a file come first.
#[tokio::test]
async fn titles_without_a_file_are_read_first() {
    let Some(fx) = setup("scheduled_first").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    for tmdb in [4242, 4343, 4444, 9001] {
        monitor(pool, "linked", "movie", tmdb, true).await;
    }
    let due = schedule::titles_due(pool, "linked", "movie", 2).await;
    let due: Vec<i64> = due.unwrap().iter().map(|d| d.tmdb).collect();
    assert_eq!(due, [4343, 9001]);
    fx.t.drop_db().await;
}

/// What changes while a title is read is not lost for the hours until its next reading.
#[tokio::test]
async fn a_change_while_a_title_is_read_has_it_read_again() {
    let Some(fx) = setup("scheduled_reread").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    monitor(pool, "linked", "movie", 4343, true).await;
    plan(&fx, "linked", "trial", "none", 50).await;
    let names = schedule::Names {
        title: "Quiet Shore".into(),
        ..schedule::Names::default()
    };
    let later = chrono::Utc::now() + chrono::Duration::hours(6);
    let due = || async {
        let due = schedule::titles_due(pool, "linked", "movie", 5).await;
        due.unwrap().first().copied()
    };
    let kept = |due: schedule::Due, upgrades: bool| {
        let names = names.clone();
        async move {
            schedule::read_title(pool, "linked", &due, upgrades, &names, &[], later)
                .await
                .unwrap()
        }
    };

    // Read for upgrades, which the schedule leaves out by now: nothing is kept.
    let first = due().await.unwrap();
    assert_eq!((first.tmdb, first.next_at), (4343, None));
    assert!(!kept(first, true).await);
    let again = due().await.unwrap();
    assert_eq!(again.next_at, None);
    assert!(kept(again, false).await);
    assert_eq!(due().await, None);

    // An import ends while it is read: what was read is kept, and it is due at once.
    schedule::title_due(pool, "linked", 4343).await.unwrap();
    let before = due().await.unwrap();
    schedule::title_due(pool, "linked", 4343).await.unwrap();
    assert!(kept(before, false).await);
    let once_more = due().await.unwrap();
    assert!(kept(once_more, false).await);
    assert_eq!(due().await, None);
    fx.t.drop_db().await;
}

/// A movie with its file is read without TMDB. One without is asked for once, for its date and its
/// names. Between two passes the titles are read on and nothing is searched.
#[tokio::test]
async fn only_what_is_missing_is_asked_for() {
    let Some(fx) = setup("scheduled_asked").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    for tmdb in [4242, 4343, 4444] {
        monitor(pool, "linked", "movie", tmdb, true).await;
    }
    // Listed by no server either: nothing of it is held.
    sqlx::query("DELETE FROM title_server WHERE rating_key='4343'")
        .execute(pool)
        .await
        .unwrap();
    movie_record(&fx.recorded, 4343, "Quiet Shore");
    let shore = "Quiet.Shore.2020.1080p.BluRay.REMUX.x265-GRP";
    found(&fx, vec![offer("shore", shore, Some(4343), None)]).await;
    plan(&fx, "linked", "trial", "none", 50).await;
    let asked = || {
        let calls = fx.recorded.calls_sent();
        let tmdb = calls
            .iter()
            .filter(|c| c.url.contains("api.themoviedb.org"));
        tmdb.count()
    };
    let before = asked();
    let read = scheduled::read_on(&fx.st).await.unwrap();
    assert_eq!((read.titles, read.more), (3, false), "{read:?}");
    assert_eq!((read.collected, read.live), (0, 0), "{read:?}");
    assert_eq!(asked() - before, 1);
    let wanted: Vec<i64> =
        sqlx::query_scalar("SELECT tmdb_id FROM native_search_checks WHERE wanted")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(wanted, [4343]);
    let next = pass_once(&fx).await;
    assert_eq!((next.titles, next.collected, next.trial), (0, 1, 1));
    fx.t.drop_db().await;
}

/// A title TMDB has nothing for counts as not read and is listed with why: nothing of it is
/// searched, and that is said.
#[tokio::test]
async fn a_title_without_data_is_listed_with_why() {
    let Some(fx) = setup("scheduled_unread").await else {
        return;
    };
    let pool = &fx.t.pool;
    let mut show: Value = serde_json::from_str(&fixture("tmdb_tv_1396.json")).unwrap();
    show["seasons"] = json!([]);
    fx.recorded
        .answer(Method::Get, TMDB_TV, 200, &show.to_string());
    monitor(pool, "series", "show", 1396, true).await;
    plan(&fx, "series", "trial", "none", 50).await;
    let read = pass_once(&fx).await;
    assert_eq!((read.titles, read.more), (0, false), "{read:?}");
    let page = get_ok(&fx.app, SCHEDULES).await;
    let series = page["libraries"].as_array().unwrap().iter();
    let series = series.clone().find(|l| l["library"] == "series").unwrap();
    assert_eq!(
        (&series["counts"]["read"], &series["counts"]["unread"]),
        (&json!(1), &json!(1))
    );
    let list = format!("{SCHEDULES}/series/results");
    let unread = get_ok(&fx.app, &format!("{list}?outcome=unread")).await;
    let rows = unread["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{unread}");
    assert_eq!(
        (&rows[0]["tmdb"], &rows[0]["outcome"], &rows[0]["reason"]),
        (
            &json!(1396),
            &json!("unread"),
            &json!("TMDB lists no episodes of show 1396.")
        )
    );
    // Not a search's result: the whole list leaves it out.
    assert_eq!(get_ok(&fx.app, &list).await["rows"], json!([]));

    // TMDB has them now.
    sqlx::raw_sql("DELETE FROM metadata_cache; UPDATE native_search_titles SET next_at=now()")
        .execute(pool)
        .await
        .unwrap();
    show_record(&fx);
    assert_eq!(pass_once(&fx).await.titles, 1);
    let unread = get_ok(&fx.app, &format!("{list}?outcome=unread")).await;
    assert_eq!(unread["rows"], json!([]));
    fx.t.drop_db().await;
}

/// A held movie is searched for only when the schedule covers upgrades, and then only one below its
/// target: not a finished one, one whose file is unread or a protected title.
#[tokio::test]
async fn upgrades_are_looked_for_only_when_asked() {
    let Some(fx) = setup("scheduled_upgrades").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    auto::finished_at_100(&fx);
    for (tmdb, name) in [
        (4242, "Night Harbor"),
        (4343, "Quiet Shore"),
        (4444, "Kept Tide"),
    ] {
        movie_record(&fx.recorded, tmdb, name);
        monitor(pool, "linked", "movie", tmdb, true).await;
    }
    sqlx::query("UPDATE copies SET release_name='Kept.Tide.2021.1080p.WEB-DL.x264-GRP' WHERE engine_file_id=3")
        .execute(pool)
        .await
        .unwrap();
    let better = "Kept.Tide.2021.1080p.BluRay.REMUX.x265-GRP";
    found(
        &fx,
        vec![
            offer("tide", better, Some(4444), None),
            offer(
                "harbor",
                "Night.Harbor.2019.REPACK.1080p.BluRay.REMUX.x265-GRP",
                Some(4242),
                None,
            ),
        ],
    )
    .await;
    let read_again = || async {
        sqlx::query("UPDATE native_search_titles SET next_at=now()")
            .execute(pool)
            .await
            .unwrap();
        pass_once(&fx).await
    };
    plan(&fx, "linked", "trial", "none", 50).await;
    assert_eq!(pass_once(&fx).await.collected, 0, "nothing is missing");

    let now = get_ok(&fx.app, SCHEDULES).await;
    let row = now["libraries"].as_array().unwrap().iter();
    let revision = row.clone().find(|l| l["library"] == "linked").unwrap()["revision"].clone();
    let body = json!({"revision": revision, "mode": "trial", "liveSource": "none",
        "dailyLimit": 50, "repeatHours": 72, "upgrades": true});
    let path = format!("{SCHEDULES}/linked");
    let (status, _, saved) = call(&fx.app, "PUT", &path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let first = pass_once(&fx).await;
    assert_eq!((first.titles, first.collected), (3, 0), "{first:?}");

    // Its tag gone, the title is no longer protected.
    sqlx::query("UPDATE title_engines SET tags='{}'")
        .execute(pool)
        .await
        .unwrap();
    let second = read_again().await;
    assert_eq!((second.collected, second.trial), (1, 1), "{second:?}");
    let page = get_ok(&fx.app, &format!("{SCHEDULES}/linked/results")).await;
    let rows = page["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{page}");
    assert_eq!(
        (&rows[0]["release"], &rows[0]["upgrade"]),
        (&json!(better), &json!(true))
    );
    // The page names the file it would take the place of, and lists such searches by themselves.
    assert_eq!(rows[0]["files"].as_array().unwrap().len(), 1, "{page}");
    for (upgrade, listed) in [(true, 1), (false, 0)] {
        let path = format!("{SCHEDULES}/linked/results?outcome=trial&upgrade={upgrade}");
        let page = get_ok(&fx.app, &path).await;
        assert_eq!(page["rows"].as_array().unwrap().len(), listed, "{page}");
    }
    let all = get_ok(&fx.app, SCHEDULES).await;
    let linked = all["libraries"].as_array().unwrap().iter();
    let counts = &linked.clone().find(|l| l["library"] == "linked").unwrap()["counts"];
    assert_eq!(
        (
            &counts["missing"],
            &counts["upgrades"],
            &counts["replacing"]
        ),
        (&json!(0), &json!(1), &json!(1)),
        "{counts}"
    );

    // Left out of a save, upgrades stay on.
    plan(&fx, "linked", "on", "none", 50).await;
    let running = acts_runtime(&fx.st);
    assert_eq!(read_again().await.taken, 1);
    running.stop().await;
    assert_eq!(grabs(pool).await, 1);
    fx.t.drop_db().await;
}

/// A movie the schedule brought in is upgraded once the day after its grab has passed, though its
/// torrent still seeds. The release it came from is never taken as its own upgrade, however much
/// better its name reads than the file.
#[tokio::test]
async fn an_import_is_upgraded_while_its_torrent_seeds() {
    let Some(fx) = setup("scheduled_seeding").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    auto::finished_at_100(&fx);
    movie_record(&fx.recorded, 4444, "Kept Tide");
    monitor(pool, "linked", "movie", 4444, true).await;
    sqlx::raw_sql(
        "UPDATE title_engines SET tags='{}';
         UPDATE copies SET release_name='Kept.Tide.2021.720p.WEB-DL.x264-GRP' WHERE engine_file_id=3",
    )
    .execute(pool)
    .await
    .unwrap();
    let first = "Kept.Tide.2021.1080p.WEB-DL.x264-GRP";
    found(&fx, vec![offer("tide-1", first, Some(4444), None)]).await;
    let body = json!({"revision": 0, "mode": "on", "liveSource": "none", "dailyLimit": 50,
        "repeatHours": 72, "upgrades": true});
    let path = format!("{SCHEDULES}/linked");
    let (status, _, saved) = call(&fx.app, "PUT", &path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let running = acts_runtime(&fx.st);
    assert_eq!(pass_once(&fx).await.taken, 1);
    running.stop().await;
    let act: i64 = sqlx::query_scalar("SELECT act_id FROM native_grabs")
        .fetch_one(pool)
        .await
        .unwrap();
    auto::confirm(&fx, act, auto::HASH_1).await;
    auto::lists(
        &fx,
        &[auto::torrent(auto::HASH_1, "singularr", "stalledUP")],
    );
    auto::import_stands(pool, act, "imported").await;
    let read_again = async || {
        sqlx::raw_sql(
            "UPDATE native_search_titles SET next_at=now();
             UPDATE native_search_checks SET collected_due=true,hold_until=NULL",
        )
        .execute(pool)
        .await
        .unwrap();
        pass_once(&fx).await
    };
    // The day of the grab.
    let better = "Kept.Tide.2021.1080p.BluRay.REMUX.x265-GRP";
    assert_eq!(read_again().await.taken, 0);
    assert_eq!(results(&fx, "linked").await[0].2, "Grabbed today");
    // The file still reads as less than its release's name.
    auto::aged(pool, act).await;
    assert_eq!(read_again().await.taken, 0);
    assert_eq!(results(&fx, "linked").await[0].2, "Taken before");
    found(
        &fx,
        vec![
            offer("tide-1", first, Some(4444), None),
            offer("tide-2", better, Some(4444), None),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    assert_eq!(read_again().await.taken, 1);
    running.stop().await;
    let last: String =
        sqlx::query_scalar("SELECT release FROM native_grabs ORDER BY act_id DESC LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(last, better);
    fx.t.drop_db().await;
}

/// After a takeover the release a manager once fetched is never fetched again as an upgrade of its
/// own file, whatever its name promises: neither by the name the manager's history has, written with
/// dots or spaces, nor as the same group's release of the same size.
#[tokio::test]
async fn a_release_the_manager_fetched_is_not_fetched_again() {
    let Some(fx) = setup("scheduled_managers_release").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    auto::finished_at_100(&fx);
    movie_record(&fx.recorded, 4444, "Kept Tide");
    monitor(pool, "linked", "movie", 4444, true).await;
    sqlx::raw_sql(
        "UPDATE title_engines SET tags='{}';
         UPDATE copies SET release_name='Kept.Tide.2021.720p.WEB-DL.x264-GRP' WHERE engine_file_id=3;
         INSERT INTO manager_history (manager, record_id, at, kind, event, title, tmdb_id, release)
         VALUES ('radarr', 1, now() - interval '90 days', 'movie', 'grabbed', 'Kept Tide', 4444,
                 'Kept Tide (2021) 1080p WEB-DL x264-GRP'),
                ('radarr', 2, now() - interval '80 days', 'movie', 'grabbed', 'Another', 4343,
                 'Kept.Tide.2021.1080p.BluRay.x264-OTHER');",
    )
    .execute(pool)
    .await
    .unwrap();
    let body = json!({"revision": 0, "mode": "trial", "liveSource": "none", "dailyLimit": 50,
        "repeatHours": 72, "upgrades": true});
    let path = format!("{SCHEDULES}/linked");
    let (status, _, saved) = call(&fx.app, "PUT", &path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let read_again = async || {
        sqlx::raw_sql(
            "UPDATE native_search_titles SET next_at=now();
             UPDATE native_search_checks SET collected_due=true,hold_until=NULL",
        )
        .execute(pool)
        .await
        .unwrap();
        pass_once(&fx).await
    };
    let fetched = "Kept.Tide.2021.1080p.WEB-DL.x264-GRP";
    found(&fx, vec![offer("tide-1", fetched, Some(4444), None)]).await;
    assert_eq!(read_again().await.trial, 0);
    assert_eq!(results(&fx, "linked").await[0].2, "Taken before");

    // The history of another title says nothing of this one.
    let other = "Kept.Tide.2021.1080p.BluRay.x264-OTHER";
    found(
        &fx,
        vec![
            offer("tide-1", fetched, Some(4444), None),
            offer("tide-2", other, Some(4444), None),
        ],
    )
    .await;
    assert_eq!(read_again().await.trial, 1);

    // No history: the file itself shows that it came from the offered release. A repack did not
    // make it, nor did a release of another size.
    let holds = async |size: i64| {
        sqlx::query(
            "UPDATE copies SET release_name='Kept.Tide.2021.1080p.WEB-DL.x264-GRP', size_bytes=$1
              WHERE engine_file_id=3",
        )
        .bind(size)
        .execute(pool)
        .await
        .unwrap();
    };
    sqlx::raw_sql("DELETE FROM manager_history")
        .execute(pool)
        .await
        .unwrap();
    let fuller = "Kept.Tide.2021.1080p.AMZN.WEB-DL.DDP5.1.Atmos.x265-GRP";
    found(&fx, vec![offer("tide-3", fuller, Some(4444), None)]).await;
    sqlx::raw_sql("DELETE FROM release_observations WHERE item_key<>'tide-3'")
        .execute(pool)
        .await
        .unwrap();
    holds(4_194_304 - 9_000).await;
    assert_eq!(read_again().await.trial, 0);
    assert_eq!(results(&fx, "linked").await[0].2, "Already in the library");
    holds(2_000_000).await;
    assert_eq!(read_again().await.trial, 1);
    let repaired = "Kept.Tide.2021.REPACK.1080p.AMZN.WEB-DL.DDP5.1.Atmos.x265-GRP";
    found(&fx, vec![offer("tide-4", repaired, Some(4444), None)]).await;
    sqlx::raw_sql("DELETE FROM release_observations WHERE item_key<>'tide-4'")
        .execute(pool)
        .await
        .unwrap();
    holds(4_194_304 - 9_000).await;
    assert_eq!(read_again().await.trial, 1);
    assert_ne!(results(&fx, "linked").await[0].2, "Already in the library");
    fx.t.drop_db().await;
}

/// A file that only misses the target score uses none of the day's live searches and is not listed
/// as wanted. A release that comes in is still taken for it. One below the cutoff quality is asked
/// for and listed.
#[tokio::test]
async fn a_better_score_alone_waits_for_a_release_that_comes_in() {
    let Some(fx) = setup("scheduled_score").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    let text = BUILTIN.replacen(
        "id = \"movies-hd\"",
        "id = \"movies-hd\"\ncutoff_score = 100\ncutoff_quality = \"WEBDL-1080p\"",
        1,
    );
    fx.st
        .policy
        .replace(ActivePolicy::from_text(&text, PolicySource::Builtin).unwrap());
    movie_record(&fx.recorded, 4444, "Kept Tide");
    monitor(pool, "linked", "movie", 4444, true).await;
    let holds = async |release: &str| {
        sqlx::query("UPDATE copies SET release_name=$1 WHERE engine_file_id=3")
            .bind(release)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE native_search_titles SET next_at=now()")
            .execute(pool)
            .await
            .unwrap();
    };
    holds("Kept.Tide.2021.1080p.WEB-DL.x264-GRP").await;
    fx.recorded.answer(
        Method::Get,
        "http://192.0.2.63:9696/api/v1/search",
        200,
        "[]",
    );
    let body = json!({"revision": 0, "mode": "trial", "liveSource": "prowlarr",
        "dailyLimit": 50, "repeatHours": 72, "upgrades": true});
    let path = format!("{SCHEDULES}/linked");
    let (status, _, saved) = call(&fx.app, "PUT", &path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let counts = async || {
        let all = get_ok(&fx.app, SCHEDULES).await;
        let mut libraries = all["libraries"].as_array().unwrap().iter();
        libraries.find(|l| l["library"] == "linked").unwrap()["counts"].clone()
    };
    let wanted = async || get_ok(&fx.app, "/api/v1/activity/wanted").await["wanted"].clone();

    let first = pass_once(&fx).await;
    assert_eq!((first.collected, first.live), (1, 0), "{first:?}");
    assert_eq!(asked_live(&fx), 0);
    let now = counts().await;
    assert_eq!(
        (&now["upgrades"], &now["waiting"]),
        (&json!(1), &json!(0)),
        "{now}"
    );
    assert_eq!(wanted().await, json!([]));

    holds("Kept.Tide.2021.720p.WEB-DL.x264-GRP").await;
    let second = pass_once(&fx).await;
    // Found by neither its number nor its name.
    assert_eq!((second.live, asked_live(&fx)), (1, 2), "{second:?}");
    let listed = wanted().await;
    assert_eq!(
        (
            &listed[0]["why"],
            &listed[0]["want"],
            &listed[0]["title"]["id"]
        ),
        (
            &json!("upgrade"),
            &json!("WEBDL-1080p"),
            &json!("movie-4444")
        ),
        "{listed}"
    );

    holds("Kept.Tide.2021.1080p.WEB-DL.x264-GRP").await;
    let better = "Kept.Tide.2021.REPACK.1080p.BluRay.x265-GRP";
    found(&fx, vec![offer("tide", better, Some(4444), None)]).await;
    let third = pass_once(&fx).await;
    assert_eq!((third.trial, asked_live(&fx)), (1, 2), "{third:?}");
    fx.t.drop_db().await;
}

/// What a library Singularr manages misses, and what was done for it, are listed and counted
/// without a manager. Its search off, it wants nothing.
#[tokio::test]
async fn what_own_libraries_miss_and_did_is_listed_without_a_manager() {
    let Some(fx) = setup("scheduled_lists").await else {
        return;
    };
    let pool = &fx.t.pool;
    let wanted = async || get_ok(&fx.app, "/api/v1/activity/wanted").await["wanted"].clone();
    let count = async || get_ok(&fx.app, "/api/v1/workspace").await["counts"]["wanted"].clone();
    movie_record(&fx.recorded, 603, "Fixture Film");
    show_record(&fx);
    monitor(pool, "films", "movie", 603, true).await;
    monitor(pool, "series", "show", 1396, true).await;
    assert_eq!((wanted().await, count().await), (json!([]), Value::Null));
    plan(&fx, "films", "trial", "none", 50).await;
    plan(&fx, "series", "trial", "none", 50).await;
    pass_once(&fx).await;
    let rows = wanted().await;
    let of = |kind: &str| -> Vec<Value> {
        let all = rows.as_array().unwrap().iter();
        all.filter(|r| r["kind"] == kind).cloned().collect()
    };
    let (films, episodes) = (of("movie"), of("show"));
    assert_eq!((films.len(), episodes.len()), (1, 2), "{rows}");
    assert_eq!(
        (
            &films[0]["why"],
            &films[0]["title"]["id"],
            &films[0]["profile"]
        ),
        (&json!("missing"), &json!("movie-603"), &json!("Movies HD")),
        "{rows}"
    );
    assert!(films[0]["id"].as_str().unwrap().starts_with("w-singularr-"));
    assert!(films[0]["released"].is_string(), "{rows}");
    let mut numbers: Vec<_> = episodes
        .iter()
        .map(|e| {
            (
                e["episode"]["season"].as_i64(),
                e["episode"]["number"].as_i64(),
            )
        })
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [(Some(1), Some(1)), (Some(1), Some(2))]);
    assert_eq!(count().await, 3);
    let home = get_ok(&fx.app, "/api/v1/home").await;
    let stats = home["stats"].as_array().unwrap();
    let stat = stats.iter().find(|s| s["id"] == "wanted").unwrap();
    assert_eq!(stat["value"], 3, "{stat}");

    plan(&fx, "series", "off", "none", 50).await;
    assert_eq!(count().await, 1);
    plan(&fx, "films", "off", "none", 50).await;
    assert_eq!((wanted().await, count().await), (json!([]), Value::Null));

    // One record of each kind, as the workers leave them.
    sqlx::raw_sql(DONE).execute(pool).await.unwrap();
    let history = get_ok(&fx.app, "/api/v1/activity/history").await["history"].clone();
    let read: Vec<_> = history
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            [&r["event"], &r["quality"], &r["from"], &r["detail"]]
                .map(|v| v.as_str().unwrap_or("-").to_string())
        })
        .collect();
    assert_eq!(
        read,
        [
            ["removed", "-", "-", "2 files deleted"],
            ["failed", "WEBDL-1080p", "-", "Not completed"],
            ["processed", "WEBDL-1080p", "-", "Processed by Convert"],
            [
                "upgraded",
                "Bluray-1080p",
                "WEBDL-720p",
                "Fixture.Film.1999.1080p.BluRay.mkv into /library/films/Fixture Film (1999)"
            ],
            [
                "imported",
                "WEBDL-1080p",
                "-",
                "Fixture.Show.S01E02.mkv into /library/series/Fixture Show/Season 01"
            ],
            [
                "grabbed",
                "WEBDL-1080p",
                "-",
                "Season 1, 2 episodes. From Feed: Fixture.Show.S01.1080p.WEB-DL.x264-GRP"
            ],
        ],
        "{history}"
    );
    assert_eq!(history[4]["episode"], json!({"season": 1, "number": 2}));
    assert_eq!(history[3]["title"]["id"], "movie-603");
    fx.t.drop_db().await;
}

/// A grab, two imports (the second in place of a file), a processed file, a failed download and a
/// deletion, a minute apart.
pub(in super::super) const DONE: &str = r#"
    INSERT INTO acts(integration,kind,action,idempotency_key,request_hash,request,actor,state,sent_at)
        SELECT 'test','test','send','done-'||n,'','{}','user:o','confirmed',now()-interval '10 minutes'
        FROM generate_series(1,6) n;
    INSERT INTO native_grabs(act_id,library_id,library_revision,library_name,kind,tmdb_id,title,
            season,episodes,profile,source,indexer_id,indexer,release_key,release,size_bytes,protocol,
            client,mark,searched_at,verdict)
        SELECT id,'series',1,'Series','show',1396,'Fixture Show',1,'{1,2}','shows-hd','feed',1,'Feed',
               'k1','Fixture.Show.S01.1080p.WEB-DL.x264-GRP',5000,'torrent','qbit','m1',now(),'accepted'
        FROM acts WHERE idempotency_key='done-1';
    INSERT INTO native_imports(id,grab_act_id,client,download_id,library_id,library_revision,kind,
            tmdb_id,title,season,episodes,profile,release,protocol)
        SELECT 901,id,'qbit','d1','series',1,'show',1396,'Fixture Show',1,'{1,2}'::integer[],'shows-hd',
               'Fixture.Show.S01.1080p.WEB-DL.x264-GRP','torrent'
        FROM acts WHERE idempotency_key='done-1'
        UNION ALL SELECT 902,id,'qbit','d2','films',1,'movie',603,'Fixture Film',NULL,'{}','movies-hd',
               'Fixture.Film.1999.1080p.BluRay.x264-GRP','torrent'
        FROM acts WHERE idempotency_key='done-2';
    INSERT INTO native_import_files(import_id,ordinal,relative,source,size_bytes,kind,season,episodes,
            destination,state,placed_at)
        VALUES (901,1,'e2.mkv','/downloads/e2.mkv',2500,'video',1,'{2}',
                '/library/series/Fixture Show/Season 01/Fixture.Show.S01E02.mkv','placed',
                now()-interval '9 minutes'),
               (901,2,'e2.srt','/downloads/e2.srt',10,'subtitle',1,'{2}',
                '/library/series/Fixture Show/Season 01/Fixture.Show.S01E02.srt','placed',
                now()-interval '9 minutes'),
               (902,1,'f.mkv','/downloads/f.mkv',9000,'video',NULL,'{}',
                '/library/films/Fixture Film (1999)/Fixture.Film.1999.1080p.BluRay.mkv','placed',
                now()-interval '8 minutes');
    INSERT INTO native_replacements(act_id,import_id,ordinal,library_id,kind,tmdb_id,title,automatic,
            reason,release,original,original_bytes,installed,bytes,placement,replaced_at)
        SELECT id,902,1,'films','movie',603,'Fixture Film',true,'Better quality',
               'Fixture.Film.1999.1080p.BluRay.x264-GRP',
               '/library/films/Fixture Film (1999)/Fixture.Film.1999.720p.WEB-DL.mkv',4000,
               '/library/films/Fixture Film (1999)/Fixture.Film.1999.1080p.BluRay.mkv',9000,'{}',
               now()-interval '8 minutes'
        FROM acts WHERE idempotency_key='done-3';
    INSERT INTO native_replacements(act_id,import_id,ordinal,library_id,kind,tmdb_id,title,automatic,
            reason,release,original,original_bytes,installed,bytes,placement,replaced_at)
        SELECT id,NULL,0,'films','movie',604,'Second Film',true,'Processed by Convert',
               'Second.Film.2001.1080p.WEB-DL.mkv','/library/films/Second.Film.2001.1080p.WEB-DL.mkv',
               9000,'/library/films/Second.Film.2001.1080p.WEB-DL.mkv',4000,'{}',
               now()-interval '7 minutes'
        FROM acts WHERE idempotency_key='done-4';
    INSERT INTO failed_releases(act_id,open_key,library_id,kind,tmdb_id,title,source,indexer_id,indexer,
            release_key,download_id,release,protocol,client,client_name,message,failed_at)
        SELECT id,'k5','films','movie',605,'Third Film','feed',1,'Feed','k5','d5',
               'Third.Film.2002.1080p.WEB-DL.x264-GRP','usenet','sab','SABnzbd','not completed',
               now()-interval '6 minutes'
        FROM acts WHERE idempotency_key='done-5';
    INSERT INTO native_file_changes(id,act_id,library_id,kind,tmdb_id,title,action,files,bytes,change,
            asked_by,done_at)
        SELECT 'c6',id,'films','movie',606,'Fourth Film','delete','[{},{}]',7000,'{}','user:o',
               now()-interval '5 minutes'
        FROM acts WHERE idempotency_key='done-6';
"#;

/// A release already taken for a movie whose import was refused is passed over from then on; the
/// next best one is taken.
#[tokio::test]
async fn a_release_that_came_to_nothing_is_not_taken_again() {
    let Some(fx) = setup("scheduled_again").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    plan(&fx, "films", "on", "none", 50).await;
    let running = acts_runtime(&fx.st);
    assert_eq!(pass_once(&fx).await.taken, 1);
    sqlx::raw_sql(
        "UPDATE acts SET created_at=created_at-interval '3 days',state='confirmed',settled_at=now();
         UPDATE native_grabs SET download_id='GONE' WHERE download_id IS NULL;
         DELETE FROM downloads;
         INSERT INTO native_imports(grab_act_id,client,download_id,library_id,library_revision,kind,
             tmdb_id,title,season,episodes,profile,release,protocol,state,closed_at,closed_why)
         SELECT act_id,client,download_id,library_id,library_revision,kind,tmdb_id,title,season,
             episodes,profile,release,protocol,'refused',now()-interval '3 days','Not a video'
         FROM native_grabs;",
    )
    .execute(pool)
    .await
    .unwrap();
    let due = "UPDATE native_search_checks SET collected_due=true,hold_until=NULL";
    sqlx::query(due).execute(pool).await.unwrap();
    let again = pass_once(&fx).await;
    assert_eq!((again.collected, again.taken), (1, 0), "{again:?}");
    assert_eq!(results(&fx, "films").await[0].2, "Taken before");
    // The same torrent name from elsewhere is the same release; another one is not.
    let other = "Fixture.Film.1999.1080p.WEB-DL.x265-OTHER";
    found(
        &fx,
        vec![
            offer("rel-9", WEB_DL, Some(603), None),
            offer("rel-2", other, Some(603), None),
        ],
    )
    .await;
    sqlx::query(due).execute(pool).await.unwrap();
    assert_eq!(pass_once(&fx).await.taken, 1);
    running.stop().await;
    let last: String =
        sqlx::query_scalar("SELECT release FROM native_grabs ORDER BY act_id DESC LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(last, other);
    fx.t.drop_db().await;
}

/// Each aired episode with nothing held is taken once, one not aired is not looked for, and a
/// release that comes in later is searched for its own episode alone.
#[tokio::test]
async fn aired_episodes_are_taken_as_their_releases_come_in() {
    let Some(fx) = setup("scheduled_episodes").await else {
        return;
    };
    let pool = &fx.t.pool;
    show_record(&fx);
    monitor(pool, "series", "show", 1396, true).await;
    let episode = |n: i32| {
        offer(
            &format!("ep-{n}"),
            &format!("Breaking.Bad.S01E0{n}.1080p.WEB-DL.x265-GRP"),
            None,
            Some(auto::SHOW_TVDB),
        )
    };
    found(&fx, vec![episode(1), episode(3)]).await;
    plan(&fx, "series", "on", "none", 50).await;
    let running = acts_runtime(&fx.st);
    let first = pass_once(&fx).await;
    assert_eq!((first.collected, first.taken), (2, 1), "{first:?}");
    let quiet = pass_once(&fx).await;
    assert_eq!((quiet.collected, quiet.taken), (0, 0), "{quiet:?}");
    found(&fx, vec![episode(2)]).await;
    let second = pass_once(&fx).await;
    assert_eq!((second.collected, second.taken), (1, 1), "{second:?}");
    running.stop().await;
    let taken: Vec<i32> =
        sqlx::query_scalar("SELECT unnest(episodes) FROM native_grabs ORDER BY act_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(taken, [1, 2]);
    assert_eq!(asked_live(&fx), 0);

    // No longer monitored: nothing is missing, and the last results stay.
    monitor(pool, "series", "show", 1396, false).await;
    pass_once(&fx).await;
    let row = get_ok(&fx.app, SCHEDULES).await;
    assert_eq!(row["libraries"][1]["counts"]["missing"], 0, "{row}");
    assert_eq!(results(&fx, "series").await.len(), 2);
    fx.t.drop_db().await;
}

/// Episodes named without a provider number or the show's year: taken by the show's name and by
/// another TMDB lists, left alone where a better known show has the name.
#[tokio::test]
async fn an_episode_is_taken_by_a_name_of_its_show() {
    let Some(fx) = setup("scheduled_names").await else {
        return;
    };
    let pool = &fx.t.pool;
    show_record(&fx);
    // What TMDB knows of the names, and who else goes by each.
    let names = json!({"id": 1396, "name": "Breaking Bad", "original_name": "Breaking Bad",
        "origin_country": ["US"], "first_air_date": "2008-01-20", "vote_count": 1000,
        "alternative_titles": {"results": [
            {"iso_3166_1": "ES", "title": "Metástasis total"},
            {"iso_3166_1": "DE", "title": "Der Fall"}]}});
    let tmdb = |path: &str, body: Value| {
        fx.recorded.answer(
            Method::Get,
            &format!("https://api.themoviedb.org/3{path}"),
            200,
            &body.to_string(),
        );
    };
    let show = |id: i64, name: &str, date: &str, votes: i64| {
        json!({"id": id, "name": name, "original_name": name, "first_air_date": date,
               "vote_count": votes, "origin_country": ["DE"]})
    };
    tmdb("/tv/1396?append_to_response=alternative_titles", names);
    tmdb(
        "/search/tv?query=Breaking%20Bad&",
        json!({"results": [show(1396, "Breaking Bad", "2008-01-20", 1000),
                           show(9, "Breaking Bad", "1999-01-01", 4)]}),
    );
    tmdb(
        "/search/tv?query=Met%C3%A1stasis%20total&",
        json!({"results": []}),
    );
    tmdb(
        "/search/tv?query=Der%20Fall&",
        json!({"results": [show(7, "Der Fall", "2001-01-01", 5000)]}),
    );
    monitor(pool, "series", "show", 1396, true).await;
    let bare = |n: i32, name: &str| {
        let release = format!("{name}.S01E0{n}.1080p.WEB-DL.x265-GRP");
        offer(&format!("ep-{n}"), &release, None, None)
    };
    found(&fx, vec![bare(1, "Breaking.Bad"), bare(2, "Der.Fall")]).await;
    plan(&fx, "series", "on", "none", 50).await;
    let running = acts_runtime(&fx.st);
    let first = pass_once(&fx).await;
    assert_eq!((first.collected, first.taken), (2, 1), "{first:?}");
    let held = results(&fx, "series").await;
    let two = held.iter().find(|r| r.0 == Some(2)).unwrap();
    assert_eq!(two.2, "Another title could fit", "{held:?}");
    // Its other name, which no other show has.
    found(&fx, vec![bare(2, "Metastasis.Total")]).await;
    let second = pass_once(&fx).await;
    assert_eq!((second.collected, second.taken), (1, 1), "{second:?}");
    running.stop().await;
    let taken: Vec<String> = sqlx::query_scalar("SELECT release FROM native_grabs ORDER BY act_id")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(
        taken,
        [
            "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
            "Metastasis.Total.S01E02.1080p.WEB-DL.x265-GRP"
        ]
    );
    fx.t.drop_db().await;
}

/// The live source is asked for one title at a time, spread over the day and never past its
/// limit; a source that does not answer uses its turn and the next title goes on.
#[tokio::test]
async fn live_searches_keep_to_the_day_and_to_their_turn() {
    let Some(fx) = setup("scheduled_live").await else {
        return;
    };
    let pool = &fx.t.pool;
    for (tmdb, name) in [(603, "Fixture Film"), (604, "Second Film")] {
        movie_record(&fx.recorded, tmdb, name);
        monitor(pool, "films", "movie", tmdb, true).await;
    }
    plan(&fx, "films", "trial", "prowlarr", 2).await;
    // The first title goes to a source that refuses.
    let search = "http://192.0.2.63:9696/api/v1/search";
    fx.recorded.answer(Method::Get, search, 503, "{}");
    let first = pass_once(&fx).await;
    assert_eq!((first.collected, first.live), (2, 1), "{first:?}");
    let after = asked_live(&fx);
    // Its time is not up, whatever restarts: the limit reads what was asked, not this process.
    assert_eq!(pass_once(&fx).await.live, 0);
    hours_pass(pool, 11).await;
    assert_eq!(pass_once(&fx).await.live, 0);
    assert_eq!(asked_live(&fx), after);
    hours_pass(pool, 1).await;
    assert_eq!(pass_once(&fx).await.live, 1);
    let turns: i64 =
        sqlx::query_scalar("SELECT count(*) FROM native_search_checks WHERE live_at IS NOT NULL")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(turns, 2, "each title had its turn");
    // Both asked today: the limit is used, and later neither is due before its time.
    assert_eq!(pass_once(&fx).await.live, 0);
    hours_pass(pool, 25).await;
    assert_eq!(pass_once(&fx).await.live, 0);
    let row = get_ok(&fx.app, SCHEDULES).await;
    assert_eq!(row["libraries"][0]["counts"]["live"], 0, "{row}");
    hours_pass(pool, 72).await;
    assert_eq!(pass_once(&fx).await.live, 1);
    assert_eq!(grabs(pool).await, 0);
    fx.t.drop_db().await;
}

/// What a trial picked from the live source is asked for again as soon as the schedule is turned
/// on, without waiting for the next turn, and only that.
#[tokio::test]
async fn a_trials_pick_goes_out_once_the_schedule_is_on() {
    let Some(fx) = setup("scheduled_promised").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    plan(&fx, "films", "trial", "prowlarr", 24).await;
    let tried = pass_once(&fx).await;
    assert_eq!((tried.live, tried.trial), (1, 1), "{tried:?}");
    // Another title is wanted meanwhile: its turn is an hour later.
    movie_record(&fx.recorded, 604, "Second Film");
    monitor(pool, "films", "movie", 604, true).await;
    let asked = asked_live(&fx);
    assert_eq!(pass_once(&fx).await.live, 0);

    plan(&fx, "films", "on", "prowlarr", 24).await;
    let running = acts_runtime(&fx.st);
    let on = pass_once(&fx).await;
    assert_eq!((on.live, on.taken), (1, 1), "{on:?}");
    assert_eq!(pass_once(&fx).await.live, 0);
    running.stop().await;
    assert!(asked_live(&fx) > asked);
    let sent: Vec<i64> = sqlx::query_scalar("SELECT tmdb_id FROM native_grabs")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(sent, [603]);
    fx.t.drop_db().await;
}

/// A schedule turned off, or a movie's monitoring taken off, while a search is on its way sends
/// nothing.
#[tokio::test]
async fn a_change_during_the_search_stops_its_grab() {
    let Some(fx) = setup("scheduled_change").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    plan(&fx, "films", "on", "prowlarr", 1000).await;
    let off = |mode: &'static str| {
        let (pool, journal) = (pool.clone(), fx.journal.clone());
        hook(async move {
            let mut tx = journal.begin(&pool).await.unwrap();
            let now = schedule::read(tx.conn(), "films").await.unwrap().unwrap();
            let to = Settings {
                mode: mode.into(),
                live_source: now.live_source,
                daily_limit: now.daily_limit,
                repeat_hours: now.repeat_hours,
                upgrades: now.upgrades,
                replace_mode: now.replace_mode,
                replace_limit: now.replace_limit,
                keep_days: now.keep_days,
            };
            schedule::save(
                tx.conn(),
                "films",
                now.revision,
                &to,
                "user:owner@example.com",
            )
            .await
            .unwrap()
            .unwrap();
            tx.commit().await.unwrap();
        })
    };
    fx.hooked.on("/api/v1/search?", off("off"));
    let first = pass_once(&fx).await;
    assert_eq!((first.live, first.taken), (1, 0), "{first:?}");
    assert_eq!(results(&fx, "films").await[0].2, "Schedule changed");
    plan(&fx, "films", "on", "prowlarr", 1000).await;
    hours_pass(pool, 100).await;
    let quit = pool.clone();
    fx.hooked.on(
        "/api/v1/search?",
        hook(async move { monitor(&quit, "films", "movie", 603, false).await }),
    );
    let second = pass_once(&fx).await;
    assert_eq!((second.live, second.taken), (1, 0), "{second:?}");
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    fx.t.drop_db().await;
}

/// Each edition chosen for a movie is a search of its own (#732): both releases go out in one pass,
/// each for its edition, and neither is asked for again. Without a choice one release is enough.
#[tokio::test]
async fn each_edition_chosen_is_searched_and_taken_by_itself() {
    let Some(fx) = setup("scheduled_editions").await else {
        return;
    };
    let pool = &fx.t.pool;
    let directors = "Fixture.Film.1999.Directors.Cut.1080p.WEB-DL.x265-GRP";
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(
        &fx,
        vec![
            offer("rel-1", WEB_DL, Some(603), None),
            offer("rel-2", directors, Some(603), None),
        ],
    )
    .await;
    plan(&fx, "films", "trial", "none", 50).await;
    assert_eq!(pass_once(&fx).await.trial, 1);
    let one = by_edition(&fx, "films").await;
    assert_eq!((one.len(), one[0].0.as_str()), (1, ""), "{one:?}");

    editions(&fx.app, "films", 603, &["Theatrical", "directors cut"]).await;
    let first = pass_once(&fx).await;
    assert_eq!((first.collected, first.trial), (2, 2), "{first:?}");
    let row = |edition: &str, outcome: &str, release: &str| {
        (edition.into(), outcome.into(), release.into(), false)
    };
    let both = |outcome: &str| {
        [
            row("Director's Cut", outcome, directors),
            row("Theatrical", outcome, WEB_DL),
        ]
    };
    assert_eq!(by_edition(&fx, "films").await, both("trial"));
    let wanted = get_ok(&fx.app, "/api/v1/activity/wanted").await;
    let listed: Vec<&str> = wanted["wanted"]
        .as_array()
        .unwrap_or_else(|| panic!("{wanted}"))
        .iter()
        .filter_map(|r| r["edition"].as_str())
        .collect();
    assert_eq!(listed.len(), 2, "{wanted}");

    plan(&fx, "films", "on", "none", 50).await;
    let running = acts_runtime(&fx.st);
    assert_eq!(pass_once(&fx).await.taken, 2);
    assert_eq!(by_edition(&fx, "films").await, both("taken"));
    sqlx::query("UPDATE native_search_checks SET collected_due=true,hold_until=NULL")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(pass_once(&fx).await.taken, 0);
    running.stop().await;
    let sent: Vec<(Option<String>, String)> =
        sqlx::query_as("SELECT edition,release FROM native_grabs ORDER BY release")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        sent,
        [
            (Some("Theatrical".to_string()), WEB_DL.to_string()),
            (Some("Director's Cut".to_string()), directors.to_string()),
        ]
    );
    fx.t.drop_db().await;
}

/// An edition chosen beside the one held is missing, and the file held is not replaced by it. Held
/// in two editions with none chosen, the movie's files are each improved by releases of their own;
/// one whose original the owner brought back rests, and the other goes on.
#[tokio::test]
async fn an_edition_never_takes_the_place_of_another() {
    let Some(fx) = setup("scheduled_two_editions").await else {
        return;
    };
    let pool = &fx.t.pool;
    auto::linked(pool).await;
    auto::finished_at_100(&fx);
    movie_record(&fx.recorded, 4444, "Kept Tide");
    monitor(pool, "linked", "movie", 4444, true).await;
    sqlx::raw_sql(
        "UPDATE title_engines SET tags='{}';
         UPDATE copies SET release_name='Kept.Tide.2021.1080p.WEB-DL.x264-GRP' WHERE engine_file_id=3;",
    )
    .execute(pool)
    .await
    .unwrap();
    let theatrical = "Kept.Tide.2021.1080p.BluRay.REMUX.x265-GRP";
    let directors = "Kept.Tide.2021.Directors.Cut.1080p.BluRay.REMUX.x265-GRP";
    found(
        &fx,
        vec![
            offer("rel-1", theatrical, Some(4444), None),
            offer("rel-2", directors, Some(4444), None),
        ],
    )
    .await;
    let read_again = || async {
        sqlx::raw_sql(
            "UPDATE native_search_titles SET next_at=now();
             UPDATE native_search_checks SET collected_due=true,hold_until=NULL;",
        )
        .execute(pool)
        .await
        .unwrap();
        pass_once(&fx).await
    };
    plan(&fx, "linked", "trial", "none", 50).await;
    let now = get_ok(&fx.app, SCHEDULES).await;
    let mut all = now["libraries"].as_array().unwrap().iter();
    let row = all.find(|l| l["library"] == "linked").unwrap();
    let body = json!({"revision": row["revision"], "mode": "trial", "liveSource": "none",
        "dailyLimit": 50, "repeatHours": 72, "upgrades": true});
    let path = format!("{SCHEDULES}/linked");
    let (status, _, saved) = call(&fx.app, "PUT", &path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");

    let answer = editions(&fx.app, "linked", 4444, &["directors-cut"]).await;
    let listed = &answer["libraries"][0]["editions"];
    let states: Vec<_> = listed
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .map(|e| {
            (
                e["key"].as_str().unwrap(),
                e["wanted"].as_bool().unwrap(),
                e["held"].as_bool().unwrap(),
                e["state"].as_str(),
            )
        })
        .collect();
    assert_eq!(states.len(), 2, "{answer}");
    assert!(
        states.contains(&("directors-cut", true, false, Some("missing")))
            && states.contains(&("theatrical", false, true, None)),
        "{answer}"
    );
    assert_eq!(answer["libraries"][0]["state"], "missing", "{answer}");
    read_again().await;
    let row = |edition: &str, release: &str, upgrade: bool| {
        (edition.into(), "trial".into(), release.into(), upgrade)
    };
    assert_eq!(
        by_edition(&fx, "linked").await,
        [row("Director's Cut", directors, false)]
    );

    // A second file, of the other edition, and no choice.
    sqlx::query(
        "INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
             release_name,name_source,size_bytes,parsed,held,edition_key,edition_label)
         SELECT title_id,library_id,engine,engine_title_id,4,
             'Kept Tide (2021)/Kept.Tide.2021.Directors.Cut.1080p.WEB-DL.x264-GRP.mkv',
             'Kept.Tide.2021.Directors.Cut.1080p.WEB-DL.x264-GRP','scene',8589934592,'{}','{}',
             'directors-cut','Director''s Cut'
         FROM copies WHERE engine_file_id=3",
    )
    .execute(pool)
    .await
    .unwrap();
    editions(&fx.app, "linked", 4444, &[]).await;
    read_again().await;
    assert_eq!(
        by_edition(&fx, "linked").await,
        [
            row("Director's Cut", directors, true),
            row("Theatrical", theatrical, true),
        ]
    );

    sqlx::raw_sql(
        "INSERT INTO acts(integration,kind,action,idempotency_key,request_hash,request,actor,state,sent_at)
             SELECT 'test','test','send','back-'||n,'','{}','user:o','confirmed',now()
             FROM generate_series(1,3) n;
         INSERT INTO native_imports(id,grab_act_id,client,download_id,library_id,library_revision,kind,
                 tmdb_id,title,episodes,profile,release,protocol,state,closed_at)
             SELECT 950,id,'qbit','d9','linked',1,'movie',4444,'Kept Tide','{}','movies-hd',
                 'Kept.Tide.2021.1080p.WEB-DL.x265-NEW','torrent','imported',now()-interval '9 days'
             FROM acts WHERE idempotency_key='back-1';
         UPDATE native_imports SET updated_at=now()-interval '9 days' WHERE id=950;
         INSERT INTO native_replacements(act_id,import_id,ordinal,library_id,kind,tmdb_id,title,edition,
                 automatic,reason,release,original,original_bytes,installed,bytes,placement,replaced_at,
                 undo_act_id,undone_at)
             SELECT a.id,950,1,'linked','movie',4444,'Kept Tide','Theatrical',true,'Better quality',
                 'Kept.Tide.2021.1080p.WEB-DL.x265-NEW','/library/old.mkv',4000,'/library/new.mkv',9000,
                 '{}',now(),b.id,now()
             FROM acts a,acts b WHERE a.idempotency_key='back-2' AND b.idempotency_key='back-3';",
    )
    .execute(pool)
    .await
    .unwrap();
    let theatrical_cut = Cut::of("theatrical", "Theatrical");
    let other = Cut::of("directors-cut", "Director's Cut");
    for (cut, back) in [(&theatrical_cut, true), (&other, false)] {
        let rests = schedule::resting(pool, "linked", "movie", 4444, None, Some(cut), true).await;
        let why = back.then_some(schedule::BROUGHT_BACK);
        assert_eq!(rests.unwrap(), why, "{cut:?}");
    }
    fx.t.drop_db().await;
}

/// The editions wanted of a movie changed while its search is on its way: what it found is not
/// sent. Chosen again, it is.
#[tokio::test]
async fn a_choice_of_editions_during_the_search_stops_its_grab() {
    let Some(fx) = setup("scheduled_edition_change").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    editions(&fx.app, "films", 603, &["theatrical"]).await;
    plan(&fx, "films", "on", "prowlarr", 1000).await;
    let app = fx.app.clone();
    fx.hooked.on(
        "/api/v1/search?",
        hook(async move {
            editions(&app, "films", 603, &["directors-cut"]).await;
        }),
    );
    let running = acts_runtime(&fx.st);
    let first = pass_once(&fx).await;
    assert_eq!((first.live, first.taken), (1, 0), "{first:?}");
    assert_eq!(results(&fx, "films").await[0].2, "Schedule changed");
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    editions(&fx.app, "films", 603, &["theatrical"]).await;
    hours_pass(pool, 100).await;
    let second = pass_once(&fx).await;
    assert_eq!((second.live, second.taken), (1, 1), "{second:?}");
    running.stop().await;
    fx.t.drop_db().await;
}

/// A request whose title no collected release fits asks the library's live source once, as the
/// request, though the library's own searches are off. Without a live source it asks nobody.
#[tokio::test]
async fn a_request_asks_the_live_source_once() {
    let Some(fx) = setup("scheduled_request").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    movie_record(&fx.recorded, 603, "Fixture Film");
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    pass(&fx.st).await;
    assert_eq!(asked_live(&fx), 0);
    assert_eq!(decided_for(pool, id).await.len(), 1);

    plan(&fx, "films", "off", "prowlarr", 1).await;
    let (status, answer) = act(&fx.app, id, "search", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    running.stop().await;
    let decided = decided_for(pool, id).await;
    assert_eq!(decided.len(), 3, "{decided:?}");
    assert_eq!(decided[1]["source"], "collected");
    assert_eq!(decided[2]["source"], "prowlarr");
    assert!(asked_live(&fx) > 0);
    let served: Vec<Option<i64>> = sqlx::query_scalar("SELECT intent_id FROM native_grabs")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(served, [Some(id)], "the grab carries its request");
    // The day's one live search is used: another request keeps to the collected releases.
    let used = asked_live(&fx);
    movie_record(&fx.recorded, 604, "Second Film");
    let next = portal.ask(&fx.st, &token, "movie", 604, &[], None).await;
    approve(&fx.app, next).await;
    pass(&fx.st).await;
    assert_eq!(asked_live(&fx), used);
    assert_eq!(decided_for(pool, next).await.len(), 1);
    portal.close(fx.t).await;
}

/// The schedule is the owner's alone, takes only what it can hold, and a change over an older
/// reading is refused.
#[tokio::test]
async fn the_schedule_is_the_owners_and_keeps_its_revision() {
    let Some(fx) = setup("scheduled_routes").await else {
        return;
    };
    let (key, _) = granted(&fx.st, "All", vec![Grant::whole(Area::Acquire)]).await;
    let path = format!("{SCHEDULES}/films");
    let body = |revision: i64, mode: &str, source: &str, limit: i32| {
        json!({"revision": revision, "mode": mode, "liveSource": source, "dailyLimit": limit,
            "repeatHours": 72})
        .to_string()
    };
    let on = body(0, "on", "prowlarr", 10);
    for (method, path, send) in [
        ("GET", SCHEDULES.to_string(), None),
        ("GET", format!("{path}/results"), None),
        ("PUT", path.clone(), Some(on.as_str())),
    ] {
        let (status, _, answer) = call(
            &fx.app,
            method,
            &path,
            &[("authorization", key.as_str())],
            send,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {answer}");
    }
    for bad in [
        body(0, "auto", "none", 10),
        body(0, "on", "collected", 10),
        body(0, "on", "none", 0),
    ] {
        let (status, _, answer) = call(&fx.app, "PUT", &path, &OWNER, Some(&bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    let (status, _, _) = call(
        &fx.app,
        "PUT",
        &format!("{SCHEDULES}/nothing"),
        &OWNER,
        Some(&on),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let first = get_ok(&fx.app, SCHEDULES).await;
    assert_eq!(first["sources"], json!(["direct", "prowlarr"]), "{first}");
    assert_eq!(first["libraries"][0]["mode"], "off");
    let (status, _, saved) = call(&fx.app, "PUT", &path, &OWNER, Some(&on)).await;
    assert_eq!((status, &saved["revision"]), (StatusCode::OK, &json!(1)));
    let (status, _, stale) = call(&fx.app, "PUT", &path, &OWNER, Some(&on)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    let off = body(1, "off", "none", 10);
    let (status, _, _) = call(&fx.app, "PUT", &path, &OWNER, Some(&off)).await;
    assert_eq!(status, StatusCode::OK);
    let events = bodies(&fx.t.pool, "search_schedule_changed").await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["before"], Value::Null);
    assert_eq!(events[1]["before"]["mode"], "on");
    fx.t.drop_db().await;
}

const COLLECTION: &str = "/api/v1/integrations/prowlarr/collection";

/// Choose the indexers of Prowlarr to collect from, as the owner's page does.
async fn choose(fx: &Fx, indexers: &[i64], known: &[i64], minutes: i32) -> (StatusCode, Value) {
    let body = json!({"indexers": indexers, "known": known, "intervalMinutes": minutes});
    let (status, _, answer) =
        call(&fx.app, "PUT", COLLECTION, &OWNER, Some(&body.to_string())).await;
    (status, answer)
}

/// The collection job over the state's own connection to Prowlarr.
fn collector(fx: &Fx) -> inbox::Collector {
    inbox::Collector {
        pool: fx.t.pool.clone(),
        config: fx.st.config.clone(),
        sources: Sources::beside(fx.st.engines.indexers.clone()),
    }
}

async fn due(pool: &PgPool) {
    sqlx::query("UPDATE release_collectors SET next_at=now()")
        .execute(pool)
        .await
        .unwrap();
}

/// The reads of an indexer's newest releases Prowlarr was sent.
fn newest_read(fx: &Fx) -> Vec<String> {
    let mut urls = fx.recorded.urls_seen();
    urls.retain(|u| u.contains("/api/v1/search?") && u.contains("query=&"));
    urls
}

/// The newest releases of a chosen indexer of Prowlarr come in without a word searched, and the
/// one a library waits for is taken from them. Only the chosen indexer is read, as often as set.
#[tokio::test]
async fn new_releases_come_in_through_prowlarr_without_a_search() {
    let Some(fx) = setup("prowlarr_newest").await else {
        return;
    };
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    plan(&fx, "films", "on", "none", 50).await;
    let none = get_ok(&fx.app, COLLECTION).await;
    assert_eq!(none, json!({"intervalMinutes": 15, "indexers": []}));

    let (status, chosen) = choose(&fx, &[1], &[], 15).await;
    assert_eq!(status, StatusCode::OK, "{chosen}");
    assert_eq!(chosen["indexers"][0]["name"], "Both", "{chosen}");
    let collector = collector(&fx);
    assert_eq!(collector.collect().await.unwrap(), 1);
    let read = newest_read(&fx);
    assert_eq!(read.len(), 1, "{read:?}");
    assert!(read[0].contains("indexerIds=1&"), "{read:?}");
    let after = get_ok(&fx.app, COLLECTION).await;
    let row = &after["indexers"][0];
    assert_eq!(row["indexer"], 1, "{after}");
    assert_eq!(row["releases"], 3, "{after}");
    assert!(row["lastSuccess"].is_string(), "{after}");
    let next: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(row["nextCheck"].clone()).unwrap();
    let minutes = (next - chrono::Utc::now()).num_minutes();
    assert!((14..=15).contains(&minutes), "{after}");
    // Not due again yet.
    assert_eq!(collector.collect().await.unwrap(), 0);

    let running = acts_runtime(&fx.st);
    let pass = pass_once(&fx).await;
    running.stop().await;
    assert_eq!((pass.collected, pass.taken), (1, 1), "{pass:?}");
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    assert_eq!(asked_live(&fx), newest_read(&fx).len());

    // It is no direct indexer: the list of those, and their searches, leave it out.
    let direct = get_ok(&fx.app, "/api/v1/indexers").await;
    assert!(!direct.to_string().contains("Both"), "{direct}");
    let (sources, errors) = fx
        .st
        .engines
        .feeds
        .active(pool, &fx.st.config, true)
        .await
        .unwrap();
    assert_eq!((sources.len(), errors.len()), (1, 0));
    // The address of a release holds Prowlarr's key: it is kept sealed.
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM release_observations WHERE to_jsonb(release_observations)::text LIKE '%apikey%'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(open, 0);
    fx.t.drop_db().await;
}

/// A choice is made over the one that was read, among the indexers Prowlarr lists. An indexer
/// left out goes with what was collected from it, and the others keep theirs.
#[tokio::test]
async fn the_choice_of_prowlarrs_indexers_is_checked_and_replaced_whole() {
    let Some(fx) = setup("prowlarr_choice").await else {
        return;
    };
    let pool = &fx.t.pool;
    for (indexers, minutes) in [(&[9][..], 15), (&[1][..], 9), (&[1][..], 1441)] {
        let (status, answer) = choose(&fx, indexers, &[], minutes).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    let other = COLLECTION.replace("prowlarr", "nothing");
    let (status, _, answer) = call(&fx.app, "GET", &other, &OWNER, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");

    assert_eq!(choose(&fx, &[1, 2], &[], 15).await.0, StatusCode::OK);
    let (status, answer) = choose(&fx, &[3], &[], 15).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(collector(&fx).collect().await.unwrap(), 2);
    let kept = |answer: &Value| {
        answer["indexers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["indexer"].as_i64().unwrap(),
                    i["releases"].as_i64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let both = get_ok(&fx.app, COLLECTION).await;
    assert_eq!(kept(&both), [(1, 3), (2, 1)]);
    let (status, one) = choose(&fx, &[2, 3], &[1, 2], 60).await;
    assert_eq!(status, StatusCode::OK, "{one}");
    assert_eq!(one["intervalMinutes"], 60, "{one}");
    assert_eq!(kept(&one), [(3, 0), (2, 1)]);
    let limits: Vec<i32> = sqlx::query_scalar("SELECT daily_limit FROM release_collectors")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(limits, [28, 28]);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM release_observations")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(left, 1);
    fx.t.drop_db().await;
}

/// An indexer's list of its newest releases, newest first, and the places it was read from. It
/// names more releases than it hands out, as some trackers do.
#[derive(Default)]
struct Shelf {
    items: std::sync::Mutex<Vec<String>>,
    read: std::sync::Mutex<Vec<usize>>,
    /// It gives its first page whatever is asked.
    first_only: std::sync::atomic::AtomicBool,
    down: std::sync::atomic::AtomicBool,
}

impl Shelf {
    fn put(&self, from: usize, to: usize) {
        let mut items = self.items.lock().unwrap();
        for n in from..to {
            items.insert(0, format!("item-{n}"));
        }
    }

    fn read(&self) -> Vec<usize> {
        std::mem::take(&mut self.read.lock().unwrap())
    }

    fn set(flag: &std::sync::atomic::AtomicBool, on: bool) {
        flag.store(on, std::sync::atomic::Ordering::SeqCst);
    }
}

#[singularr_sdk::async_trait]
impl singularr_sdk::indexers::IndexerSource for Shelf {
    fn id(&self) -> &str {
        "fixture-feed"
    }

    async fn inventory(
        &self,
    ) -> Result<singularr_sdk::indexers::IndexerInventory, singularr_sdk::kinds::EngineError> {
        unreachable!("the collector lists no indexers")
    }

    async fn search(
        &self,
        _: &singularr_sdk::indexers::IndexerQuery,
    ) -> Result<singularr_sdk::indexers::IndexerPage, singularr_sdk::kinds::EngineError> {
        unreachable!("the collector searches nothing")
    }

    async fn recent(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<singularr_sdk::indexers::IndexerPage, singularr_sdk::kinds::EngineError> {
        use std::sync::atomic::Ordering::SeqCst;
        self.read.lock().unwrap().push(offset);
        if self.down.load(SeqCst) {
            return Err(singularr_sdk::kinds::EngineError::Decode {
                engine: "Fixture".into(),
                what: "newest releases",
                message: "down".into(),
            });
        }
        let from = if self.first_only.load(SeqCst) {
            0
        } else {
            offset
        };
        let items = self.items.lock().unwrap();
        let offers = items.iter().skip(from).take(limit);
        let named = |i: &String| offer(i, &format!("Some.Other.Film.{i}.1080p"), None, None);
        Ok(singularr_sdk::indexers::IndexerPage {
            offers: offers.map(named).collect(),
            has_more: Some(true),
            ..Default::default()
        })
    }
}

/// A feed that cannot read back to where it stopped ends the catching up, says what it may have
/// missed and goes on from the newest: at a page with nothing on it, at its first page given
/// again, and after a day of pages that do not come.
#[tokio::test]
async fn a_feed_never_stays_behind_its_newest_releases() {
    let Some(fx) = setup("feed_catching_up").await else {
        return;
    };
    let pool = &fx.t.pool;
    let feed: String = sqlx::query_scalar("SELECT id::text FROM native_indexers")
        .fetch_one(pool)
        .await
        .unwrap();
    let settings = inbox::CollectorSettings {
        mode: "recent".into(),
        account: String::new(),
        daily_limit: 5000,
        hourly_limit: None,
        manual_reserve: 0,
        interval_minutes: 30,
        revision: 0,
    };
    assert!(inbox::configure(pool, &feed, settings).await.unwrap());
    let shelf = Arc::new(Shelf::default());
    let sources = Sources::default();
    sources.hold(&feed, 1, shelf.clone());
    let collector = inbox::Collector {
        pool: pool.clone(),
        config: fx.st.config.clone(),
        sources,
    };
    let turn = || async {
        due(pool).await;
        collector.collect().await.unwrap();
        let (coverage, offset, anchor, gap): (String, i32, Option<String>, bool) = sqlx::query_as(
            "SELECT coverage,page_offset,anchor,gap_at IS NOT NULL FROM release_collectors",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        (coverage, offset, anchor.unwrap_or_default(), gap)
    };
    let said = |coverage: &str, offset: i32, anchor: &str, gap: bool| {
        (coverage.to_string(), offset, anchor.to_string(), gap)
    };
    shelf.put(0, 10);
    assert_eq!(turn().await, said("Initial snapshot", 0, "item-9", false));
    shelf.put(10, 12);
    assert_eq!(turn().await, said("Overlap observed", 0, "item-11", false));

    // More came than a page holds, and the release it stopped at has left the list.
    shelf.items.lock().unwrap().clear();
    shelf.put(100, 170);
    assert_eq!(turn().await, said("Catching up", 50, "item-11", false));
    assert_eq!(turn().await, said("Catching up", 70, "item-11", false));
    assert_eq!(turn().await, said("Coverage gap", 0, "item-169", true));
    shelf.put(170, 171);
    assert_eq!(turn().await, said("Overlap observed", 0, "item-170", true));
    assert_eq!(shelf.read(), [0, 0, 0, 50, 70, 0]);

    // The first page again, with one more release on top of it.
    shelf.put(200, 300);
    assert_eq!(turn().await.1, 50);
    Shelf::set(&shelf.first_only, true);
    shelf.put(300, 301);
    assert_eq!(turn().await, said("Coverage gap", 0, "item-299", true));
    assert_eq!(turn().await, said("Overlap observed", 0, "item-300", true));
    Shelf::set(&shelf.first_only, false);

    // The page further back does not come: it is asked for again until a day has passed.
    shelf.put(400, 500);
    assert_eq!(turn().await.1, 50);
    Shelf::set(&shelf.down, true);
    assert_eq!(turn().await, said("Feed unavailable", 50, "item-300", true));
    sqlx::query("UPDATE release_collectors SET scan_started=now()-interval '25 hours'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(turn().await, said("Feed unavailable", 0, "item-499", true));
    // Down for longer than a day at the newest: no catching up was under way to give up.
    sqlx::query("UPDATE release_collectors SET scan_started=now()-interval '25 hours'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(turn().await.1, 0);
    Shelf::set(&shelf.down, false);
    shelf.put(500, 560);
    assert_eq!(turn().await, said("Catching up", 50, "item-499", true));
    assert_eq!(turn().await, said("Overlap observed", 0, "item-559", true));

    // It answers and has nothing new for a day: the settings say since when.
    let state = || async { inbox::status(pool).await.unwrap().remove(0) };
    assert!(state().await["quietSince"].is_null());
    assert_eq!(state().await["downloads"], true);
    sqlx::raw_sql(
        "UPDATE release_observations SET first_seen=first_seen-interval '2 days';
         DELETE FROM release_links",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(state().await["quietSince"].is_string());
    assert_eq!(state().await["downloads"], false);
    shelf.put(600, 601);
    turn().await;
    assert!(state().await["quietSince"].is_null());
    fx.t.drop_db().await;
}

/// A collected release that came without a link is never the one a search takes: the next best
/// goes. When nothing else fits, the live source, which has links, is asked without waiting for
/// its turn, once.
#[tokio::test]
async fn a_release_without_a_link_gives_way() {
    let Some(fx) = setup("scheduled_no_link").await else {
        return;
    };
    let pool = &fx.t.pool;
    let bare = |key: &str, name: &str, tmdb: i64| IndexerOffer {
        link: None,
        ..offer(key, name, Some(tmdb), None)
    };
    let weaker = "Fixture.Film.1999.1080p.HDTV.x265-OTHER";
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(
        &fx,
        vec![
            bare("bare-1", WEB_DL, 603),
            offer("rel-2", weaker, Some(603), None),
        ],
    )
    .await;
    plan(&fx, "films", "on", "prowlarr", 24).await;
    let running = acts_runtime(&fx.st);
    let pass = pass_once(&fx).await;
    assert_eq!(
        (pass.collected, pass.live, pass.taken),
        (1, 0, 1),
        "{pass:?}"
    );
    let sent: String = sqlx::query_scalar("SELECT release FROM native_grabs")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(sent, weaker);

    // The turn of the live source was used a moment ago by another title.
    let second = "Second.Film.1999.1080p.WEB-DL.x265-GRP";
    sqlx::query("INSERT INTO native_live_searches(library_id,recent) VALUES('films',false)")
        .execute(pool)
        .await
        .unwrap();
    let asked = asked_live(&fx);
    movie_record(&fx.recorded, 604, "Second Film");
    monitor(pool, "films", "movie", 604, true).await;
    found(&fx, vec![bare("bare-2", second, 604)]).await;
    let pass = pass_once(&fx).await;
    assert_eq!((pass.collected, pass.live), (1, 1), "{pass:?}");
    assert!(asked_live(&fx) > asked);
    let asked = asked_live(&fx);
    assert_eq!(pass_once(&fx).await.live, 0);
    // The same release seen again brings no second turn.
    found(&fx, vec![bare("bare-3", second, 604)]).await;
    let pass = pass_once(&fx).await;
    assert_eq!(pass.live, 0, "{pass:?}");
    assert_eq!(asked_live(&fx), asked);
    let rows = results(&fx, "films").await;
    assert!(rows.iter().any(|r| r.2 == "No download link"), "{rows:?}");
    running.stop().await;
    fx.t.drop_db().await;
}

/// A read that fails says why on the page, waits for its next turn, and leaves the other
/// sources alone. A tracker that asks for a pause is not asked again during it.
#[tokio::test]
async fn a_failed_read_through_prowlarr_says_why_and_waits() {
    let Some(fx) = setup("prowlarr_failed").await else {
        return;
    };
    let pool = &fx.t.pool;
    assert_eq!(choose(&fx, &[1], &[], 15).await.0, StatusCode::OK);
    let collector = collector(&fx);
    let coverage = || async {
        let now = get_ok(&fx.app, COLLECTION).await;
        now["indexers"][0]["coverage"].as_str().unwrap().to_string()
    };
    // The whole address of the read, over the fixture's answer to every search.
    assert_eq!(collector.collect().await.unwrap(), 1);
    let at = newest_read(&fx).remove(0);
    for (status, body, says) in [
        (200, "[]", "Nothing returned"),
        (400, "{}", "Off or paused in the indexer manager"),
        (500, "{}", "Feed unavailable"),
        (429, "{}", "Allowance or tracker cooldown"),
    ] {
        fx.recorded.answer(Method::Get, &at, status, body);
        due(pool).await;
        assert_eq!(collector.collect().await.unwrap(), 0, "{says}");
        assert_eq!(coverage().await, says);
        assert_eq!(collector.collect().await.unwrap(), 0, "it waits its turn");
    }
    let asked = newest_read(&fx).len();
    due(pool).await;
    assert_eq!(collector.collect().await.unwrap(), 0);
    assert_eq!(newest_read(&fx).len(), asked, "asked during the pause");

    // Prowlarr is no longer connected: its indexers wait, and a feed beside them is read.
    let gone = inbox::Collector {
        pool: pool.clone(),
        config: fx.st.config.clone(),
        sources: Sources::default(),
    };
    due(pool).await;
    assert_eq!(gone.collect().await.unwrap(), 0);
    assert_eq!(coverage().await, "Indexer manager not connected");
    fx.t.drop_db().await;
}

/// A release of an episode is taken from the start of its air date when it comes in by itself.
/// Nobody is asked for one before that day has ended everywhere, and one dated tomorrow waits.
#[tokio::test]
async fn an_episode_is_taken_on_its_air_date_when_its_release_comes_in() {
    let Some(fx) = setup("scheduled_air_date").await else {
        return;
    };
    let pool = &fx.t.pool;
    show_record(&fx);
    let today = chrono::Utc::now().date_naive();
    let mut season: Value = serde_json::from_str(&fixture("tmdb_tv_1396_season_1.json")).unwrap();
    for (i, on) in [
        today - chrono::Days::new(30),
        today,
        today + chrono::Days::new(1),
    ]
    .iter()
    .enumerate()
    {
        season["episodes"][i]["id"] = json!(60101 + i);
        season["episodes"][i]["air_date"] = json!(on.to_string());
    }
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/tv/1396/season/1",
        200,
        &season.to_string(),
    );
    monitor(pool, "series", "show", 1396, true).await;
    let episode = |n: i32| {
        offer(
            &format!("ep-{n}"),
            &format!("Breaking.Bad.S01E0{n}.1080p.WEB-DL.x265-GRP"),
            None,
            Some(auto::SHOW_TVDB),
        )
    };
    plan(&fx, "series", "on", "prowlarr", 50).await;
    let running = acts_runtime(&fx.st);
    let first = pass_once(&fx).await;
    assert_eq!((first.live, first.taken), (1, 1), "{first:?}");
    // One search of an episode may ask the source in more than one way.
    let asked = asked_live(&fx);
    assert!(asked > 0);
    // The day's spacing over, the live source is still asked for no other.
    sqlx::query("UPDATE native_live_searches SET asked_at=asked_at-interval '2 hours'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(pass_once(&fx).await.live, 0);
    assert_eq!(asked_live(&fx), asked);
    let row = get_ok(&fx.app, SCHEDULES).await;
    let counts = &row["libraries"][1]["counts"];
    assert_eq!(counts["waiting"], 0, "{row}");

    found(&fx, vec![episode(2), episode(3)]).await;
    let second = pass_once(&fx).await;
    running.stop().await;
    assert_eq!((second.collected, second.taken), (1, 1), "{second:?}");
    let taken: Vec<i32> =
        sqlx::query_scalar("SELECT unnest(episodes) FROM native_grabs ORDER BY act_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(taken, [1, 2]);
    assert_eq!(asked_live(&fx), asked);
    fx.t.drop_db().await;
}

/// Jackett beside the fixture's Prowlarr, with two indexers: `Good`, which offers the fixture's
/// film three times, the best of them shared by nobody, and `Broken`, which fails inside Jackett.
fn jackett(fx: &Fx) {
    let indexer = |id: &str, name: &str| {
        format!(
            r#"<indexer id="{id}" configured="true"><title>{name}</title><caps><searching>
               <tv-search available="yes" supportedParams="q,season,ep" />
               <movie-search available="yes" supportedParams="q" /></searching></caps></indexer>"#
        )
    };
    let listed = format!(
        "<indexers>{}{}</indexers>",
        indexer("good", "Good"),
        indexer("broken", "Broken")
    );
    let at = |path: &str| format!("{JACKETT}{path}");
    let row = |guid: &str, title: &str, seeders: i64| {
        json!({"TrackerId": "good", "Tracker": "Good", "Guid": format!("https://good.example/{guid}"),
            "Title": title, "Size": 4_294_967_296_i64, "PublishDate": "2026-12-28T10:00:00+00:00",
            "Seeders": seeders,
            "Link": format!("{JACKETT}/dl/good/?jackett_apikey=fixture-key&path={guid}")})
    };
    let answer = |id: &str, status: i32, rows: Vec<Value>| {
        json!({"Results": rows, "Indexers": [{"ID": id, "Name": id, "Status": status,
            "Results": 0, "Error": null, "ElapsedTime": 5}]})
        .to_string()
    };
    let rows = vec![
        row("j-bluray", "Fixture.Film.1999.1080p.BluRay.x265-GRP", 0),
        row("j-webdl", WEB_DL, 8),
        row("j-hdtv", "Fixture.Film.1999.1080p.HDTV.x265-GRP", 90),
    ];
    let results = "/api/v2.0/indexers/all/results";
    for (path, body) in [
        (format!("{results}/torznab/api?t=indexers"), listed),
        (
            format!("{results}?Tracker%5B%5D=good&"),
            answer("good", 2, rows),
        ),
        (
            format!("{results}?Tracker%5B%5D=broken&"),
            answer("broken", 1, Vec::new()),
        ),
    ] {
        fx.recorded.answer(Method::Get, &at(&path), 200, &body);
    }
}

/// The searches Jackett was sent.
fn asked_jackett(fx: &Fx) -> Vec<String> {
    let mut urls = fx.recorded.urls_seen();
    urls.retain(|u| u.contains("/indexers/all/results?"));
    urls
}

/// A library whose live source is Jackett is searched through each of its indexers and through no
/// Prowlarr beside it. A torrent nobody shares is not taken, an indexer that failed is no empty
/// answer, and no answer holds Jackett's key.
#[tokio::test]
async fn a_library_searches_the_jackett_it_names() {
    let env = [("JACKETT_URL", JACKETT), ("JACKETT_API_KEY", "fixture-key")];
    let Some(fx) = setup_with("jackett_live", &env).await else {
        return;
    };
    let pool = &fx.t.pool;
    jackett(&fx);
    movie_record(&fx.recorded, 603, "Fixture Film");
    let schedules = get_ok(&fx.app, SCHEDULES).await;
    assert_eq!(
        schedules["sources"],
        json!(["direct", "prowlarr", "jackett"])
    );
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1&source=jackett",
    )
    .await;
    let sources: Vec<(&str, &str)> = list["results"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap(), s["status"].as_str().unwrap()))
        .collect();
    assert_eq!(sources, [("Broken", "Unavailable"), ("Good", "Answered")]);
    let offers = list["results"]["offers"].as_array().unwrap();
    let dead = offers
        .iter()
        .find(|o| o["name"].as_str().unwrap().contains("BluRay"))
        .unwrap();
    assert_eq!(
        (&dead["seeders"], &dead["accepted"]),
        (&json!(0), &json!(false))
    );
    assert!(!list.to_string().contains("fixture-key"), "{list}");
    assert!(!list.to_string().contains("good.example"), "{list}");
    assert!(
        asked_jackett(&fx)
            .iter()
            .all(|u| u.contains("&Category%5B%5D=2000&")
                && u.contains("query=fixture%20film%201999")
                && u.ends_with("&apikey=fixture-key"))
    );

    monitor(pool, "films", "movie", 603, true).await;
    plan(&fx, "films", "on", "jackett", 50).await;
    let running = acts_runtime(&fx.st);
    let pass = pass_once(&fx).await;
    running.stop().await;
    assert_eq!(pass.taken, 1, "{pass:?}");
    assert_eq!((asked_live(&fx), adds(&fx.recorded)), (0, 1));
    let decided = decided(pool).await;
    let last = &decided.last().unwrap().1;
    assert_eq!(
        (&last["source"], &last["release"]),
        (&json!("jackett"), &json!(WEB_DL))
    );
    let events: String =
        sqlx::query_scalar("SELECT coalesce(string_agg(body::text, ' '), '') FROM events")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(!events.contains("jackett_apikey"), "{events}");
    fx.t.drop_db().await;
}

/// The newest releases of a chosen indexer of Jackett come in as Prowlarr's do, under the number
/// made of its word.
#[tokio::test]
async fn new_releases_come_in_through_jackett() {
    let env = [("JACKETT_URL", JACKETT), ("JACKETT_API_KEY", "fixture-key")];
    let Some(fx) = setup_with("jackett_newest", &env).await else {
        return;
    };
    jackett(&fx);
    let path = COLLECTION.replace("prowlarr", "jackett");
    let good = singularr_connector_jackett::number("good");
    let send = json!({"indexers": [good], "known": [], "intervalMinutes": 15}).to_string();
    let (status, _, chosen) = call(&fx.app, "PUT", &path, &OWNER, Some(&send)).await;
    assert_eq!(status, StatusCode::OK, "{chosen}");
    assert_eq!(chosen["indexers"][0]["indexer"], json!(good), "{chosen}");
    assert_eq!(collector(&fx).collect().await.unwrap(), 1);
    let asked = asked_jackett(&fx);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains("&query=&"), "{asked:?}");
    let after = get_ok(&fx.app, &path).await;
    assert_eq!(after["indexers"][0]["releases"], 3, "{after}");
    // Prowlarr's choice beside it is its own.
    let none = get_ok(&fx.app, COLLECTION).await;
    assert_eq!(none["indexers"], json!([]), "{none}");
    fx.t.drop_db().await;
}

/// A release the library's profile refuses is taken for a title with a profile of its own, from
/// what was collected already, and the title follows the library again when it is taken away.
#[tokio::test]
async fn a_title_with_its_own_profile_is_searched_by_it() {
    let Some(fx) = setup("scheduled_own").await else {
        return;
    };
    let pool = &fx.t.pool;
    let sharp = "Fixture.Film.1999.2160p.WEB-DL.x265-GRP";
    movie_record(&fx.recorded, 603, "Fixture Film");
    monitor(pool, "films", "movie", 603, true).await;
    found(&fx, vec![offer("rel-uhd", sharp, Some(603), None)]).await;
    plan(&fx, "films", "trial", "none", 50).await;
    let first = pass_once(&fx).await;
    assert_eq!((first.titles, first.trial), (1, 0), "{first:?}");
    assert_eq!(pass_once(&fx).await, Passed::default(), "nothing is due");

    let own = |profile: Value| {
        let app = fx.app.clone();
        async move {
            let body = json!({"library": "films", "profile": profile}).to_string();
            let path = "/api/v1/titles/movie-603/profile";
            let (status, _, answer) = call(&app, "PUT", path, &OWNER, Some(&body)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
    };
    own(json!("movies-uhd")).await;
    let second = pass_once(&fx).await;
    assert_eq!((second.titles, second.trial), (1, 1), "{second:?}");
    let page = get_ok(&fx.app, &format!("{SCHEDULES}/films/results?outcome=trial")).await;
    assert_eq!(page["rows"][0]["release"], sharp, "{page}");

    // On, the grab keeps the profile it was taken by, and the interactive list judges by it too.
    let listed = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    assert_eq!(listed["decision"]["action"], "take", "{listed}");
    plan(&fx, "films", "on", "none", 50).await;
    let running = acts_runtime(&fx.st);
    assert_eq!(pass_once(&fx).await.taken, 1);
    running.stop().await;
    let profile: Option<String> = sqlx::query_scalar("SELECT profile FROM native_grabs")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(profile.as_deref(), Some("movies-uhd"));

    own(Value::Null).await;
    let listed = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    assert_ne!(listed["decision"]["action"], "take", "{listed}");
    fx.t.drop_db().await;
}
