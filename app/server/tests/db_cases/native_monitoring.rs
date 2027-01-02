//! Native monitoring (GitHub #20, part 1): each Native library's choice for a movie, a whole show,
//! a season or an episode, kept by TMDB id; the title a choice brings into the catalog and keeps
//! there; and the wanted state each scope reads. TMDB answers from the fixtures, and the media
//! server's passes are written as a pass writes them. Nothing here reaches a real service.

use super::{
    ActivePolicy, AppState, Area, BUILTIN, Grant, Journal, Method, PolicySource, Recorded,
    SINGULARR, StatusCode, TestDb, bodies_of, call, fixture, get_ok, granted, routes, state_on,
    table_rows,
};
use serde_json::{Value, json};
use singularr::catalog::store::{self, ServerInventory, TitleServerWrite};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

pub(super) const TMDB: &str = "https://api.themoviedb.org/3";
pub(super) const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
const UNKNOWN: &str = "Current file unknown";

pub(super) struct Fx {
    pub(super) t: TestDb,
    pub(super) st: AppState,
    pub(super) app: axum::Router,
    pub(super) recorded: Arc<Recorded>,
}

/// A Native library's definition, over a section of the media server `plex-a` when one is named.
pub(super) fn native(kind: &str, name: &str, profile: &str, section: Option<&str>) -> Value {
    let mut d = json!({"kind": kind, "choices": {"displayName": name, "mode": "native",
        "manager": null, "profile": profile, "visible": true}, "destinations": []});
    if let Some(section) = section {
        d["plexSource"] =
            json!({"source": "plex-a", "machine": "m1", "section": section, "kind": kind});
    }
    d
}

/// A day from today, as TMDB writes dates.
fn day(offset: i64) -> String {
    (chrono::Utc::now().date_naive() + chrono::TimeDelta::days(offset)).to_string()
}

/// The fixture's movie under another TMDB id, title and IMDb id. `dates`: the general release
/// date and the region's release dates by type (3 theatrical, 4 digital, 5 physical).
pub(super) fn movie_answer(
    tmdb: i64,
    title: &str,
    dates: Option<(String, Vec<(i64, String)>)>,
) -> String {
    let mut m: Value = serde_json::from_str(&fixture("tmdb_movie_603.json")).unwrap();
    m["id"] = json!(tmdb);
    m["title"] = json!(title);
    m["original_title"] = json!(title);
    m["imdb_id"] = json!(format!("tt{}", 9_000_000 + tmdb));
    m["external_ids"] = json!({"imdb_id": format!("tt{}", 9_000_000 + tmdb)});
    if let Some((general, region)) = dates {
        m["release_date"] = json!(general);
        let list: Vec<Value> = region
            .iter()
            .map(|(kind, d)| {
                json!({"type": kind, "release_date": format!("{d}T00:00:00.000Z"),
                    "certification": ""})
            })
            .collect();
        m["release_dates"] = json!({"results": [{"iso_3166_1": "US", "release_dates": list}]});
    }
    m.to_string()
}

/// A season of the show as TMDB answers it: each episode's number and air date.
fn season_answer(number: i64, episodes: &[(i64, Option<&str>)]) -> String {
    let list: Vec<Value> = episodes
        .iter()
        .map(|(n, d)| {
            json!({"id": 60_000 + number * 100 + n, "episode_number": n,
                "season_number": number, "name": format!("Episode {n}"), "air_date": d})
        })
        .collect();
    json!({"id": 3_500 + number, "season_number": number, "name": format!("Season {number}"),
        "air_date": episodes.first().and_then(|(_, d)| *d), "episodes": list})
    .to_string()
}

/// The state, its router and TMDB's answers. Two Native libraries: `films` (movies, quality
/// profile `movies-hd`, over the media server's section `s1`) and `series` (shows, `shows-hd`,
/// over `s2`); each profile's cutoff is a score of 100 (an HEVC file). The catalog is empty.
pub(super) async fn setup(name: &str) -> Option<Fx> {
    setup_with(name, &[]).await
}

pub(super) async fn setup_with(name: &str, extra: &[(&str, &str)]) -> Option<Fx> {
    let t = TestDb::new(name).await?;
    let recorded = Recorded::new();
    let answer =
        |path: &str, body: &str| recorded.answer(Method::Get, &format!("{TMDB}{path}"), 200, body);
    answer("/movie/603?", &fixture("tmdb_movie_603.json"));
    // Not released: its digital date is a year away, and its theatrical one too.
    answer(
        "/movie/604?",
        &movie_answer(
            604,
            "Fixture Future",
            Some((day(400), vec![(3, day(400)), (4, day(500))])),
        ),
    );
    answer("/movie/605?", &movie_answer(605, "Fixture Second", None));
    answer("/movie/606?", &movie_answer(606, "Fixture Third", None));
    // In theaters 60 days ago, no digital or physical date: not released.
    answer(
        "/movie/607?",
        &movie_answer(607, "Fixture Recent", Some((day(-60), vec![(3, day(-60))]))),
    );
    // In theaters 100 days ago, no digital or physical date: released.
    answer(
        "/movie/608?",
        &movie_answer(
            608,
            "Fixture Older",
            Some((day(-100), vec![(3, day(-100))])),
        ),
    );
    answer("/tv/1396?", &fixture("tmdb_tv_1396.json"));
    answer(
        "/tv/1396/season/0",
        &season_answer(0, &[(1, Some("2009-02-17")), (2, Some("2009-02-24"))]),
    );
    // Episodes 1 and 2 aired, 3 without a date.
    answer("/tv/1396/season/1", &fixture("tmdb_tv_1396_season_1.json"));
    answer(
        "/tv/1396/season/2",
        &season_answer(2, &[(1, Some("2009-03-08")), (2, Some("2009-03-15"))]),
    );
    let mut env = vec![("SINGULARR_TMDB_TOKEN", "test-token")];
    env.extend_from_slice(extra);
    let st = state_on(&t.pool, Journal::new(), &env, recorded.clone());
    let text = BUILTIN
        .replacen(
            "id = \"movies-hd\"",
            "id = \"movies-hd\"\ncutoff_score = 100",
            1,
        )
        .replacen(
            "id = \"shows-hd\"",
            "id = \"shows-hd\"\ncutoff_score = 100",
            1,
        );
    st.policy
        .replace(ActivePolicy::from_text(&text, PolicySource::Builtin).unwrap());
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex-a', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id) VALUES
           ('s1', 'Cinema', 'movie', 'plex-a', '1', 'm1'),
           ('s2', 'Television', 'show', 'plex-a', '2', 'm1');",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition)
         VALUES ('films', 'films', $1), ('series', 'series', $2)",
    )
    .bind(native("movie", "Films", "movies-hd", Some("1")))
    .bind(native("show", "Series", "shows-hd", Some("2")))
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(st.clone());
    Some(Fx {
        t,
        st,
        app,
        recorded,
    })
}

/// An item of the media server's listing of `plex-a`.
pub(super) fn item(
    key: &str,
    kind: &str,
    section: &str,
    tmdb: i64,
    tvdb: Option<i64>,
) -> TitleServerWrite {
    TitleServerWrite {
        server_kind: "plex",
        rating_sources: vec![],
        rating_key: key.into(),
        title: format!("Listed {key}"),
        year: Some(1999),
        kind: kind.into(),
        library_id: section.into(),
        tmdb: Some(tmdb),
        tvdb,
        imdb: None,
        listed: Default::default(),
        critic_rating: None,
        critic_image: None,
        audience_rating: None,
        audience_image: None,
        plays: 0,
        last_played: None,
        edition: None,
        added_at: None,
    }
}

