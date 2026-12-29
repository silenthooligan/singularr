//! Movies and seasons that leave a Native library by the owner's rules (#677): what the rules match, what
//! holds a title, the notice and the day's limit, the removal and its way back. The placement worker runs
//! as its own process on the test's folders, and the episodes come from recorded answers.
use super::native_files::{allow, finish, known, monitor, names};
use super::native_import::{Fx, OWNER, kinds_after, library, video};
use super::native_place::{grow, with_worker_and};
use super::{Area, Folder, Grant, Method, StatusCode, call, granted, routes};
use crate::native_place::Worker;
use serde_json::{Value, json};
use singularr::retention::{self, AIRING, MISSING, NO_HISTORY, NOT_ALLOWED, Passed};

const RULES: &str = "/api/v1/acquire/retention";
const SHOW: &str = "Series/Fixture Show (2001) {tvdb-74343}";
const ACTOR: &str = "user:scheduled-retention";

async fn setup(name: &str) -> Option<(Fx, Folder, Worker)> {
    setup_with(name, &[]).await
}

/// The same, with more variables set.
async fn setup_with(name: &str, extra: &[(&str, &str)]) -> Option<(Fx, Folder, Worker)> {
    let (fx, top, worker) = with_worker_and(name, extra).await?;
    library(&fx, "films", "movie", "Films", true).await;
    library(&fx, "series", "show", "Series", true).await;
    known(&fx).await;
    monitor(&fx, "films", "movie", 4242).await;
    monitor(&fx, "series", "show", 4343).await;
    allow(&fx, true).await;
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES('plex','plex');
         INSERT INTO libraries(id,name,kind,integration,section_key,machine_id) VALUES
            ('s1','Cinema','movie','plex','films','m1'),('s2','Shows','show','plex','series','m1');",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    history_read(&fx, 1).await;
    Some((fx, top, worker))
}

/// The media server's whole history, last read so many hours ago.
async fn history_read(fx: &Fx, hours: i32) {
    sqlx::query(
        "INSERT INTO markers(scope,name,value) VALUES('plex','history.whole_at',
            jsonb_build_object('at',to_char((now()-make_interval(hours=>$1)) AT TIME ZONE 'UTC',
                'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')))
         ON CONFLICT(scope,name) DO UPDATE SET value=excluded.value",
    )
    .bind(hours)
    .execute(fx.pool())
    .await
    .unwrap();
}

/// Jellyfin's sessions, followed since and last read so many hours ago.
async fn followed(fx: &Fx, since: i64, read: i64) {
    let at = |hours: i64| chrono::Utc::now() - chrono::Duration::hours(hours);
    sqlx::query(
        "INSERT INTO markers(scope,name,value) VALUES('jellyfin','sessions.followed',$1)
         ON CONFLICT(scope,name) DO UPDATE SET value=excluded.value",
    )
    .bind(json!({"since": at(since), "read": at(read)}))
    .execute(fx.pool())
    .await
    .unwrap();
}

async fn owner(fx: &Fx, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let body = body.map(|b| b.to_string());
    let app = routes::router(fx.st.clone());
    let (status, _, answer) = call(&app, method, path, OWNER, body.as_deref()).await;
    (status, answer)
}

/// One file in a library, as its media server lists it: added and first seen so many days ago.
async fn held(fx: &Fx, tmdb: i64, below: &str, part: Option<(i32, i32)>, added: i32) {
    let root = if part.is_some() {
        &fx.shows
    } else {
        &fx.movies
    };
    let path = root.join(below);
    video(&path);
    let bytes = grow(&path, 9).len();
    sqlx::query(
        "INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,season_number,
            episode_numbers,relative_path,release_name,name_source,size_bytes,date_added,first_seen_at,
            parsed,held)
         SELECT id,CASE WHEN $2::integer IS NULL THEN 's1' ELSE 's2' END,'plex',id,
            $1*1000+coalesce($2,0)*100+coalesce($3,0),$2,
            CASE WHEN $3::integer IS NULL THEN '{}' ELSE ARRAY[$3] END,$4,'Release','scene',$5,
            now()-make_interval(days=>$6),now()-make_interval(days=>$6),'{}','{}'
         FROM titles WHERE tmdb_id=$1",
    )
    .bind(tmdb)
    .bind(part.map(|p| p.0))
    .bind(part.map(|p| p.1))
    .bind(path.display().to_string())
    .bind(i64::try_from(bytes).unwrap())
    .bind(added)
    .execute(fx.pool())
    .await
    .unwrap();
}

