//! Releases that bring a whole season (#769): taken once for every episode the library lacks,
//! by a schedule, a press and a person's choice; held, rested and failed for each of them. The
//! fixture is the automatic search's. Nothing here reaches a real service.

use super::auto::{
    Fx, HASH_1, SHOW_TVDB, adds, aged, confirm, found, grabs, import_stands, lists, offer, setup,
    torrent,
};
use super::*;
use crate::acts_rest;
use serde_json::{Value, json};
use singularr::acquire::failed;
use singularr::workflows::scheduled::{self, Passed};

const TMDB_TV: &str = "https://api.themoviedb.org/3/tv/1396?";
const SCHEDULES: &str = "/api/v1/acquire/schedules";
const PACK: &str = "Breaking.Bad.S01.1080p.BluRay.x265-GRP";
const OTHER_PACK: &str = "Breaking.Bad.S01.1080p.BluRay.x265-OTHER";

/// The show with one season of three episodes, all aired.
fn aired(fx: &Fx) {
    let mut show: Value = serde_json::from_str(&fixture("tmdb_tv_1396.json")).unwrap();
    show["seasons"] = json!([{"season_number": 1, "name": "Season 1", "episode_count": 3,
        "air_date": "2008-01-20"}]);
    fx.recorded
        .answer(Method::Get, TMDB_TV, 200, &show.to_string());
    let mut season: Value = serde_json::from_str(&fixture("tmdb_tv_1396_season_1.json")).unwrap();
    for (i, e) in season["episodes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        e["id"] = json!(60101 + i);
        e["air_date"] = json!("2008-02-10");
    }
    let at = "https://api.themoviedb.org/3/tv/1396/season/1";
    fx.recorded
        .answer(Method::Get, at, 200, &season.to_string());
}

fn release(key: &str, name: &str) -> singularr_sdk::indexers::IndexerOffer {
    offer(key, name, None, Some(SHOW_TVDB))
}

async fn plan(fx: &Fx, source: &str) {
    super::scheduled_search::folders_read(&fx.t.pool, "series").await;
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
         VALUES('series','show',1396,true,'user:owner@example.com')",
    )
    .execute(&fx.t.pool)
    .await
    .unwrap();
    let body = json!({"revision": 0, "mode": "on", "liveSource": source, "dailyLimit": 50,
        "repeatHours": 72});
    let path = format!("{SCHEDULES}/series");
    let (status, _, saved) = call(&fx.app, "PUT", &path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
}

async fn pass_once(fx: &Fx) -> Passed {
    scheduled::pass(&fx.st).await.unwrap()
}

/// Every scope looked at again, as the next turn or a new release does.
async fn due(pool: &PgPool) {
    sqlx::query("UPDATE native_search_checks SET collected_due=true,hold_until=NULL")
        .execute(pool)
        .await
        .unwrap();
}