/// One complete listing of `plex-a`, written as a Native pass writes it.
pub(super) async fn pass(pool: &PgPool, rows: &[TitleServerWrite]) -> ServerInventory {
    let mut tx = pool.begin().await.unwrap();
    store::lock_inventory(&mut tx).await.unwrap();
    let report = store::write_title_server(&mut tx, "plex-a", rows, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    report
}

pub(super) async fn put_as(
    app: &axum::Router,
    headers: &[(&str, &str)],
    title: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let path = format!("/api/v1/titles/{title}/monitoring");
    let (status, _, answer) = call(app, "PUT", &path, headers, Some(&body.to_string())).await;
    (status, answer)
}

/// The owner's change, which succeeds: the answer.
pub(super) async fn put_ok(fx: &Fx, title: &str, body: Value) -> Value {
    let (status, answer) = put_as(&fx.app, &OWNER, title, &body).await;
    assert_eq!(status, StatusCode::OK, "{title} {body}: {answer}");
    answer
}

pub(super) async fn view(app: &axum::Router, title: &str, query: &str) -> Value {
    get_ok(app, &format!("/api/v1/titles/{title}/monitoring{query}")).await
}

/// The first library of an answer.
pub(super) fn first(v: &Value) -> &Value {
    &v["libraries"][0]
}

/// A state and its reason.
pub(super) fn state_of(v: &Value) -> (Option<&str>, Option<&str>) {
    (v["state"].as_str(), v["stateReason"].as_str())
}

/// Each season of the first library's answer with its choice.
fn seasons(v: &Value) -> Vec<(i64, bool)> {
    first(v)["seasons"]
        .as_array()
        .unwrap_or_else(|| panic!("no seasons: {v}"))
        .iter()
        .map(|s| {
            (
                s["season"].as_i64().unwrap(),
                s["monitored"].as_bool().unwrap(),
            )
        })
        .collect()
}

fn season(v: &Value, number: i64) -> &Value {
    first(v)["seasons"]
        .as_array()
        .and_then(|list| list.iter().find(|s| s["season"] == number))
        .unwrap_or_else(|| panic!("no season {number}: {v}"))
}

/// Each episode of one season of the first library's answer with its choice.
fn episodes(v: &Value, number: i64) -> Vec<(i64, bool)> {
    season(v, number)["episodes"]
        .as_array()
        .unwrap_or_else(|| panic!("season {number} lists no episodes: {v}"))
        .iter()
        .map(|e| {
            (
                e["episode"].as_i64().unwrap(),
                e["monitored"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// The rows of a title's choices in every library: season, episode, monitored.
pub(super) async fn rows(pool: &PgPool, tmdb: i64) -> Vec<(Option<i32>, Option<i32>, bool)> {
    sqlx::query_as(
        "SELECT season, episode, monitored FROM native_monitoring WHERE tmdb_id = $1
         ORDER BY library_id, season NULLS FIRST, episode NULLS FIRST",
    )
    .bind(tmdb)
    .fetch_all(pool)
    .await
    .unwrap()
}

pub(super) async fn title_id(pool: &PgPool, kind: &str, tmdb: i64) -> Option<i64> {
    sqlx::query_scalar("SELECT id FROM titles WHERE kind = $1 AND tmdb_id = $2")
        .bind(kind)
        .bind(tmdb)
        .fetch_optional(pool)
        .await
        .unwrap()
}

/// A file of a title in a section of the media server, by its name.
pub(super) async fn file(
    pool: &PgPool,
    tmdb: i64,
    section: &str,
    id: i64,
    episode: Option<(i32, i32)>,
    name: &str,
) {
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             season_number, episode_numbers, relative_path, release_name,
                             name_source, size_bytes, parsed, held)
         SELECT id, $2, 'plex-a', id, $3, $4, $5, $6 || '.mkv', $6, 'scene', 4294967296, '{}', '{}'
         FROM titles WHERE tmdb_id = $1",
    )
    .bind(tmdb)
    .bind(section)
    .bind(id)
    .bind(episode.map(|(s, _)| s))
    .bind(episode.map(|(_, e)| vec![e]).unwrap_or_default())
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
}

/// Monitoring a movie the catalog does not hold brings it in, keyed as a media server's pass
/// keys it, with `title_added`; the pass that lists it later holds the same title. TMDB alone is
/// asked: a choice sends nothing.
#[tokio::test]
async fn monitoring_a_movie_the_catalog_lacks_adds_it_and_a_later_pass_keeps_it() {
    let Some(fx) = setup("monitoring_adds").await else {
        return;
    };
    let pool = &fx.t.pool;
    let answer = put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let id = answer["titleId"]
        .as_i64()
        .unwrap_or_else(|| panic!("the movie is in the catalog: {answer}"));
    let raw: Value = serde_json::from_str(&fixture("tmdb_movie_603.json")).unwrap();
    let row: (String, Option<i64>, Option<String>, String, Option<i32>) =
        sqlx::query_as("SELECT ext_key, tmdb_id, imdb_id, title, year FROM titles WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            "movie:tmdb:603".to_string(),
            Some(603),
            raw["imdb_id"].as_str().map(str::to_string),
            raw["title"].as_str().unwrap().to_string(),
            Some(1999)
        )
    );
    let added = bodies_of(pool, "title_added").await;
    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(
        (
            added[0]["title_id"].as_i64(),
            added[0]["source"].as_str(),
            added[0]["library"].as_str(),
            added[0]["new_to_catalog"].as_bool()
        ),
        (Some(id), Some("monitoring"), Some("films"), Some(true)),
        "{added:?}"
    );
    let changed = bodies_of(pool, "monitoring_changed").await;
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!(
        (
            changed[0]["before"].clone(),
            changed[0]["after"].clone(),
            changed[0]["title_id"].as_i64(),
            changed[0]["library"].as_str()
        ),
        (Value::Null, json!(true), Some(id), Some("films"))
    );
    assert_eq!(
        (
            first(&answer)["id"].as_str(),
            first(&answer)["monitored"].as_bool(),
            state_of(first(&answer))
        ),
        (Some("films"), Some(true), (Some("missing"), None)),
        "{answer}"
    );
    assert_eq!(rows(pool, 603).await, vec![(None, None, true)]);
    // The media server's pass that lists the movie holds the same title: it arrived, once.
    let report = pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    let arrived: Vec<i64> = report.arrived.iter().map(|t| t.id).collect();
    assert_eq!(
        (
            report.matched,
            report.added.len(),
            report.updated.len(),
            arrived
        ),
        (1, 0, 0, vec![id])
    );
    let again = pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    assert_eq!((again.matched, again.arrived.len()), (1, 0));
    let held: i64 = sqlx::query_scalar(
        "SELECT title_id FROM title_server WHERE server = 'plex-a' AND rating_key = '603'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(held, id);
    let now = view(&fx.app, "movie-603", "").await;
    assert_eq!(now["titleId"].as_i64(), Some(id), "{now}");
    assert_eq!(
        state_of(first(&now)),
        (Some("inPlex"), Some(UNKNOWN)),
        "{now}"
    );
    let asked = fx.recorded.urls_seen();
    assert!(asked.iter().all(|u| u.starts_with(TMDB)), "{asked:?}");
    fx.t.drop_db().await;
}

/// A monitored movie and a monitored show the media server no longer lists stay in the catalog
/// and read Missing; a movie whose choice is off stays too, and reads Unmonitored (the owner's
/// decision on B3 of #188). A title no library chose leaves as before.
#[tokio::test]
async fn monitored_titles_the_server_drops_stay_and_read_missing() {
    let Some(fx) = setup("monitoring_holds").await else {
        return;
    };
    let pool = &fx.t.pool;
    let listed = [
        item("603", "movie", "s1", 603, None),
        item("605", "movie", "s1", 605, None),
        item("606", "movie", "s1", 606, None),
        item("1396", "show", "s2", 1396, Some(81189)),
    ];
    assert_eq!(pass(pool, &listed).await.added.len(), 4);
    let movie = title_id(pool, "movie", 603).await;
    let show = title_id(pool, "show", 1396).await;
    let on = json!({"library": "films", "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-603", on.clone()).await;
    put_ok(&fx, "movie-606", on).await;
    put_ok(
        &fx,
        "movie-606",
        json!({"library": "films", "changes": [{"monitored": false}]}),
    )
    .await;
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"monitored": true}]}),
    )
    .await;
    let quiet = title_id(pool, "movie", 606).await;
    let gone = pass(pool, &[]).await;
    let removed: Vec<Option<i64>> = gone.removed.iter().map(|t| t.tmdb_id).collect();
    assert_eq!(removed, vec![Some(605)]);
    assert_eq!(title_id(pool, "movie", 603).await, movie);
    assert_eq!(title_id(pool, "show", 1396).await, show);
    assert_eq!(title_id(pool, "movie", 606).await, quiet);
    let off = view(&fx.app, "movie-606", "").await;
    assert_eq!(off["titleId"].as_i64(), quiet, "{off}");
    assert_eq!(state_of(first(&off)), (Some("unmonitored"), None), "{off}");
    let film = view(&fx.app, "movie-603", "").await;
    assert_eq!(film["titleId"].as_i64(), movie);
    assert_eq!(state_of(first(&film)), (Some("missing"), None), "{film}");
    let series = view(&fx.app, "show-1396", "").await;
    assert_eq!(
        state_of(first(&series)),
        (Some("missing"), None),
        "{series}"
    );
    assert_eq!(rows(pool, 606).await, vec![(None, None, false)]);
    // Listed again, a title only its choice, on or off, held arrives (S2): before this build it
    // was introduced again, with the new title push.
    let back = pass(
        pool,
        &[
            item("603", "movie", "s1", 603, None),
            item("606", "movie", "s1", 606, None),
        ],
    )
    .await;
    let arrived: Vec<Option<i64>> = back.arrived.iter().map(|t| t.tmdb_id).collect();
    assert_eq!((back.added.len(), arrived), (0, vec![Some(603), Some(606)]));
    fx.t.drop_db().await;
}

/// A title a manager tracked alone stays when the manager goes if a Native library's choice
/// holds it, on or off (the owner's decision on B3 of #188), and the choice still counts as what
/// holds it once nothing else does; a title no library chose leaves with the manager as before.
/// A choice in an archived library holds nothing.
#[tokio::test]
async fn a_monitored_title_stays_when_its_manager_goes() {
    let Some(fx) = setup("monitoring_manager_goes").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year) VALUES
           ('movie:603', 'movie', 603, 'Fixture Film', 'fixture film', 1999),
           ('movie:605', 'movie', 605, 'Fixture Second', 'fixture second', 2001),
           ('movie:606', 'movie', 606, 'Fixture Third', 'fixture third', 2003);
         INSERT INTO libraries (id, name) VALUES ('managed', 'Managed films');
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
           SELECT 'radarr', tmdb_id, id, 'managed', true FROM titles;",
    )
    .execute(pool)
    .await
    .unwrap();
    let film = title_id(pool, "movie", 603).await;
    let on = json!({"library": "films", "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-603", on.clone()).await;
    put_ok(&fx, "movie-606", on).await;
    put_ok(
        &fx,
        "movie-606",
        json!({"library": "films", "changes": [{"monitored": false}]}),
    )
    .await;

    let mut tx = pool.begin().await.unwrap();
    let pruned = store::prune_engines(&mut tx, &["plex-a".to_string()])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!((pruned.title_links, pruned.titles), (3, 1), "{pruned:?}");
    assert_eq!(title_id(pool, "movie", 603).await, film);
    assert_eq!(title_id(pool, "movie", 605).await, None);
    let quiet = title_id(pool, "movie", 606).await;
    assert!(quiet.is_some());
    let view_603 = view(&fx.app, "movie-603", "").await;
    assert_eq!(view_603["titleId"].as_i64(), film, "{view_603}");
    assert_eq!(state_of(first(&view_603)), (Some("missing"), None));
    let view_606 = view(&fx.app, "movie-606", "").await;
    assert_eq!(
        state_of(first(&view_606)),
        (Some("unmonitored"), None),
        "{view_606}"
    );

    // No manager link and no media server row: the choice, on or off, is what is left.
    let mut conn = pool.acquire().await.unwrap();
    for id in [film.unwrap(), quiet.unwrap()] {
        assert_eq!(store::links_left(&mut conn, id).await.unwrap(), 1);
    }
    sqlx::query(
        "UPDATE defined_libraries SET archived = true, revision = revision + 1 WHERE id = 'films'",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    for id in [film.unwrap(), quiet.unwrap()] {
        assert_eq!(store::links_left(&mut conn, id).await.unwrap(), 0);
    }
    drop(conn);
    fx.t.drop_db().await;
}

/// A metadata refresh, a restart and the title made again under its TVDB key keep every choice:
/// they are kept by library, TMDB id and scope, not by the catalog's row.
#[tokio::test]
async fn choices_outlive_a_refresh_a_restart_and_the_title_made_again() {
    let Some(fx) = setup("monitoring_keeps").await else {
        return;
    };
    let pool = &fx.t.pool;
    // The media server lists the show without its TVDB ID: the catalog keys it by TMDB.
    let first_pass = pass(pool, &[item("1396", "show", "s2", 1396, None)]).await;
    let old = first_pass.added[0].id;
    let key: String = sqlx::query_scalar("SELECT ext_key FROM titles WHERE id = $1")
        .bind(old)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(key, "show:tmdb:1396");
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"monitored": true},
            {"season": 1, "episode": 2, "monitored": false}]}),
    )
    .await;
    let before = view(&fx.app, "show-1396", "?season=1").await;
    assert_eq!(episodes(&before, 1), vec![(1, true), (2, false), (3, true)]);
    // A refresh: the stored record is old, and TMDB's season lists a fourth episode now.
    sqlx::query("UPDATE metadata_cache SET fetched_at = now() - interval '30 days'")
        .execute(pool)
        .await
        .unwrap();
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396/season/1"),
        200,
        &season_answer(
            1,
            &[
                (1, Some("2008-01-20")),
                (2, Some("2008-01-27")),
                (3, Some("2008-02-10")),
                (4, Some("2008-02-17")),
            ],
        ),
    );
    let refreshed = view(&fx.app, "show-1396", "?season=1").await;
    let after = vec![(1, true), (2, false), (3, true), (4, true)];
    assert_eq!(episodes(&refreshed, 1), after);
    // A restart: a new pool and a new state over the same database.
    let url = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
    let base = url
        .rsplit_once('/')
        .map(|(b, _)| b)
        .unwrap_or(&url)
        .to_string();
    let again = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&format!("{base}/{}", fx.t.name))
        .await
        .unwrap();
    let restarted = routes::router(state_on(
        &again,
        Journal::new(),
        &[("SINGULARR_TMDB_TOKEN", "test-token")],
        fx.recorded.clone(),
    ));
    let read = view(&restarted, "show-1396", "?season=1").await;
    assert_eq!(episodes(&read, 1), after);
    assert_eq!(first(&read)["monitored"].as_bool(), Some(true));
    again.close().await;
    // The catalog's row made again, keyed by TVDB now: a new id, the same choices.
    for sql in [
        "DELETE FROM title_server WHERE title_id = $1",
        "DELETE FROM titles WHERE id = $1",
    ] {
        sqlx::query(sql).bind(old).execute(pool).await.unwrap();
    }
    let made = pass(pool, &[item("1396", "show", "s2", 1396, Some(81189))]).await;
    let new = made.added[0].id;
    assert_ne!(new, old);
    let key: String = sqlx::query_scalar("SELECT ext_key FROM titles WHERE id = $1")
        .bind(new)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(key, "show:tvdb:81189");
    let moved = view(&fx.app, "show-1396", "?season=1").await;
    assert_eq!(moved["titleId"].as_i64(), Some(new), "{moved}");
    assert_eq!(first(&moved)["monitored"].as_bool(), Some(true));
    assert_eq!(episodes(&moved, 1), after);
    fx.t.drop_db().await;
}