async fn film(fx: &Fx, added: i32) {
    held(
        fx,
        4242,
        "Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999).mkv",
        None,
        added,
    )
    .await;
}

fn episode_file(n: i32) -> String {
    format!("{SHOW}/Season 01/Fixture Show (2001) - S01E{n:02} - Episode {n} [WEBDL-720p]-OLD.mkv")
}

/// The first episodes of the show's season, which has ten.
async fn season(fx: &Fx, episodes: i32, added: i32) {
    for n in 1..=episodes {
        held(fx, 4343, &episode_file(n), Some((1, n)), added).await;
    }
}

/// A play so many days ago, as far as `progress`.
async fn played(fx: &Fx, tmdb: i64, part: Option<(i32, i32)>, progress: f64, days: f64) {
    sqlx::query(
        "INSERT INTO plays(server,kind,title,title_id,season,episode,account_name,started_at,stopped_at,progress)
         SELECT 'plex',CASE WHEN kind='show' THEN 'episode' ELSE 'movie' END,title,id,$2,$3,'Guest',
            now()-make_interval(secs=>$5*86400+3600),now()-make_interval(secs=>$5*86400),$4
         FROM titles WHERE tmdb_id=$1",
    )
    .bind(tmdb)
    .bind(part.map(|p| p.0))
    .bind(part.map(|p| p.1))
    .bind(progress)
    .bind(days)
    .execute(fx.pool())
    .await
    .unwrap();
}

async fn watched_season(fx: &Fx, days: f64) {
    for n in 1..=10 {
        played(fx, 4343, Some((1, n)), 97.0, days).await;
    }
}