/// Each grab's release, its episodes and the one it was found for, oldest first.
async fn taken(pool: &PgPool) -> Vec<(String, Vec<i32>, Option<i32>)> {
    sqlx::query_as("SELECT release,episodes,asked_episode FROM native_grabs ORDER BY act_id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// One press of the season's or an episode's automatic search, followed to its end.
async fn press(fx: &Fx, episode: Option<i32>) -> Value {
    let mut body = json!({"library": "series", "revision": 1, "season": 1});
    if let Some(n) = episode {
        body["episode"] = json!(n);
    }
    let path = "/api/v1/titles/show-1396/native-search";
    let (status, _, answer) = call(&fx.app, "POST", path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let run = answer["run"].as_u64().unwrap();
    for _ in 0..1200 {
        let view = get_ok(&fx.app, &format!("{path}/{run}")).await;
        if view["state"] != "running" {
            return view;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the run did not end");
}

async fn list(fx: &Fx, scope: &str) -> Value {
    let path = "/api/v1/titles/show-1396/native-releases?library=series&revision=1&season=1";
    get_ok(&fx.app, &format!("{path}{scope}")).await
}

/// Grab an offer of a list as the page does.
async fn choose(fx: &Fx, list: &Value, offer: &Value, confirmed: bool) -> (StatusCode, Value) {
    let body = json!({"library": "series", "revision": 1, "season": 1,
        "episode": list["episode"], "source": offer["connector"], "indexer": offer["indexer"],
        "release": offer["release"], "confirmed": confirmed});
    let path = "/api/v1/titles/show-1396/native-grab";
    let (status, _, answer) = call(&fx.app, "POST", path, &OWNER, Some(&body.to_string())).await;
    (status, answer)
}

/// A schedule takes a season release once, for all three episodes; none of them is searched for
/// again while it is on its way, and the same release is not taken again for the one it did not
/// bring.
#[tokio::test]
async fn a_schedule_takes_a_season_release_once_for_every_episode() {
    let Some(fx) = setup("season_schedule").await else {
        return;
    };
    let pool = &fx.t.pool;
    aired(&fx);
    // A single episode is there too: the season's release is preferred at the same score.
    let single = "Breaking.Bad.S01E01.1080p.BluRay.x265-GRP";
    found(&fx, vec![release("one", single), release("pack", PACK)]).await;
    plan(&fx, "none").await;
    let running = acts_runtime(&fx.st);
    let first = pass_once(&fx).await;
    assert_eq!(first.taken, 1, "{first:?}");
    assert_eq!(
        taken(pool).await,
        [(PACK.to_string(), vec![1, 2, 3], Some(1))]
    );
    due(pool).await;
    assert_eq!(pass_once(&fx).await.taken, 0);
    let act: i64 = sqlx::query_scalar("SELECT act_id FROM native_grabs")
        .fetch_one(pool)
        .await
        .unwrap();
    confirm(&fx, act, HASH_1).await;
    aged(pool, act).await;
    lists(&fx, &[torrent(HASH_1, "singularr", "downloading")]);
    due(pool).await;
    assert_eq!(pass_once(&fx).await.taken, 0, "each episode rests");
    // It brought two of the three.
    import_stands(pool, act, "imported").await;
    sqlx::query(
        "INSERT INTO native_import_files (import_id,ordinal,relative,source,kind,state,season,episodes)
         SELECT id,n,'e'||n||'.mkv','/downloads/e'||n||'.mkv','video','in_server',1,ARRAY[n+1]
         FROM native_imports, generate_series(0,1) n",
    )
    .execute(pool)
    .await
    .unwrap();
    due(pool).await;
    pass_once(&fx).await;
    let again: Vec<Vec<i32>> = taken(pool)
        .await
        .into_iter()
        .skip(1)
        .filter(|(name, _, _)| name == PACK)
        .map(|(_, episodes, _)| episodes)
        .collect();
    assert!(
        again.iter().all(|e| !e.contains(&3)),
        "the release that did not bring episode 3 is not taken for it again: {again:?}"
    );
    running.stop().await;
    fx.t.drop_db().await;
}

/// While other grabs bring two episodes of three, a release of the season is too much for the one
/// left; its own release is taken.
#[tokio::test]
async fn a_season_release_is_not_taken_for_one_episode_left() {
    let Some(fx) = setup("season_left").await else {
        return;
    };
    let pool = &fx.t.pool;
    aired(&fx);
    let name = |n: i32| format!("Breaking.Bad.S01E0{n}.1080p.WEB-DL.x265-GRP");
    found(&fx, vec![release("e1", &name(1)), release("e2", &name(2))]).await;
    let running = acts_runtime(&fx.st);
    for n in [1, 2] {
        let answer = press(&fx, Some(n)).await;
        assert!(answer["searches"][0]["grab"]["act"].is_i64(), "{answer}");
    }
    found(&fx, vec![release("pack", PACK), release("e3", &name(3))]).await;
    plan(&fx, "none").await;
    assert_eq!(pass_once(&fx).await.taken, 1);
    running.stop().await;
    let last = taken(pool).await.pop().unwrap();
    assert_eq!(last, (name(3), vec![3], None));
    fx.t.drop_db().await;
}

/// A press of the season sends the season's release once: the episodes after the first are held
/// by it. A press of one episode takes only that episode's own release.
#[tokio::test]
async fn a_press_of_a_season_sends_its_release_once() {
    let Some(fx) = setup("season_press").await else {
        return;
    };
    let pool = &fx.t.pool;
    aired(&fx);
    found(&fx, vec![release("pack", PACK)]).await;
    let running = acts_runtime(&fx.st);
    let one = press(&fx, Some(2)).await;
    assert_eq!(one["searches"][0]["decision"]["action"], "hold", "{one}");
    assert_eq!(grabs(pool).await, 0);
    let answer = press(&fx, None).await;
    let searches = answer["searches"].as_array().unwrap();
    assert_eq!(searches.len(), 3, "{answer}");
    assert_eq!(
        searches[0]["release"]["episodes"],
        json!([1, 2, 3]),
        "{answer}"
    );
    let act = searches[0]["grab"]["act"].as_i64().unwrap();
    for held in &searches[1..] {
        assert_eq!(held["held"]["reason"], "Grab open", "{answer}");
        assert_eq!(held["held"]["act"], act, "{answer}");
    }
    running.stop().await;
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    fx.t.drop_db().await;
}

/// A person reads the season's releases and sends one: each offer says which episodes it takes.
/// A second grab of any of them is refused, and one judged for a season that changed since asks
/// for a new search.
#[tokio::test]
async fn a_season_s_releases_are_listed_and_sent_by_hand() {
    let Some(fx) = setup("season_list").await else {
        return;
    };
    let pool = &fx.t.pool;
    aired(&fx);
    let single = "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP";
    found(&fx, vec![release("pack", PACK), release("e2", single)]).await;
    let season = list(&fx, "").await;
    assert_eq!(
        (&season["episode"], &season["wholeSeason"]),
        (&json!(1), &json!(true))
    );
    let offers = season["results"]["offers"].as_array().unwrap();
    let named = |name: &str| offers.iter().find(|o| o["name"] == name).unwrap();
    assert_eq!(named(PACK)["takes"], json!([1, 2, 3]), "{season}");
    assert_eq!(named(PACK)["accepted"], true, "{season}");
    let one = list(&fx, "&episode=2").await;
    assert_eq!(one["wholeSeason"], false);
    let bundle = &one["results"]["offers"].as_array().unwrap().clone();
    let bundle = bundle.iter().find(|o| o["name"] == PACK).unwrap();
    assert_eq!(
        bundle["accepted"], false,
        "one episode's list takes no season: {one}"
    );

    // An import of episode 3 begins after the list was read.
    sqlx::query(
        "INSERT INTO native_imports(client,download_id,library_id,library_revision,kind,tmdb_id,
             title,season,episodes,profile,release,protocol,state)
         VALUES('qbittorrent','ABC','series',1,'show',1396,'Breaking Bad',1,'{3}','shows-hd',
             'Breaking.Bad.S01E03','torrent','found')",
    )
    .execute(pool)
    .await
    .unwrap();
    // The one-episode list replaced the season's verdict: read the season again before.
    let (status, answer) = choose(&fx, &season, named(PACK), false).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let season = list(&fx, "").await;
    sqlx::query("DELETE FROM native_imports")
        .execute(pool)
        .await
        .unwrap();
    let pack = |s: &Value| {
        let offers = s["results"]["offers"].as_array().unwrap().clone();
        offers.into_iter().find(|o| o["name"] == PACK).unwrap()
    };
    assert_eq!(pack(&season)["takes"], json!([1, 2]), "{season}");
    let (status, answer) = choose(&fx, &season, &pack(&season), false).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(
        answer["detail"], "The season changed. Search again.",
        "{answer}"
    );

    let season = list(&fx, "").await;
    let running = acts_runtime(&fx.st);
    let (status, answer) = choose(&fx, &season, &pack(&season), false).await;
    assert!(status.is_success(), "{answer}");
    acts_rest(pool).await;
    assert_eq!(
        taken(pool).await,
        [(PACK.to_string(), vec![1, 2, 3], Some(1))]
    );
    let two = list(&fx, "&episode=2").await;
    let offers = two["results"]["offers"].as_array().unwrap();
    let own = offers.iter().find(|o| o["name"] == single).unwrap();
    let (status, answer) = choose(&fx, &two, own, false).await;
    running.stop().await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(grabs(pool).await, 1);
    fx.t.drop_db().await;
}

/// A season release whose download failed is refused for each of its episodes, and one search
/// brings the next best for all of them.
#[tokio::test]
async fn a_failed_season_release_is_searched_for_again_as_one() {
    let Some(fx) = setup("season_failed").await else {
        return;
    };
    let pool = &fx.t.pool;
    aired(&fx);
    found(&fx, vec![release("pack", PACK)]).await;
    let running = acts_runtime(&fx.st);
    let answer = press(&fx, None).await;
    running.stop().await;
    let act = answer["searches"][0]["grab"]["act"].as_i64().unwrap();
    confirm(&fx, act, HASH_1).await;
    lists(&fx, &[torrent(HASH_1, "singularr", "error")]);
    let read = async || {
        let client = fx.st.engines.download_client("qbittorrent").unwrap();
        let listing = client.listing().await.unwrap();
        failed::observe(
            pool,
            &fx.st.journal,
            "qbittorrent",
            &listing.downloads,
            None,
        )
        .await
        .unwrap()
    };
    assert_eq!(read().await, 0);
    sqlx::query(
        "UPDATE native_grabs SET failed_seen_at=failed_seen_at-interval '6 minutes'
         WHERE failed_seen_at IS NOT NULL",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(read().await, 1);
    let page = get_ok(&fx.app, "/api/v1/titles/show-1396/failed-releases").await;
    assert_eq!(page["failures"][0]["episodes"], json!([1, 2, 3]), "{page}");
    found(&fx, vec![release("other", OTHER_PACK)]).await;
    let running = acts_runtime(&fx.st);
    let again = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!(again.started, 1);
    running.stop().await;
    let now = taken(pool).await;
    assert_eq!(now.len(), 2, "{now:?}");
    assert_eq!(now[1], (OTHER_PACK.to_string(), vec![1, 2, 3], Some(1)));
    fx.t.drop_db().await;
}

/// The live source is asked for the season once, not for each of its missing episodes, and for it
/// again when its time comes, although the episodes were asked for minutes apart.
#[tokio::test]
async fn a_season_missing_several_episodes_is_asked_for_once() {
    let Some(fx) = setup("season_live").await else {
        return;
    };
    aired(&fx);
    let search = "http://192.0.2.63:9696/api/v1/search";
    fx.recorded.answer(Method::Get, search, 200, "[]");
    plan(&fx, "prowlarr").await;
    // What the source was asked for in the next turn: the season, or an episode alone.
    let turn = async || {
        sqlx::query("DELETE FROM native_live_searches")
            .execute(&fx.t.pool)
            .await
            .unwrap();
        let before = fx.recorded.calls_sent().len();
        let pass = pass_once(&fx).await;
        assert_eq!(pass.live, 1, "{pass:?}");
        let calls = fx.recorded.calls_sent();
        let asked: Vec<&str> = calls[before..]
            .iter()
            .filter(|c| c.url.contains("/api/v1/search?") && c.url.contains("S01"))
            .map(|c| c.url.as_str())
            .collect();
        assert!(!asked.is_empty(), "{calls:?}");
        !asked.iter().any(|u| u.contains("S01E"))
    };
    assert!(turn().await, "the season first");
    assert!(!turn().await, "then an episode alone");
    // The season's time has come again. Every other episode was asked for a moment ago.
    sqlx::query(
        "UPDATE native_search_checks SET season_at=season_at-interval '60 days',
                live_at=CASE WHEN season_at IS NULL THEN now() ELSE now()-interval '60 days' END",
    )
    .execute(&fx.t.pool)
    .await
    .unwrap();
    assert!(turn().await, "the season again");
    fx.t.drop_db().await;
}