/// A show's choice covers its regular seasons, a season's its episodes, including those listed
/// later; an episode's covers it alone. Setting a show or a season replaces the choices below it;
/// specials are monitored one by one or as season 0.
#[tokio::test]
async fn a_choice_covers_its_scope_and_leaves_its_neighbors() {
    let Some(fx) = setup("monitoring_scopes").await else {
        return;
    };
    let pool = &fx.t.pool;
    let change = |changes: Value| json!({"library": "series", "changes": changes});
    let whole = put_ok(&fx, "show-1396", change(json!([{"monitored": true}]))).await;
    assert_eq!(first(&whole)["monitored"].as_bool(), Some(true));
    assert_eq!(seasons(&whole), vec![(0, false), (1, true), (2, true)]);
    // One episode off: its neighbors and the other seasons keep the show's choice.
    let one = put_ok(
        &fx,
        "show-1396",
        change(json!([{"season": 1, "episode": 2, "monitored": false}])),
    )
    .await;
    assert_eq!(episodes(&one, 1), vec![(1, true), (2, false), (3, true)]);
    assert_eq!(seasons(&one), vec![(0, false), (1, true), (2, true)]);
    // The whole show off replaces every choice below it.
    put_ok(&fx, "show-1396", change(json!([{"monitored": false}]))).await;
    let last = bodies_of(pool, "monitoring_changed").await.pop().unwrap();
    assert_eq!(
        (
            last["before"].clone(),
            last["after"].clone(),
            last["replaced"].clone()
        ),
        (
            json!(true),
            json!(false),
            json!([{"season": 1, "episode": 2, "monitored": false}])
        ),
        "{last}"
    );
    assert_eq!(rows(pool, 1396).await, vec![(None, None, false)]);
    // One episode on in a show that is off.
    let single = put_ok(
        &fx,
        "show-1396",
        change(json!([{"season": 1, "episode": 3, "monitored": true}])),
    )
    .await;
    assert_eq!(
        episodes(&single, 1),
        vec![(1, false), (2, false), (3, true)]
    );
    assert_eq!(seasons(&single), vec![(0, false), (1, false), (2, false)]);
    assert_eq!(first(&single)["monitored"].as_bool(), Some(false));
    // A season's choice replaces the episode choices below it.
    let season_on = put_ok(
        &fx,
        "show-1396",
        change(json!([{"season": 1, "monitored": true}])),
    )
    .await;
    assert_eq!(
        episodes(&season_on, 1),
        vec![(1, true), (2, true), (3, true)]
    );
    let last = bodies_of(pool, "monitoring_changed").await.pop().unwrap();
    assert_eq!(
        last["replaced"],
        json!([{"season": 1, "episode": 3, "monitored": true}])
    );
    // Specials stay out of the whole show, and one is monitored alone.
    let all = put_ok(&fx, "show-1396", change(json!([{"monitored": true}]))).await;
    assert_eq!(seasons(&all), vec![(0, false), (1, true), (2, true)]);
    let special = put_ok(
        &fx,
        "show-1396",
        change(json!([{"season": 0, "episode": 1, "monitored": true}])),
    )
    .await;
    assert_eq!(episodes(&special, 0), vec![(1, true), (2, false)]);
    assert_eq!(seasons(&special), vec![(0, false), (1, true), (2, true)]);
    // An episode the record lists later follows its season's choice.
    sqlx::query("UPDATE metadata_cache SET fetched_at = now() - interval '30 days'")
        .execute(pool)
        .await
        .unwrap();
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396/season/2"),
        200,
        &season_answer(
            2,
            &[
                (1, Some("2009-03-08")),
                (2, Some("2009-03-15")),
                (3, Some("2009-03-22")),
            ],
        ),
    );
    let later = view(&fx.app, "show-1396", "?season=2").await;
    assert_eq!(episodes(&later, 2), vec![(1, true), (2, true), (3, true)]);
    fx.t.drop_db().await;
}