/// A request for the show's first season, by an account.
async fn requested(fx: &Fx, account: i64, name: &str) {
    let mut tx = fx.pool().begin().await.unwrap();
    // The portal writes requests in a viewer's session, which these tests do without.
    sqlx::query("SET LOCAL session_replication_role=replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "WITH i AS (INSERT INTO request_intents(plex_account_id,display_name,kind,tmdb_id,seasons,state)
            VALUES($1,$2,'show',4343,'{1}','shadow') RETURNING id)
         INSERT INTO native_requests(intent_id,library_id,seasons,state,decided_by)
         SELECT id,'series','{1}','available','requests:auto' FROM i",
    )
    .bind(account)
    .bind(name)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn rules_of(fx: &Fx, library: &str) -> Value {
    let (status, all) = owner(fx, "GET", RULES, None).await;
    assert_eq!(status, StatusCode::OK, "{all}");
    all["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["library"] == library)
        .unwrap()
        .clone()
}

/// The household's rules, with changes. Three days after it was watched, 120 without a play.
async fn save(fx: &Fx, library: &str, changes: Value) -> Value {
    let mut body = json!({"revision": rules_of(fx, library).await["revision"], "mode": "on",
        "scope": "requested", "watchedDays": 3, "unplayedDays": 120, "noticeDays": 1, "dailyLimit": 5});
    for (key, value) in changes.as_object().unwrap() {
        body[key] = value.clone();
    }
    let (status, saved) = owner(fx, "PUT", &format!("{RULES}/{library}"), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    saved
}

async fn titles(fx: &Fx, library: &str, show: &str) -> Vec<Value> {
    let path = format!("{RULES}/{library}/titles?show={show}");
    let (status, list) = owner(fx, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    list["rows"].as_array().unwrap().clone()
}

/// A pass now, however short ago the last one was.
async fn pass(fx: &Fx) -> Passed {
    sqlx::query("UPDATE library_retention SET passed_at=NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    retention::pass(&fx.st).await.unwrap()
}

/// The notice of everything on the lists has passed.
async fn notice_passes(fx: &Fx) {
    sqlx::query(
        "UPDATE library_leaving SET listed_at=listed_at-interval '90 days',leaves_at=leaves_at-interval '90 days'",
    )
    .execute(fx.pool())
    .await
    .unwrap();
}

fn count(listed: usize, removed: usize) -> Passed {
    Passed { listed, removed }
}

/// The household's three rules: a viewer's season leaves three days after the last episode was watched,
/// or 120 days after the last play or after it came. A trial says so and removes nothing.
#[tokio::test]
async fn a_viewers_season_leaves_when_it_was_watched_or_left_alone() {
    let Some((fx, _top, _worker)) = setup("retention_rules").await else {
        return;
    };
    assert_eq!(rules_of(&fx, "series").await["mode"], "off");
    season(&fx, 10, 60).await;
    requested(&fx, 5001, "Guest").await;
    save(&fx, "series", json!({"mode": "trial"})).await;
    assert_eq!(
        pass(&fx).await,
        count(0, 0),
        "added 60 days ago, not played"
    );
    // Nine of ten are not all of it.
    for n in 1..=9 {
        played(&fx, 4343, Some((1, n)), 97.0, 10.0).await;
    }
    played(&fx, 4343, Some((1, 10)), 40.0, 10.0).await;
    assert_eq!(pass(&fx).await, count(0, 0));
    played(&fx, 4343, Some((1, 10)), 91.0, 10.0).await;
    assert_eq!(pass(&fx).await, count(1, 0));
    let row = titles(&fx, "series", "leaving").await[0].clone();
    assert_eq!(
        (
            &row["season"],
            &row["reason"],
            &row["files"],
            &row["askedFor"],
            &row["problem"]
        ),
        (
            &json!(1),
            &json!("watched"),
            &json!(10),
            &json!(["Guest"]),
            &Value::Null
        ),
        "{row}"
    );
    notice_passes(&fx).await;
    assert_eq!(pass(&fx).await, count(0, 0), "a trial removes nothing");
    assert_eq!(kinds_after(fx.pool(), "title_leaving").await, 0);
    assert_eq!(names(&fx.shows.join(SHOW).join("Season 01")).len(), 10);

    // Somebody starts it again: it is no longer three days ago.
    played(&fx, 4343, Some((1, 1)), 5.0, 1.0).await;
    pass(&fx).await;
    assert!(titles(&fx, "series", "leaving").await.is_empty());

    // Never played, and played long ago.
    sqlx::query("DELETE FROM plays")
        .execute(fx.pool())
        .await
        .unwrap();
    for (added, last, leaves) in [
        (119, None, true),
        (118, None, false),
        (300, Some(121.0), true),
        (300, Some(60.0), false),
    ] {
        sqlx::query("UPDATE copies SET date_added=now()-make_interval(days=>$1),first_seen_at=now()-make_interval(days=>$1)")
            .bind(added)
            .execute(fx.pool())
            .await
            .unwrap();
        sqlx::query("DELETE FROM plays")
            .execute(fx.pool())
            .await
            .unwrap();
        if let Some(days) = last {
            played(&fx, 4343, Some((1, 2)), 20.0, days).await;
        }
        pass(&fx).await;
        let rows = titles(&fx, "series", "leaving").await;
        assert_eq!(rows.len(), usize::from(leaves), "{added} {last:?} {rows:?}");
        assert!(rows.iter().all(|r| r["reason"] == "unplayed"), "{rows:?}");
    }
    fx.db.drop_db().await;
}

/// Turned on, a title has its whole notice first. Then its files go to the recovery folder and the
/// library stops looking for it. Brought back, it is kept.
#[tokio::test]
async fn a_title_leaves_after_its_notice_and_what_comes_back_is_kept() {
    let Some((fx, _top, _worker)) = setup("retention_removal").await else {
        return;
    };
    season(&fx, 10, 60).await;
    watched_season(&fx, 10.0).await;
    requested(&fx, 5001, "Guest").await;
    save(&fx, "series", json!({"mode": "trial"})).await;
    pass(&fx).await;
    notice_passes(&fx).await;
    let saved = save(&fx, "series", json!({})).await;
    assert_eq!(saved["counts"]["leaving"], 1, "{saved}");
    assert_eq!(pass(&fx).await, count(0, 0), "a new notice starts");
    notice_passes(&fx).await;
    let folder = fx.shows.join(SHOW).join("Season 01");
    assert_eq!(pass(&fx).await, count(0, 1));
    assert_eq!(pass(&fx).await, count(0, 0), "asked once");
    assert_eq!(
        titles(&fx, "series", "removed").await[0]["state"],
        "removing"
    );
    finish(&fx).await;
    assert!(!folder.exists());
    pass(&fx).await;
    let row = titles(&fx, "series", "removed").await[0].clone();
    assert_eq!(
        (&row["state"], &row["restorable"]),
        (&json!("removed"), &json!(true)),
        "{row}"
    );
    assert_eq!(kinds_after(fx.pool(), "library_files_deleted").await, 1);
    let (asked_by, unwanted): (String, i64) = sqlx::query_as(
        "SELECT (SELECT asked_by FROM native_file_changes),
            (SELECT count(*) FROM native_monitoring WHERE season=1 AND NOT monitored)",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert_eq!((asked_by.as_str(), unwanted), (ACTOR, 10));

    for change in row["changes"].as_array().unwrap() {
        let undo = format!(
            "/api/v1/acquire/file-changes/{}/undo",
            change.as_str().unwrap()
        );
        assert_eq!(
            owner(&fx, "POST", &undo, None).await.0,
            StatusCode::ACCEPTED
        );
    }
    finish(&fx).await;
    assert_eq!(names(&folder).len(), 10);
    assert_eq!(pass(&fx).await, count(0, 0), "kept from now on");
    assert_eq!(
        titles(&fx, "series", "removed").await[0]["state"],
        "restored"
    );
    let kept = titles(&fx, "series", "kept").await;
    assert_eq!(
        (kept.len(), &kept[0]["keptBy"]),
        (1, &json!("restored")),
        "{kept:?}"
    );
    // The owner lets the rules decide again.
    let of = json!({"kind": "show", "tmdb": 4343, "season": 1});
    let release = format!("{RULES}/series/release");
    for _ in 0..2 {
        assert_eq!(
            owner(&fx, "POST", &release, Some(of.clone())).await.0,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(kinds_after(fx.pool(), "title_released").await, 1);
    assert_eq!(pass(&fx).await, count(1, 0));
    fx.db.drop_db().await;
}

/// What the owner asked for too, what is kept or protected, an unfinished season and a play since: each
/// keeps a title off the list or in the library.
#[tokio::test]
async fn what_the_owner_wants_and_what_is_unfinished_stays() {
    let Some((fx, _top, _worker)) = setup("retention_holds").await else {
        return;
    };
    season(&fx, 9, 60).await;
    watched_season(&fx, 10.0).await;
    save(&fx, "series", json!({})).await;
    assert_eq!(pass(&fx).await, count(0, 0), "nobody asked for it");
    requested(&fx, 5001, "Guest").await;
    assert_eq!(pass(&fx).await, count(1, 0));
    // The tenth aired and is not here.
    let row = titles(&fx, "series", "leaving").await[0].clone();
    assert_eq!(row["problem"], MISSING, "{row}");
    notice_passes(&fx).await;
    assert_eq!(pass(&fx).await, count(0, 0));
    let soon = (chrono::Utc::now() + chrono::Duration::days(3))
        .format("%Y-%m-%d")
        .to_string();
    let episodes: Vec<Value> = (1..=10)
        .map(|n| {
            json!({"id": 9000 + n, "episode_number": n, "name": "Episode",
            "air_date": if n == 10 { soon.as_str() } else { "2001-01-01" }})
        })
        .collect();
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/tv/4343/season/1",
        200,
        &json!({"season_number": 1, "name": "Season 1", "episodes": episodes}).to_string(),
    );
    sqlx::raw_sql("DELETE FROM metadata_cache; UPDATE library_leaving SET checked_at=NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    pass(&fx).await;
    assert_eq!(titles(&fx, "series", "leaving").await[0]["problem"], AIRING);
    // The library has it early: the season is complete. Its notice starts over, so it is still listed.
    sqlx::query("UPDATE library_leaving SET listed_at=now(),leaves_at=now()+interval '7 days'")
        .execute(fx.pool())
        .await
        .unwrap();
    held(&fx, 4343, &episode_file(10), Some((1, 10)), 60).await;
    pass(&fx).await;
    let row = titles(&fx, "series", "leaving").await[0].clone();
    assert_eq!(
        (&row["files"], &row["problem"]),
        (&json!(10), &Value::Null),
        "{row}"
    );

    // The owner asked for it as well.
    sqlx::raw_sql(
        "INSERT INTO seerr_users(site,seerr_user_id,display_name,plex_id,is_owner)
            VALUES('plex',1,'Owner',7001,true)",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    requested(&fx, 7001, "Owner").await;
    pass(&fx).await;
    assert!(titles(&fx, "series", "leaving").await.is_empty());
    sqlx::query(
        "DELETE FROM native_requests WHERE intent_id=(SELECT max(id) FROM request_intents)",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    assert_eq!(pass(&fx).await, count(1, 0));

    // Kept: off the list at once, and not on it again.
    let keep = format!("{RULES}/series/keep");
    let of = json!({"kind": "show", "tmdb": 4343});
    for _ in 0..2 {
        assert_eq!(
            owner(&fx, "POST", &keep, Some(of.clone())).await.0,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(kinds_after(fx.pool(), "title_kept").await, 1);
    assert!(titles(&fx, "series", "leaving").await.is_empty());
    assert_eq!(pass(&fx).await, count(0, 0), "every season of it");
    let release = format!("{RULES}/series/release");
    owner(&fx, "POST", &release, Some(of)).await;
    assert_eq!(pass(&fx).await, count(1, 0));
    notice_passes(&fx).await;

    // Played in the last minute, by a play the catalog could not place: it is not removed.
    sqlx::query(
        "INSERT INTO plays(server,kind,title,show_title,started_at) VALUES('plex','episode','Pilot','fixture show',now())",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    save(&fx, "series", json!({"watchedDays": null})).await;
    pass(&fx).await;
    assert!(titles(&fx, "series", "leaving").await.is_empty());
    assert_eq!(names(&fx.shows.join(SHOW).join("Season 01")).len(), 10);
    fx.db.drop_db().await;
}

/// Without the whole play history, the worker's permission, or room in the day, nothing goes; and a
/// folder with a file the media server does not list is left alone.
#[tokio::test]
async fn nothing_goes_while_something_is_not_known_or_not_allowed() {
    let Some((fx, _top, _worker)) = setup("retention_limits").await else {
        return;
    };
    film(&fx, 400).await;
    season(&fx, 10, 400).await;
    save(
        &fx,
        "series",
        json!({"scope": "everything", "dailyLimit": 1}),
    )
    .await;
    save(
        &fx,
        "films",
        json!({"scope": "everything", "dailyLimit": 1}),
    )
    .await;
    history_read(&fx, 49).await;
    assert_eq!(pass(&fx).await, count(0, 0));
    assert_eq!(rules_of(&fx, "films").await["problem"], NO_HISTORY);
    history_read(&fx, 1).await;
    assert_eq!(pass(&fx).await, count(2, 0));
    assert_eq!(kinds_after(fx.pool(), "title_leaving").await, 2);
    notice_passes(&fx).await;

    allow(&fx, false).await;
    assert_eq!(pass(&fx).await, count(0, 0));
    assert_eq!(rules_of(&fx, "films").await["problem"], NOT_ALLOWED);
    allow(&fx, true).await;

    // A restore was made: nothing is removed until the owner releases the workspace.
    super::restore_hold::held_by_restore(fx.pool(), &fx.st.journal).await;
    assert_eq!(pass(&fx).await, count(0, 0));
    sqlx::query("DELETE FROM workspace_holds")
        .execute(fx.pool())
        .await
        .unwrap();

    let extra = fx
        .movies
        .join("Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) - Extended.mkv");
    video(&extra);
    assert_eq!(pass(&fx).await, count(0, 1), "the season");
    let row = titles(&fx, "films", "leaving").await[0].clone();
    assert!(
        row["problem"]
            .as_str()
            .unwrap()
            .contains("the media server does not list"),
        "{row}"
    );
    finish(&fx).await;
    std::fs::remove_file(&extra).unwrap();
    assert_eq!(pass(&fx).await, count(0, 0), "tried again hours later");
    sqlx::query("UPDATE library_leaving SET retry_at=now()")
        .execute(fx.pool())
        .await
        .unwrap();
    // Its day is full.
    sqlx::query(
        "INSERT INTO library_leaving(library_id,kind,tmdb_id,title,reason,files,bytes,added_at,leaves_at,
            removing_at,removed_at) VALUES('films','movie',1,'Earlier','watched',1,1,now(),now(),now(),now())",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    assert_eq!(pass(&fx).await, count(0, 0));
    sqlx::query("UPDATE library_leaving SET removing_at=now()-interval '25 hours' WHERE tmdb_id=1")
        .execute(fx.pool())
        .await
        .unwrap();
    // Two passes at once take it once.
    sqlx::query("UPDATE library_retention SET passed_at=NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    let (a, b) = tokio::join!(retention::pass(&fx.st), retention::pass(&fx.st));
    assert_eq!(a.unwrap().removed + b.unwrap().removed, 1);
    let asked: i64 =
        sqlx::query_scalar("SELECT count(*) FROM native_file_changes WHERE kind='movie'")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_eq!(asked, 1);
    fx.db.drop_db().await;
}

/// Jellyfin keeps no history to read: what nobody played counts only once its plays are known for as
/// long as the rule asks. Silent for two days, it holds everything.
#[tokio::test]
async fn unplayed_waits_until_every_server_s_plays_are_known() {
    let more = [
        ("JELLYFIN_URL", "http://10.0.0.40:8096"),
        ("JELLYFIN_API_KEY", "0123456789abcdef0123456789abcdef"),
    ];
    let Some((fx, _top, _worker)) = setup_with("retention_servers", &more).await else {
        return;
    };
    film(&fx, 400).await;
    season(&fx, 10, 400).await;
    watched_season(&fx, 10.0).await;
    save(&fx, "films", json!({"scope": "everything"})).await;
    save(&fx, "series", json!({"scope": "everything"})).await;
    let silent = "Jellyfin was not read in the last two days";
    assert_eq!(pass(&fx).await, count(0, 0));
    assert_eq!(rules_of(&fx, "films").await["problem"], silent);

    // Followed for ten days: the watched season is listed, the film nobody played is not.
    followed(&fx, 10 * 24, 1).await;
    assert_eq!(pass(&fx).await, count(1, 0));
    let films = rules_of(&fx, "films").await;
    let problem = films["problem"].as_str().unwrap();
    assert!(
        problem.starts_with("Unplayed titles wait until "),
        "{films}"
    );
    assert!(
        problem.ends_with("plays on Jellyfin are known for fewer than 120 days"),
        "{films}"
    );

    followed(&fx, 121 * 24, 49).await;
    notice_passes(&fx).await;
    assert_eq!(pass(&fx).await, count(0, 0));
    assert_eq!(rules_of(&fx, "series").await["problem"], silent);

    followed(&fx, 121 * 24, 1).await;
    assert_eq!(
        pass(&fx).await,
        count(1, 1),
        "the film listed, the season gone"
    );
    assert!(rules_of(&fx, "films").await["problem"].is_null());
    fx.db.drop_db().await;
}

/// The rules are the owner's alone, saved over the revision they were read at, and refused when they
/// name no reason.
#[tokio::test]
async fn a_key_needs_the_files_grant_for_the_rules() {
    let Some((fx, _top, _worker)) = setup("retention_owner").await else {
        return;
    };
    let (token, _) = granted(&fx.st, "operator", vec![Grant::whole(Area::Acquire)]).await;
    let key = [("authorization", token.as_str())];
    let app = routes::router(fx.st.clone());
    let body = json!({"revision": 0, "mode": "on", "scope": "requested", "watchedDays": 3,
        "unplayedDays": null, "noticeDays": 7, "dailyLimit": 5});
    let of = json!({"kind": "movie", "tmdb": 4242}).to_string();
    for (method, path, body) in [
        ("GET", RULES.to_string(), None),
        ("PUT", format!("{RULES}/films"), Some(body.to_string())),
        ("GET", format!("{RULES}/films/titles"), None),
        ("POST", format!("{RULES}/films/keep"), Some(of.clone())),
        ("POST", format!("{RULES}/films/release"), Some(of.clone())),
    ] {
        let (status, _, answer) = call(&app, method, &path, &key, body.as_deref()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {answer}");
    }
    let path = format!("{RULES}/films");
    let mut none = body.clone();
    none["watchedDays"] = Value::Null;
    assert_eq!(
        owner(&fx, "PUT", &path, Some(none)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        owner(&fx, "PUT", &path, Some(body.clone())).await.0,
        StatusCode::OK
    );
    assert_eq!(
        owner(&fx, "PUT", &path, Some(body)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(kinds_after(fx.pool(), "retention_changed").await, 1);
    fx.db.drop_db().await;
}