/// The same change twice writes and journals once. The owner and a key granted `monitoring`
/// change a choice; a key without it is refused, and so is a browser's change from another site.
/// A library that is archived, not Native or of another kind takes no choice, and a season or
/// an episode the record does not list is refused; nothing is written or journaled for either.
#[tokio::test]
async fn the_same_change_twice_writes_once_and_the_library_and_the_caller_decide() {
    let Some(fx) = setup("monitoring_changes").await else {
        return;
    };
    let pool = &fx.t.pool;
    let on = json!({"library": "films", "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-603", on.clone()).await;
    let set_at = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
                "SELECT set_at FROM native_monitoring WHERE tmdb_id = 603",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let at = set_at(pool).await;
    put_ok(&fx, "movie-603", on.clone()).await;
    assert_eq!(set_at(pool).await, at);
    assert_eq!(bodies_of(pool, "title_added").await.len(), 1);
    assert_eq!(bodies_of(pool, "monitoring_changed").await.len(), 1);
    // Keys: the change granted, acquire's reads alone, another change of acquire, another area.
    let (named, key) = granted(
        &fx.st,
        "Monitor",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["monitoring"])])],
    )
    .await;
    let (reads, _) = granted(&fx.st, "Reads", vec![Grant::only(Area::Acquire, &[])]).await;
    let (imports, _) = granted(
        &fx.st,
        "Imports",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["imports"])])],
    )
    .await;
    let (library, _) = granted(&fx.st, "Library", vec![Grant::whole(Area::Library)]).await;
    // Who made a choice, as a key that does not read the settings sees them: the owner, not the
    // owner's address.
    let path = "/api/v1/titles/movie-603/monitoring";
    let (status, _, read) = call(
        &fx.app,
        "GET",
        path,
        &[("authorization", reads.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(first(&read)["setBy"], "user:Owner", "{read}");
    let off = json!({"library": "films", "changes": [{"monitored": false}]});
    for refused in [&reads, &imports, &library] {
        let (status, problem) = put_as(
            &fx.app,
            &[("authorization", refused.as_str())],
            "movie-603",
            &off,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    }
    let (status, _) = put_as(
        &fx.app,
        &[
            ("x-auth-request-email", "owner@example.com"),
            ("sec-fetch-site", "cross-site"),
        ],
        "movie-603",
        &off,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(rows(pool, 603).await, vec![(None, None, true)]);
    let (status, answer) = put_as(
        &fx.app,
        &[("authorization", named.as_str())],
        "movie-603",
        &off,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(rows(pool, 603).await, vec![(None, None, false)]);
    let actors: Vec<String> = sqlx::query_scalar(
        "SELECT actor FROM events WHERE kind = 'monitoring_changed' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        actors,
        vec![
            "user:owner@example.com".to_string(),
            format!("key:{key}:Monitor")
        ]
    );
    // The reads: a key of acquire reads the choice, and another key's name as `API key`; a key
    // of another area does not read it.
    let (status, _, read) = call(
        &fx.app,
        "GET",
        path,
        &[("authorization", reads.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(first(&read)["setBy"], "key:API key", "{read}");
    let (status, _, _) = call(
        &fx.app,
        "GET",
        path,
        &[("authorization", library.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Libraries that take no choice for a movie.
    let mut archived = native("movie", "Shelved", "movies-hd", None);
    archived["choices"]["displayName"] = json!("Shelved");
    let connected = json!({"kind": "movie", "choices": {"displayName": "Managed", "mode": "connected",
        "manager": "radarr", "profile": null, "visible": true}, "destinations": []});
    let music = json!({"kind": "music", "choices": {"displayName": "Albums", "mode": "catalog",
        "manager": null, "profile": null, "visible": true}, "destinations": []});
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition, archived)
         VALUES ('shelved', 'shelved', $1, true), ('managed', 'managed', $2, false),
                ('albums', 'albums', $3, false)",
    )
    .bind(archived)
    .bind(connected)
    .bind(music)
    .execute(pool)
    .await
    .unwrap();
    let events = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM events")
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let journaled = events(pool).await;
    for library in ["shelved", "managed", "albums", "series"] {
        let body = json!({"library": library, "changes": [{"monitored": true}]});
        let (status, problem) = put_as(&fx.app, &OWNER, "movie-605", &body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{library}: {problem}");
    }
    let body = json!({"library": "nowhere", "changes": [{"monitored": true}]});
    let (status, _) = put_as(&fx.app, &OWNER, "movie-605", &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Scopes the record does not list, and scopes a title of its kind cannot have.
    for (title, library, change) in [
        (
            "show-1396",
            "series",
            json!({"season": 7, "monitored": true}),
        ),
        (
            "show-1396",
            "series",
            json!({"season": 1, "episode": 9, "monitored": true}),
        ),
        (
            "show-1396",
            "series",
            json!({"episode": 2, "monitored": true}),
        ),
        (
            "movie-605",
            "films",
            json!({"season": 1, "monitored": true}),
        ),
    ] {
        let body = json!({"library": library, "changes": [change]});
        let (status, problem) = put_as(&fx.app, &OWNER, title, &body).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {problem}"
        );
    }
    assert_eq!(events(pool).await, journaled);
    assert!(rows(pool, 605).await.is_empty());
    assert!(rows(pool, 1396).await.is_empty());
    assert_eq!(title_id(pool, "movie", 605).await, None);
    assert_eq!(title_id(pool, "show", 1396).await, None);
    // A key's own answer names the owner's choice of the whole show as that key reads it.
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"monitored": true}]}),
    )
    .await;
    let (status, answer) = put_as(
        &fx.app,
        &[("authorization", named.as_str())],
        "show-1396",
        &json!({"library": "series", "changes": [{"season": 1, "monitored": false}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(first(&answer)["setBy"], "user:Owner", "{answer}");
    fx.t.drop_db().await;
}

/// Each scope reads one state: Unmonitored, Not released or Not aired, Missing, In Plex or
/// Unverified (current file unknown), Can be upgraded, Available. A quality profile that cannot
/// be read, and an archived library, give their reason.
#[tokio::test]
async fn each_scope_reads_its_wanted_state() {
    let Some(fx) = setup("monitoring_states").await else {
        return;
    };
    let pool = &fx.t.pool;
    let on = json!({"library": "films", "changes": [{"monitored": true}]});
    let nobody = view(&fx.app, "movie-603", "").await;
    assert_eq!(nobody["titleId"], Value::Null, "{nobody}");
    assert_eq!(first(&nobody)["monitored"].as_bool(), Some(false));
    assert_eq!(state_of(first(&nobody)), (Some("unmonitored"), None));
    for (title, state) in [
        ("movie-603", "missing"),
        ("movie-604", "unreleased"),
        ("movie-607", "unreleased"),
        ("movie-608", "missing"),
    ] {
        let answer = put_ok(&fx, title, on.clone()).await;
        assert_eq!(
            state_of(first(&answer)),
            (Some(state), None),
            "{title}: {answer}"
        );
    }
    // The section holds the movie and the show, and no file of either was read.
    pass(
        pool,
        &[
            item("603", "movie", "s1", 603, None),
            item("1396", "show", "s2", 1396, Some(81189)),
        ],
    )
    .await;
    let held = view(&fx.app, "movie-603", "").await;
    assert_eq!(
        state_of(first(&held)),
        (Some("inPlex"), Some(UNKNOWN)),
        "{held}"
    );
    // A file below the profile's cutoff, then one at it.
    file(
        pool,
        603,
        "s1",
        1,
        None,
        "Fixture.Film.1999.1080p.WEB-DL.x264-GRP",
    )
    .await;
    let below = view(&fx.app, "movie-603", "").await;
    assert_eq!(state_of(first(&below)), (Some("upgrade"), None), "{below}");
    file(
        pool,
        603,
        "s1",
        2,
        None,
        "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
    )
    .await;
    let at = view(&fx.app, "movie-603", "").await;
    assert_eq!(state_of(first(&at)), (Some("available"), None), "{at}");
    // Episodes: one with a file, one of the held show with no file read, one with no air date.
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"season": 1, "monitored": true}]}),
    )
    .await;
    file(
        pool,
        1396,
        "s2",
        3,
        Some((1, 1)),
        "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
    )
    .await;
    let show = view(&fx.app, "show-1396", "?season=1").await;
    let states: Vec<(i64, Option<&str>, Option<&str>)> = season(&show, 1)["episodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (state, reason) = state_of(e);
            (e["episode"].as_i64().unwrap(), state, reason)
        })
        .collect();
    assert_eq!(
        states,
        vec![
            (1, Some("available"), None),
            (2, Some("unverified"), Some(UNKNOWN)),
            (3, Some("unaired"), None)
        ],
        "{show}"
    );
    assert_eq!(season(&show, 1)["state"].as_str(), Some("unverified"));
    assert_eq!(season(&show, 2)["state"].as_str(), Some("unmonitored"));
    assert_eq!(first(&show)["state"].as_str(), Some("unverified"));
    // A quality profile that cannot be read: the file is held, the cutoff unknown.
    sqlx::query(
        "UPDATE defined_libraries SET definition = jsonb_set(definition, '{choices,profile}',
             '\"gone\"'), revision = revision + 1 WHERE id = 'films'",
    )
    .execute(pool)
    .await
    .unwrap();
    let lost = view(&fx.app, "movie-603", "").await;
    assert_eq!(
        first(&lost)["reason"].as_str(),
        Some("Quality profile unavailable"),
        "{lost}"
    );
    assert_eq!(
        state_of(first(&lost)),
        (Some("available"), Some("Quality profile unavailable"))
    );
    // An archived library is listed when asked for by name, with its reason.
    sqlx::query(
        "UPDATE defined_libraries SET archived = true, revision = revision + 1 WHERE id = 'films'",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(view(&fx.app, "movie-603", "").await["libraries"], json!([]));
    let shelved = view(&fx.app, "movie-603", "?library=films").await;
    assert_eq!(
        first(&shelved)["reason"].as_str(),
        Some("Library archived"),
        "{shelved}"
    );
    assert_eq!(first(&shelved)["monitored"].as_bool(), Some(true));
    fx.t.drop_db().await;
}

/// A title a manager holds keeps its manager's monitoring in the lists and on its page, whatever
/// a Native library chooses for it; the manager's record is never written.
#[tokio::test]
async fn a_connected_title_keeps_its_managers_monitoring() {
    let Some(fx) = setup("monitoring_connected").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
           VALUES ('movie:603', 'movie', 603, 'Fixture Film', 'fixture film', 1999);
         INSERT INTO libraries (id, name) VALUES ('managed', 'Managed films');
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
           SELECT 'radarr', 7, id, 'managed', false FROM titles WHERE tmdb_id = 603;",
    )
    .execute(pool)
    .await
    .unwrap();
    let listed = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            store::library_rows_for(&pool, "movie", None)
                .await
                .unwrap()
                .into_iter()
                .map(|r| (r.tmdb_id, r.monitored, r.library))
                .collect::<Vec<_>>()
        }
    };
    let before = listed(pool).await;
    assert_eq!(
        before,
        vec![(Some(603), Some(false), Some("Managed films".to_string()))]
    );
    let page = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    assert_eq!(page["library"]["monitored"], json!(false), "{page}");
    put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    assert_eq!(listed(pool).await, before);
    let after = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    assert_eq!(after["library"]["monitored"], json!(false), "{after}");
    let engine: bool =
        sqlx::query_scalar("SELECT monitored FROM title_engines WHERE engine = 'radarr'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(!engine);
    assert_eq!(bodies_of(pool, "title_added").await.len(), 0);
    fx.t.drop_db().await;
}

/// A title its manager gave to a Native library is that library's: its page names the library and
/// reads the library's monitoring, whatever the manager still lists. Before the move, and once it
/// is brought back, the title is its manager's.
#[tokio::test]
async fn a_moved_title_reads_its_library_not_its_old_manager() {
    let Some(fx) = setup("monitoring_moved").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
           VALUES ('movie:603', 'movie', 603, 'Fixture Film', 'fixture film', 1999);
         INSERT INTO libraries (id, name) VALUES ('managed', 'Managed films');
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
           SELECT 'radarr', 7, id, 'managed', false FROM titles WHERE tmdb_id = 603;",
    )
    .execute(pool)
    .await
    .unwrap();
    put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let facts = |page: &Value| {
        (
            page["library"]["ownLibrary"].as_str().map(str::to_string),
            page["library"]["monitored"].as_bool(),
        )
    };
    // Both read the same folder: Radarr holds the file, and so does the library. Radarr still
    // remembers the size it had before it was converted.
    sqlx::raw_sql(
        "UPDATE libraries SET section_key = 'films', integration = 'singularr' WHERE id = 'films';
         INSERT INTO libraries (id, name, kind, integration, section_key)
           VALUES ('films', 'Films', 'movie', 'singularr', 'films') ON CONFLICT (id) DO NOTHING;
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held, size_bytes,
                             edition_key, edition_label)
           SELECT t.id, x.library, x.engine, 7, 9, 'Fixture.Film.1999.1080p.mkv',
                  'Fixture.Film.1999.1080p', 'file', '{}', '{}', x.size, 'theatrical', 'Theatrical'
             FROM titles t, (VALUES ('managed', 'radarr', 900), ('films', 'singularr', 400))
                  AS x(library, engine, size) WHERE t.tmdb_id = 603;
         INSERT INTO title_editions (title_id, key, label, wanted, is_default, rank)
           SELECT id, 'theatrical', 'Theatrical', true, true, 0 FROM titles WHERE tmdb_id = 603;",
    )
    .execute(pool)
    .await
    .unwrap();
    let files = |page: &Value| -> Vec<(String, i64)> {
        let editions = page["library"]["editions"].as_array().unwrap().iter();
        editions
            .flat_map(|e| e["files"].as_array().unwrap())
            .map(|f| {
                (
                    f["manager"].as_str().unwrap().into(),
                    f["size"].as_i64().unwrap(),
                )
            })
            .collect()
    };
    let counted = async || -> Vec<(String, i64)> {
        sqlx::query_as("SELECT engine, size_bytes FROM counted_copies ORDER BY engine")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    let (theirs, ours) = (("radarr".to_string(), 900), ("singularr".to_string(), 400));
    let held = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    assert_eq!(facts(&held), (None, Some(false)), "{held}");
    assert_eq!(counted().await, [theirs.clone(), ours.clone()]);
    // Another manager's move, or a move to another kind, changes nothing for this title.
    sqlx::raw_sql(
        "INSERT INTO monitoring_transfers (target, manager, kind, titles, before_rows, after_rows)
           VALUES ('films', 'sonarr', 'movie', '{603}', '[]', '[]'),
                  ('films', 'radarr', 'show', '{603}', '[]', '[]');",
    )
    .execute(pool)
    .await
    .unwrap();
    let other = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    assert_eq!(facts(&other), (None, Some(false)), "{other}");
    // Radarr gives its movies to Films.
    sqlx::raw_sql(
        "INSERT INTO monitoring_transfers (target, manager, kind, titles, before_rows, after_rows)
           VALUES ('films', 'radarr', 'movie', '{603}', '[]', '[]');",
    )
    .execute(pool)
    .await
    .unwrap();
    let moved = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    assert_eq!(
        facts(&moved),
        (Some("films".to_string()), Some(true)),
        "{moved}"
    );
    // One file on the disk is one file on the page and in every total: the library's own.
    assert_eq!(files(&moved), std::slice::from_ref(&ours), "{moved}");
    assert_eq!(counted().await, [ours]);
    // The manager's record is only read.
    let engine: bool =
        sqlx::query_scalar("SELECT monitored FROM title_engines WHERE engine = 'radarr'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(!engine);
    // Brought back, the title is its manager's again.
    sqlx::raw_sql(
        "UPDATE monitoring_transfers SET restored_at = now() WHERE manager = 'radarr' AND kind = 'movie';",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE copies SET size_bytes = 900")
        .execute(pool)
        .await
        .unwrap();
    let back = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    assert_eq!(facts(&back), (None, Some(false)), "{back}");
    assert_eq!(files(&back), std::slice::from_ref(&theirs), "{back}");
    assert_eq!(counted().await, [theirs]);
    fx.t.drop_db().await;
}

/// Movies and Shows read the Native choice: a Native title nobody monitors is in the Unmonitored
/// view, and a monitored title the library does not hold names its library and reads Missing. The
/// movie index learns of a choice without anything else changing.
#[tokio::test]
async fn movies_and_shows_read_the_native_choice() {
    let Some(fx) = setup("monitoring_lists").await else {
        return;
    };
    let pool = &fx.t.pool;
    pass(
        pool,
        &[
            item("603", "movie", "s1", 603, None),
            item("605", "movie", "s1", 605, None),
            item("1396", "show", "s2", 1396, Some(81189)),
        ],
    )
    .await;
    let on = json!({"library": "films", "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-603", on.clone()).await;
    put_ok(&fx, "movie-606", on.clone()).await;
    let movies: Vec<(Option<i64>, Option<bool>, Option<String>)> =
        store::library_rows_for(pool, "movie", None)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.tmdb_id, r.monitored, r.library))
            .collect();
    assert!(
        movies.contains(&(Some(603), Some(true), Some("Cinema".to_string()))),
        "{movies:?}"
    );
    assert!(
        movies.contains(&(Some(605), Some(false), Some("Cinema".to_string()))),
        "{movies:?}"
    );
    assert!(
        movies.contains(&(Some(606), Some(true), Some("Films".to_string()))),
        "{movies:?}"
    );
    let table = get_ok(&fx.app, "/api/v1/library/movies").await;
    let unheld = table_rows(&table)
        .into_iter()
        .find(|r| r["id"] == "movie-606")
        .unwrap_or_else(|| panic!("{table}"));
    assert_eq!(
        (
            unheld["state"].as_str(),
            unheld["library"].as_str(),
            unheld["monitored"].as_bool()
        ),
        (Some("missing"), Some("Films"), Some(true))
    );
    let held = table_rows(&table)
        .into_iter()
        .find(|r| r["id"] == "movie-605")
        .unwrap();
    assert_eq!(
        (held["state"].as_str(), held["files"].clone()),
        (Some("inPlex"), Value::Null)
    );
    // The movie index: the Unmonitored view, scoped to the library, then after a choice.
    let worker = singularr::api::pages::spawn_movie_browse(fx.st.clone());
    let unmonitored = |app: axum::Router, expected: Vec<&'static str>| async move {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let page = get_ok(
                    &app,
                    "/api/v1/library/movies/browse?library=films&view=unmonitored",
                )
                .await;
                let ids: Vec<String> = table_rows(&page)
                    .into_iter()
                    .filter_map(|r| r["id"].as_str().map(str::to_string))
                    .collect();
                if page["ready"] == true && ids == expected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(75)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the Unmonitored view must list {expected:?}"));
    };
    unmonitored(fx.app.clone(), vec!["movie-605"]).await;
    let all = get_ok(&fx.app, "/api/v1/library/movies/browse?library=films").await;
    let mut ids: Vec<String> = table_rows(&all)
        .into_iter()
        .filter_map(|r| r["id"].as_str().map(str::to_string))
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["movie-603", "movie-605", "movie-606"]);
    // Watching the same movie and show in other destinations must not change
    // this library's views, its selection or the monitoring shown in a row.
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition)
         VALUES ('cinema', 'cinema', $1), ('drama', 'drama', $2)",
    )
    .bind(native("movie", "Cinema", "movies-hd", None))
    .bind(native("show", "Drama", "shows-hd", None))
    .execute(pool)
    .await
    .unwrap();
    put_ok(
        &fx,
        "movie-605",
        json!({"library": "cinema", "changes": [{"monitored": true}]}),
    )
    .await;
    let watching = "/api/v1/library/movies/browse?library=cinema&view=monitored";
    let scoped = get_ok(&fx.app, watching).await;
    assert_eq!(scoped["total"], 1);
    assert_eq!(table_rows(&scoped)[0]["monitored"], true);
    let cinema = &table_rows(&scoped)[0];
    assert_eq!(cinema["state"], "missing");
    assert_eq!(cinema["files"], 0);
    assert!(cinema["score"].is_null());
    let (reader, _) = granted(&fx.st, "Library", vec![Grant::whole(Area::Library)]).await;
    let restricted = |path: &'static str| {
        let app = fx.app.clone();
        let key = reader.clone();
        async move {
            let (status, _, body) =
                call(&app, "GET", path, &[("authorization", key.as_str())], None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let hidden =
        restricted("/api/v1/library/movies/browse?library=cinema&view=monitored&select=ids").await;
    assert_eq!(hidden["ids"], json!([]));
    assert_eq!(hidden["views"]["monitored"], 0);
    sqlx::query("INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,lane,
                   relative_path,release_name,name_source,parsed,held,mq_score,assessed_with)
         SELECT id,'s2','plex-a',id,740,'movies-hd','elsewhere.mkv','other','fixture','{}','{}',-100000,$1
         FROM titles WHERE tmdb_id=603 AND kind='movie'")
        .bind(format!("{}:fixture",&fx.st.policy.current().hash[..16])).execute(pool).await.unwrap();
    let visible = restricted("/api/v1/library/movies/browse?library=films").await;
    assert!(visible["libraryTotal"].as_i64().unwrap() > 0);
    assert_eq!(visible["views"]["below"], 0);
    assert!(
        table_rows(&visible)
            .iter()
            .all(|r| r["cutoffMet"].is_null())
    );
    let masked =
        restricted("/api/v1/library/movies/browse?library=films&view=below&select=ids").await;
    assert_eq!(masked["ids"], json!([]));
    assert!(
        table_rows(&visible)
            .iter()
            .all(|r| r["monitored"].is_null())
    );
    unmonitored(fx.app.clone(), vec!["movie-605"]).await;
    let scoped = get_ok(
        &fx.app,
        "/api/v1/library/movies/browse?library=films&view=unmonitored",
    )
    .await;
    assert_eq!(table_rows(&scoped)[0]["monitored"], false);
    put_ok(&fx, "movie-605", on).await;
    unmonitored(fx.app.clone(), vec![]).await;
    worker.abort();
    let _ = worker.await;
    // Shows: a show with one episode monitored is monitored; the library's list holds it.
    let shows = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            store::library_rows_for(&pool, "show", None)
                .await
                .unwrap()
                .into_iter()
                .map(|r| (r.tmdb_id, r.monitored))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(shows(pool).await, vec![(Some(1396), Some(false))]);
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "drama", "changes": [{"season": 1, "episode": 1, "monitored": true}]}),
    )
    .await;
    let watch = "/api/v1/library/shows/browse?library=drama&view=monitored&select=ids";
    let picked = get_ok(&fx.app, watch).await;
    assert_eq!(picked["ids"].as_array().unwrap().len(), 1);
    let wanted = "/api/v1/library/shows/browse?library=drama&view=wanted";
    let gap = get_ok(&fx.app, wanted).await;
    assert_eq!(gap["views"]["missing"], 1);
    assert_eq!(table_rows(&gap)[0]["state"], "missing");
    let private =
        restricted("/api/v1/library/shows/browse?library=drama&view=wanted&select=ids").await;
    assert_eq!(private["ids"], json!([]));
    assert_eq!(private["views"]["monitored"], 0);
    assert_eq!(private["episodes"], 0);
    assert_eq!(table_rows(&gap)[0]["episodes"], 1);
    assert_eq!(table_rows(&gap)[0]["have"], 0);
    assert_eq!(gap["total"], 1);
    assert_eq!(
        get_ok(&fx.app, &format!("{wanted}&select=ids")).await["ids"],
        picked["ids"]
    );
    let off = "/api/v1/library/shows/browse?library=series&view=unmonitored";
    assert_eq!(
        table_rows(&get_ok(&fx.app, off).await)[0]["monitored"],
        false
    );
    assert_eq!(get_ok(&fx.app, off).await["total"], 1);
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"season": 1, "episode": 1, "monitored": true}]}),
    )
    .await;
    assert_eq!(shows(pool).await, vec![(Some(1396), Some(true))]);
    let chosen = get_ok(&fx.app, &format!("{off}&select=ids")).await;
    assert_eq!(chosen["ids"], json!([]));
    assert_eq!(chosen["views"]["unmonitored"], 0);
    assert!(table_rows(&get_ok(&fx.app, off).await).is_empty());
    let scoped = get_ok(&fx.app, "/api/v1/library/shows?library=series").await;
    let listed: Vec<(Option<String>, Option<bool>)> = table_rows(&scoped)
        .into_iter()
        .map(|r| {
            (
                r["id"].as_str().map(str::to_string),
                r["monitored"].as_bool(),
            )
        })
        .collect();
    assert_eq!(listed, vec![(Some("show-1396".to_string()), Some(true))]);
    let block = get_ok(&fx.app, "/api/v1/library/shows/browse?library=series").await;
    assert_eq!(block["total"], 1);
    assert_eq!(table_rows(&block)[0]["id"], "show-1396");
    assert_eq!(table_rows(&block)[0]["monitored"], true);
    let below = "/api/v1/library/shows/browse?library=series&view=below&select=ids";
    sqlx::query("INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,lane,season_number,episode_numbers,
                    relative_path,release_name,name_source,parsed,held,mq_score,assessed_with)
         SELECT id,'s2','plex-a',id,741,'shows-hd',1,ARRAY[1,2],'test.mkv','test','fixture','{}','{}',-100000,$1
         FROM titles WHERE tmdb_id=1396 AND kind='show'")
        .bind(format!("{}:fixture",&fx.st.policy.current().hash[..16])).execute(pool).await.unwrap();
    assert_eq!(get_ok(&fx.app, below).await["total"], 1);
    assert_eq!(restricted(below).await["ids"], json!([]));
    sqlx::query("INSERT INTO titles(ext_key,kind,title,sort_title,tmdb_id) VALUES('duplicate','show','Duplicate','duplicate',1396)")
        .execute(pool).await.unwrap();
    assert_eq!(get_ok(&fx.app, watch).await["ids"], json!([]));
    let ambiguous = get_ok(&fx.app, below).await;
    assert_eq!(ambiguous["views"]["below"], 0);
    assert_eq!(ambiguous["ids"], json!([]));
    assert_eq!(get_ok(&fx.app, wanted).await["total"], 0);
    fx.t.drop_db().await;
}

/// The SQLSTATE of a statement that failed.
fn sqlstate<T>(result: Result<T, sqlx::Error>) -> Option<String> {
    let error = result.err()?;
    let code = error.as_database_error()?.code()?.into_owned();
    Some(code)
}

/// T4. A choice is of its library's kind in the database too: a show's choice in a movie library
/// is refused, and so is a change of a choice's kind or library (SQLSTATE 23514).
#[tokio::test]
async fn the_database_refuses_a_choice_of_another_kind() {
    let Some(fx) = setup("monitoring_kind_check").await else {
        return;
    };
    let pool = &fx.t.pool;
    let wrong = sqlx::query(
        "INSERT INTO native_monitoring (library_id, kind, tmdb_id, monitored, set_by)
         VALUES ('films', 'show', 1396, true, 'user:x')",
    )
    .execute(pool)
    .await;
    assert_eq!(sqlstate(wrong).as_deref(), Some("23514"));
    sqlx::query(
        "INSERT INTO native_monitoring (library_id, kind, tmdb_id, monitored, set_by)
         VALUES ('films', 'movie', 603, true, 'user:x')",
    )
    .execute(pool)
    .await
    .unwrap();
    for change in [
        "UPDATE native_monitoring SET kind = 'show' WHERE tmdb_id = 603",
        "UPDATE native_monitoring SET library_id = 'series' WHERE tmdb_id = 603",
    ] {
        let refused = sqlx::query(change).execute(pool).await;
        assert_eq!(sqlstate(refused).as_deref(), Some("23514"), "{change}");
    }
    assert_eq!(rows(pool, 603).await, vec![(None, None, true)]);
    assert!(rows(pool, 1396).await.is_empty());
    fx.t.drop_db().await;
}

/// T5. A request carries 1 to 500 changes: none, and 501 episodes of one season, are refused
/// whole; 500 are taken.
#[tokio::test]
async fn a_request_carries_one_to_five_hundred_changes() {
    let Some(fx) = setup("monitoring_bounds").await else {
        return;
    };
    let pool = &fx.t.pool;
    let episodes = |n: i64| -> Vec<Value> {
        (1..=n)
            .map(|e| json!({"season": 1, "episode": e, "monitored": true}))
            .collect()
    };
    for (title, library, changes) in [
        ("movie-603", "films", json!([])),
        ("show-1396", "series", json!(episodes(501))),
    ] {
        let body = json!({"library": library, "changes": changes});
        let (status, problem) = put_as(&fx.app, &OWNER, title, &body).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{title}: {problem}"
        );
        assert_eq!(
            (problem["code"].as_str(), problem["detail"].as_str()),
            (
                Some("singularr.invalid"),
                Some("Send from 1 to 500 changes.")
            ),
            "{title}"
        );
    }
    assert!(rows(pool, 603).await.is_empty() && rows(pool, 1396).await.is_empty());
    // A season of 500 episodes, each named once.
    sqlx::query("UPDATE metadata_cache SET fetched_at = now() - interval '30 days'")
        .execute(pool)
        .await
        .unwrap();
    let long: Vec<(i64, Option<&str>)> = (1..=500).map(|e| (e, Some("2008-01-20"))).collect();
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396/season/1"),
        200,
        &season_answer(1, &long),
    );
    let body = json!({"library": "series", "changes": episodes(500)});
    let (status, answer) = put_as(&fx.app, &OWNER, "show-1396", &body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(rows(pool, 1396).await.len(), 500);
    fx.t.drop_db().await;
}

/// T6. A change waits for a pass that holds the inventory, and is made once the pass commits.
#[tokio::test]
async fn a_change_waits_for_a_pass_that_holds_the_inventory() {
    let Some(fx) = setup("monitoring_waits").await else {
        return;
    };
    let pool = &fx.t.pool;
    // TMDB's record is read and kept first, so the change has nothing to wait for but the lock.
    view(&fx.app, "movie-605", "").await;
    let mut held = pool.begin().await.unwrap();
    store::lock_inventory(&mut held).await.unwrap();
    let app = fx.app.clone();
    let change = tokio::spawn(async move {
        let body = json!({"library": "films", "changes": [{"monitored": true}]});
        put_as(&app, &OWNER, "movie-605", &body).await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!change.is_finished(), "the change waits for the pass");
    assert!(rows(pool, 605).await.is_empty());
    held.commit().await.unwrap();
    let (status, answer) = tokio::time::timeout(Duration::from_secs(30), change)
        .await
        .expect("the change is made once the pass commits")
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(rows(pool, 605).await, vec![(None, None, true)]);
    fx.t.drop_db().await;
}

/// N2. A title whose identities conflict in the catalog is not monitored, and the answer says
/// which ids collide and where the match is corrected.
#[tokio::test]
async fn conflicting_identities_say_which_ids_collide() {
    let Some(fx) = setup("monitoring_conflicts").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, tvdb_id, title, sort_title, year) VALUES
           ('movie:tmdb:603', 'movie', 603, NULL, 'Fixture Film', 'fixture film', 1999),
           ('movie:603', 'movie', 603, NULL, 'Fixture Film', 'fixture film', 1999),
           ('show:tvdb:81189', 'show', 9999, 81189, 'Fixture Show', 'fixture show', 2008);",
    )
    .execute(pool)
    .await
    .unwrap();
    let way = "Correct the match in the media server or the manager.";
    for (title, library, detail) in [
        (
            "movie-603",
            "films",
            format!("2 titles in the catalog have TMDB ID 603. {way}"),
        ),
        (
            "show-1396",
            "series",
            format!("The catalog's show with TVDB ID 81189 has a different TMDB ID. {way}"),
        ),
    ] {
        let body = json!({"library": library, "changes": [{"monitored": true}]});
        let (status, problem) = put_as(&fx.app, &OWNER, title, &body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{title}: {problem}");
        assert_eq!(
            (problem["title"].as_str(), problem["detail"].as_str()),
            (Some("Conflicting titles"), Some(detail.as_str())),
            "{title}"
        );
    }
    assert!(rows(pool, 603).await.is_empty() && rows(pool, 1396).await.is_empty());
    assert!(bodies_of(pool, "monitoring_changed").await.is_empty());
    fx.t.drop_db().await;
}

/// N3. A change is not made when its answer cannot be read: the edition list is read before the
/// change, so one that cannot be read answers 500 with nothing written or journaled.
#[tokio::test]
async fn a_change_whose_answer_cannot_be_read_is_not_made() {
    let Some(fx) = setup("monitoring_unreadable_editions").await else {
        return;
    };
    let pool = &fx.t.pool;
    // A folder where the edition list should be: it cannot be read.
    let unreadable = routes::router(state_on(
        pool,
        Journal::new(),
        &[
            ("SINGULARR_TMDB_TOKEN", "test-token"),
            ("SINGULARR_EDITIONS", env!("CARGO_MANIFEST_DIR")),
        ],
        fx.recorded.clone(),
    ));
    let journaled = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM events")
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let before = journaled(pool).await;
    let body = json!({"library": "films", "changes": [{"monitored": true}]});
    let (status, problem) = put_as(&unreadable, &OWNER, "movie-603", &body).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{problem}");
    assert!(rows(pool, 603).await.is_empty());
    assert_eq!(title_id(pool, "movie", 603).await, None);
    assert_eq!(journaled(pool).await, before);
    fx.t.drop_db().await;
}

/// N6. TMDB's title is kept cleaned of control characters and cut at 500 characters, in the
/// catalog and the journal; a title with nothing left is named by its TMDB ID.
#[tokio::test]
async fn a_title_from_tmdb_is_cleaned_and_cut_where_it_is_kept() {
    let Some(fx) = setup("monitoring_title_cleaned").await else {
        return;
    };
    let pool = &fx.t.pool;
    let long = format!("Fixture\u{7}\tBell\n{}", "x".repeat(600));
    for (tmdb, title) in [(609, long.as_str()), (610, "\u{1b}\u{7}")] {
        fx.recorded.answer(
            Method::Get,
            &format!("{TMDB}/movie/{tmdb}?"),
            200,
            &movie_answer(tmdb, title, None),
        );
        put_ok(
            &fx,
            &format!("movie-{tmdb}"),
            json!({"library": "films", "changes": [{"monitored": true}]}),
        )
        .await;
    }
    let kept = format!("Fixture Bell {}", "x".repeat(487));
    let stored: Vec<(Option<i64>, String)> =
        sqlx::query_as("SELECT tmdb_id, title FROM titles ORDER BY tmdb_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        stored,
        vec![
            (Some(609), kept.clone()),
            (Some(610), "TMDB 610".to_string())
        ]
    );
    for kind in ["title_added", "monitoring_changed"] {
        let titles: Vec<Option<String>> = bodies_of(pool, kind)
            .await
            .iter()
            .map(|b| b["title"].as_str().map(str::to_string))
            .collect();
        assert_eq!(
            titles,
            vec![Some(kept.clone()), Some("TMDB 610".to_string())],
            "{kind}"
        );
    }
    fx.t.drop_db().await;
}

#[tokio::test]
async fn movie_backlog_keeps_libraries_separate_through_arrival_gaps_and_restart() {
    let Some(fx) = setup("movie_backlog").await else {
        return;
    };
    let pool = &fx.t.pool;
    let backlog = "/api/v1/acquire/backlog?library=films";
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('second','second',$1)",
    )
    .bind(native("movie", "Second", "movies-uhd", None))
    .execute(pool)
    .await
    .unwrap();
    for (library, id, on) in [
        ("films", 603, true),
        ("films", 604, true),
        ("films", 607, true),
        ("films", 608, true),
        ("second", 603, false),
        ("second", 604, true),
    ] {
        put_ok(
            &fx,
            &format!("movie-{id}"),
            json!({"library":library,"changes":[{"monitored":on}]}),
        )
        .await;
    }
    // Same display name, separate provider identities. An off choice never
    // drops the movie and never stands for a permanent list exclusion.
    sqlx::query("UPDATE titles SET title='Twins' WHERE tmdb_id IN (603,604)")
        .execute(pool)
        .await
        .unwrap();
    let (key, _) = granted(
        &fx.st,
        "Older grants",
        vec![Grant::whole(Area::Acquire), Grant::whole(Area::Library)],
    )
    .await;
    assert_eq!(
        call(
            &fx.app,
            "GET",
            backlog,
            &[("authorization", key.as_str())],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &fx.app,
            "GET",
            "/api/v1/acquire/backlog?library=series",
            &OWNER,
            None
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    // Without a name the library with the most monitored titles opens, not the first by name.
    for (kind, route, library) in [
        ("movie", "backlog", "films"),
        ("show", "series-backlog", "series"),
    ] {
        sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition) VALUES ($1,$1,$2)")
            .bind(format!("empty-{kind}"))
            .bind(native(kind, "A library without titles", "movies-uhd", None))
            .execute(pool)
            .await
            .unwrap();
        if kind == "show" {
            put_ok(
                &fx,
                "show-1396",
                json!({"library":"series","changes":[{"monitored":true}]}),
            )
            .await;
        }
        let first = get_ok(&fx.app, &format!("/api/v1/acquire/{route}")).await;
        assert_eq!(
            first["libraries"].as_array().unwrap()[0]["id"],
            format!("empty-{kind}"),
            "{first}"
        );
        assert_eq!(first["library"], library, "{first}");
    }
    let sent = fx.recorded.calls_sent().len();
    let report = get_ok(&fx.app, backlog).await;
    let find = |v: &Value, id: i64| {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["tmdb"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(find(&report, 603)["state"], "missing", "{report}");
    assert_eq!(find(&report, 604)["state"], "unreleased");
    assert_eq!(find(&report, 607)["state"], "unreleased");
    assert_eq!(find(&report, 608)["state"], "missing");
    let twins = get_ok(&fx.app, &format!("{backlog}&q=twins")).await;
    assert_eq!(twins["rows"].as_array().unwrap().len(), 2);
    let second = "/api/v1/acquire/backlog?library=second";
    assert_eq!(
        find(&get_ok(&fx.app, second).await, 603)["state"],
        "unmonitored"
    );
    let mut extended = item("after", "movie", "s1", 603, None);
    extended.edition = Some("Extended".into());
    let mut theatrical = extended.clone();
    theatrical.edition = None;
    theatrical.rating_key = "before".into();
    pass(pool, &[extended, theatrical]).await;
    let arrived = get_ok(&fx.app, backlog).await;
    let preview = get_ok(
        &fx.app,
        &format!("{backlog}&list=603,604,603,605,606&exclude=605"),
    )
    .await;
    let checks = preview["list"].as_array().unwrap();
    assert_eq!(checks.len(), 4);
    assert_eq!(checks[0]["outcome"], "Listed in Plex");
    assert_eq!(checks[1]["outcome"], "Already monitored");
    assert_eq!(checks[2]["outcome"], "Excluded from this preview");
    assert_eq!(checks[3]["outcome"], "Review before adding");
    let other = get_ok(&fx.app, &format!("{second}&list=603")).await;
    assert_eq!(other["list"][0]["outcome"], "Monitoring off");
    assert_eq!(get_ok(&fx.app, backlog).await["rows"], arrived["rows"]);
    assert_eq!(find(&arrived, 603)["state"], "inPlex");
    assert!(find(&arrived, 603)["lastSearch"].is_null());
    pass(pool, &[]).await;
    let restart = routes::router(fx.st.clone());
    assert_eq!(
        find(&get_ok(&restart, backlog).await, 603)["state"],
        "missing"
    );
    assert_eq!(
        find(&get_ok(&restart, second).await, 603)["state"],
        "unmonitored"
    );
    sqlx::query("UPDATE metadata_cache SET fetched_at=now()-interval '30 days'")
        .execute(pool)
        .await
        .unwrap();
    let stale = get_ok(&restart, backlog).await;
    assert!(find(&stale, 603)["state"].is_null());
    let unsafe_label = "https://fixture.invalid/?token=PRIVATE";
    sqlx::query("UPDATE titles SET title=$1 WHERE tmdb_id=603")
        .bind(unsafe_label)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO events(kind,subject_type,subject_id,actor,body) VALUES ('search_decided','title','603','owner',$1)")
        .bind(json!({"kind":"movie","tmdb_id":603,"library":"films","edition":unsafe_label,
            "reason":{"label":unsafe_label},"action":unsafe_label,"not_sent":unsafe_label}))
        .execute(pool).await.unwrap();
    let guarded = get_ok(&restart, &format!("{backlog}&list=603")).await;
    assert!(!guarded.to_string().contains("PRIVATE"));
    assert_eq!(
        find(&guarded, 603)["lastSearch"]["reason"],
        "Label withheld"
    );
    assert_eq!(guarded["list"][0]["title"], "Label withheld");
    assert_eq!(fx.recorded.calls_sent().len(), sent);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn series_calendar_tracks_delays_specials_overrides_and_conflicting_orders() {
    use singularr::catalog::model::TitleKind;
    use singularr::metadata::{records, store as cache};
    let Some(fx) = setup("series_calendar").await else {
        return;
    };
    let pool = &fx.t.pool;
    let route = "/api/v1/acquire/series-backlog?library=series";
    let (key, _) = granted(
        &fx.st,
        "Calendar key",
        vec![Grant::whole(Area::Acquire), Grant::whole(Area::Library)],
    )
    .await;
    assert_eq!(
        call(
            &fx.app,
            "GET",
            route,
            &[("authorization", key.as_str())],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let source = fx.st.metadata.records(pool);
    let title = records::localized(
        &records::title_path(TitleKind::Show, 1396),
        &source.language,
    );
    let season = |n| records::localized(&records::season_path(1396, n), &source.language);
    let mut info: Value = serde_json::from_str(&fixture("tmdb_tv_1396.json")).unwrap();
    info["seasons"][0]["episode_count"] = json!(2);
    info["seasons"][1]["episode_count"] = json!(4);
    info["status"] = json!("Returning Series");
    let mut recorded: Value = serde_json::from_str(&season_answer(
        1,
        &[
            (1, Some(&day(-10))),
            (2, Some(&day(-5))),
            (3, Some(&day(10))),
            (4, None),
        ],
    ))
    .unwrap();
    cache::put(pool, &title, Some(&info)).await.unwrap();
    cache::put(pool, &season(1), Some(&recorded)).await.unwrap();
    put_ok(&fx,"show-1396",json!({"library":"series","changes":[{"monitored":true},{"season":1,"episode":2,"monitored":false}]})).await;
    view(&fx.app, "show-1396", "?season=0").await;
    let sent = fx.recorded.calls_sent().len();
    let original = rows(pool, 1396).await;
    let initial = get_ok(&fx.app, route).await;
    let eps = &initial["episodes"];
    assert_eq!(initial["season"], 1, "{initial}");
    assert_eq!(eps[0]["state"], "missing", "{initial}");
    assert_eq!(eps[1]["source"], "Episode override");
    assert_eq!(eps[1]["state"], "unmonitored");
    assert_eq!(eps[2]["state"], "unaired");
    assert_eq!(eps[3]["state"], "unaired");
    let specials = get_ok(&fx.app, &format!("{route}&season=0")).await;
    assert_eq!(specials["episodes"][0]["monitored"], false, "{specials}");
    // A delay and a late airing cross in opposite directions. A new season
    // inherits the series choice even before its first episode airs.
    recorded["episodes"][0]["air_date"] = json!(day(6));
    recorded["episodes"][2]["air_date"] = json!(day(-2));
    info["seasons"]
        .as_array_mut()
        .unwrap()
        .push(json!({"season_number":3,"episode_count":1,"air_date":day(80)}));
    info["status"] = json!("On hiatus");
    let future: Value = serde_json::from_str(&season_answer(3, &[(1, Some(&day(80)))])).unwrap();
    cache::put(pool, &title, Some(&info)).await.unwrap();
    cache::put(pool, &season(1), Some(&recorded)).await.unwrap();
    cache::put(pool, &season(3), Some(&future)).await.unwrap();
    let restart = routes::router(fx.st.clone());
    let delayed = get_ok(&restart, route).await;
    assert_eq!(delayed["status"], "On hiatus");
    assert_eq!(delayed["episodes"][0]["state"], "unaired");
    assert_eq!(delayed["episodes"][1]["monitored"], false);
    assert_eq!(delayed["episodes"][2]["state"], "missing");
    let next = get_ok(&restart, &format!("{route}&season=3")).await;
    assert_eq!(next["episodes"][0]["monitored"], true);
    assert_eq!(next["episodes"][0]["state"], "unaired");
    // A double episode is one file of each of the two exact slots. Its
    // existence says nothing about the rest of the pack.
    pass(pool, &[item("1396", "show", "s2", 1396, None)]).await;
    file(
        pool,
        1396,
        "s2",
        123,
        Some((1, 1)),
        "Breaking.Bad.S01E01E02.1080p.WEB-DL.x265-GRP",
    )
    .await;
    sqlx::query("UPDATE copies SET episode_numbers='{1,2}' WHERE engine_file_id=123")
        .execute(pool)
        .await
        .unwrap();
    let held = get_ok(&restart, route).await;
    assert_eq!(held["verified"], 2, "{held}");
    assert_eq!(held["episodes"][0]["copies"], 1);
    assert_eq!(held["episodes"][1]["state"], "unmonitored");
    assert_eq!(held["episodes"][2]["state"], "unverified");
    // Alternate order, duplicate identity, then absolute numbering with a
    // now absent ordinal. The saved exception must stay visible throughout.
    for (first, second, number) in [(60102, 60101, 2), (60102, 60102, 2), (60101, 60102, 102)] {
        recorded["episodes"][0]["id"] = json!(first);
        recorded["episodes"][1]["id"] = json!(second);
        recorded["episodes"][1]["episode_number"] = json!(number);
        cache::put(pool, &season(1), Some(&recorded)).await.unwrap();
        let review = get_ok(&restart, route).await;
        assert!(review["reason"].is_string(), "{review}");
        let current = review["episodes"].as_array().unwrap();
        assert!(current.iter().all(|e| e["state"].is_null()));
        assert!(current.iter().any(|e| e["number"] == 2
            && e["monitored"] == false
            && e["source"] == "Episode override"));
    }
    sqlx::query("UPDATE metadata_cache SET fetched_at=now()-interval '8 days'")
        .execute(pool)
        .await
        .unwrap();
    let old = get_ok(&restart, route).await;
    assert!(old["reason"].is_string());
    assert_eq!(old["episodes"][0]["number"], 2);
    assert_eq!(rows(pool, 1396).await, original);
    assert_eq!(fx.recorded.calls_sent().len(), sent);
    fx.t.drop_db().await;
}

/// A title's own quality profile and folder in one library: chosen by the owner, or the profile by
/// a key that may change monitoring; read by every answer; journaled once; gone when it follows the
/// library again or leaves it.
#[tokio::test]
async fn a_title_has_a_profile_and_a_folder_of_its_own() {
    let Some(fx) = setup("monitoring_own").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::query(
        "UPDATE defined_libraries SET revision=revision+1,
            definition=jsonb_set(definition,'{destinations}',$1) WHERE id='films'",
    )
    .bind(json!([{"root": "/media", "relative": "Films"}, {"root": "/media", "relative": "Films 4K"}]))
    .execute(pool)
    .await
    .unwrap();
    put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let put = |headers: Vec<(String, String)>, body: Value| {
        let app = fx.app.clone();
        async move {
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(n, v)| (n.as_str(), v.as_str()))
                .collect();
            let path = "/api/v1/titles/movie-603/profile";
            let (status, _, answer) =
                call(&app, "PUT", path, &headers, Some(&body.to_string())).await;
            (status, answer)
        }
    };
    let owner = || vec![(OWNER[0].0.to_string(), OWNER[0].1.to_string())];
    let before = view(&fx.app, "movie-603", "").await;
    let choices: Vec<&str> = before["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(choices, ["movies-hd", "movies-uhd"], "{before}");
    let row = first(&before);
    assert_eq!(
        (&row["profile"], &row["ownProfile"], &row["folders"]),
        (
            &json!("movies-hd"),
            &json!(false),
            &json!(["/media/Films", "/media/Films 4K"])
        )
    );

    let own = json!({"library": "films", "profile": "movies-uhd", "folder": "/media/Films 4K"});
    for _ in 0..2 {
        let (status, answer) = put(owner(), own.clone()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let row = first(&answer);
        assert_eq!(
            (
                &row["profile"],
                &row["libraryProfile"],
                &row["ownProfile"],
                &row["ownFolder"]
            ),
            (
                &json!("movies-uhd"),
                &json!("movies-hd"),
                &json!(true),
                &json!("/media/Films 4K")
            )
        );
    }
    let journal = bodies_of(pool, "title_profile_changed").await;
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0]["after"]["label"], "Movies UHD", "{journal:?}");

    for wrong in [
        json!({"library": "films", "profile": "shows-hd"}),
        json!({"library": "films", "folder": "/media/Elsewhere"}),
    ] {
        let (status, answer) = put(owner(), wrong).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    let (status, _) = put(owner(), json!({"library": "series", "profile": null})).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A key changes the profile, reads no folder and cannot choose one.
    let (key, _) = granted(
        &fx.st,
        "Monitor",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["monitoring"])])],
    )
    .await;
    let bearer = || vec![("authorization".to_string(), key.clone())];
    let (status, _) = put(bearer(), own.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, answer) = put(bearer(), json!({"library": "films", "profile": null})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let row = first(&answer);
    assert_eq!(row["profile"], "movies-hd");
    assert!(row.get("folders").is_none() && row.get("ownFolder").is_none());
    let kept: Vec<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT profile,folder_relative FROM native_title_profiles")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(kept, [(None, Some("Films 4K".to_string()))]);

    // Out of the library, it leaves nothing behind.
    let (status, _, answer) = call(
        &fx.app,
        "DELETE",
        "/api/v1/titles/movie-603/monitoring?library=films",
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM native_title_profiles")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(kept, 0);
    fx.t.drop_db().await;
}

/// The editions of a movie a library wants (#732): any until some are chosen; each with its own
/// state; read by key, name or alias, one of its own kept by its words; journaled once; a key that
/// may change monitoring can choose them; gone when the movie leaves the library.
#[tokio::test]
async fn a_library_wants_a_movie_in_several_editions() {
    let Some(fx) = setup("monitoring_editions").await else {
        return;
    };
    let pool = &fx.t.pool;
    let path = "/api/v1/titles/movie-603/monitoring/editions";
    let put = async |header: (&str, &str), path: &str, library: &str, names: Value| {
        let body = json!({"library": library, "editions": names}).to_string();
        let (status, _, answer) = call(&fx.app, "PUT", path, &[header], Some(&body)).await;
        (status, answer)
    };
    let owner = OWNER[0];
    let (status, answer) = put(owner, path, "films", json!(["extended"])).await;
    assert_eq!(
        (status, &answer["title"]),
        (StatusCode::CONFLICT, &json!("Not in this library")),
        "{answer}"
    );
    put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    file(
        pool,
        603,
        "s1",
        1,
        None,
        "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
    )
    .await;
    let listed = |answer: &Value| -> Vec<(String, bool, bool, Option<String>)> {
        first(answer)["editions"]
            .as_array()
            .unwrap_or_else(|| panic!("{answer}"))
            .iter()
            .map(|e| {
                (
                    e["key"].as_str().unwrap().to_string(),
                    e["wanted"].as_bool().unwrap(),
                    e["held"].as_bool().unwrap(),
                    e["state"].as_str().map(str::to_string),
                )
            })
            .collect()
    };
    let row = |key: &str, wanted: bool, held: bool, state: Option<&str>| {
        (key.to_string(), wanted, held, state.map(str::to_string))
    };
    let before = view(&fx.app, "movie-603", "").await;
    assert!(
        before["editions"].as_array().unwrap().len() > 10,
        "{before}"
    );
    assert_eq!(
        listed(&before),
        [row("theatrical", false, true, Some("available"))]
    );
    assert_eq!(state_of(first(&before)), (Some("available"), None));

    // The one held is at its target; the two others are missing, and so is the movie.
    let names = json!([
        "theatrical",
        " Director's Cut",
        "Ulysses Cut",
        "directors-cut"
    ]);
    for _ in 0..2 {
        let (status, answer) = put(owner, path, "films", names.clone()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let mut rows = listed(&answer);
        rows.sort();
        assert_eq!(
            rows,
            [
                row("directors-cut", true, false, Some("missing")),
                row("other:ulysses-cut", true, false, Some("missing")),
                row("theatrical", true, true, Some("available")),
            ]
        );
        assert_eq!(state_of(first(&answer)), (Some("missing"), None));
    }
    let journal = bodies_of(pool, "title_editions_changed").await;
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0]["before"], json!([]), "{journal:?}");
    assert_eq!(journal[0]["after"].as_array().unwrap().len(), 3);
    // The title's page lists what is missing beside the file it has.
    let page = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    let missing: Vec<&str> = page["library"]["editions"]
        .as_array()
        .unwrap_or_else(|| panic!("{page}"))
        .iter()
        .filter(|e| e["wanted"] == true && e["files"].as_array().is_some_and(Vec::is_empty))
        .map(|e| e["key"].as_str().unwrap())
        .collect();
    assert_eq!(missing.len(), 2, "{page}");

    let many: Vec<String> = (0..13).map(|n| format!("Cut {n}")).collect();
    for wrong in [
        json!(["!!!"]),
        json!(["other:made-up"]),
        json!(["x".repeat(61)]),
        json!(many),
    ] {
        let (status, answer) = put(owner, path, "films", wrong).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    let show = "/api/v1/titles/show-1396/monitoring/editions";
    let (status, _) = put(owner, show, "series", json!([])).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = put(owner, path, "series", json!([])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = put(owner, path, "nowhere", json!([])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A key: refused without the change; with it, one edition is chosen by its key.
    let auth = "authorization";
    let (reads, _) = granted(&fx.st, "Reads", vec![Grant::whole(Area::Library)]).await;
    let (status, _) = put((auth, &reads), path, "films", json!([])).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let monitoring = vec![Grant::only(Area::Acquire, &[(SINGULARR, &["monitoring"])])];
    let (key, _) = granted(&fx.st, "Monitor", monitoring).await;
    let (status, answer) = put((auth, &key), path, "films", json!(["other:ulysses-cut"])).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let mut rows = listed(&answer);
    rows.sort();
    assert_eq!(
        rows,
        [
            row("other:ulysses-cut", true, false, Some("missing")),
            row("theatrical", false, true, None),
        ]
    );

    let gone = "/api/v1/titles/movie-603/monitoring?library=films";
    let (status, _, answer) = call(&fx.app, "DELETE", gone, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM native_title_editions")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(kept, 0);
    fx.t.drop_db().await;
}
