//! What the catalog reads itself of the titles no manager holds, and the days its calendar shows of
//! what a library here monitors. TMDB and Sonarr answer from the test.

use super::native_monitoring::{
    OWNER, TMDB, file, item, movie_answer, pass, put_ok, setup, setup_with,
};
use super::*;
use serde_json::{Value, json};
use singularr::catalog::facts::{self, Read};
use singularr::catalog::store;

fn day(offset: i64) -> String {
    (chrono::Utc::now().date_naive() + chrono::TimeDelta::days(offset)).to_string()
}

/// A show that runs: its first season long over, its second one on now.
fn show(tmdb: i64, name: &str) -> (String, String) {
    let episode = |n: i64, at: i64| {
        json!({"id": tmdb * 100 + n, "episode_number": n, "season_number": 2,
            "name": format!("Part {n}"), "air_date": day(at)})
    };
    let title = json!({"id": tmdb, "name": name, "original_name": name, "original_language": "ko",
        "first_air_date": "2020-03-01", "last_air_date": day(-7), "status": "Returning Series",
        "genres": [{"id": 10765, "name": "Sci-Fi & Fantasy"}, {"id": 18, "name": "Drama"}],
        "networks": [{"id": 7, "name": "Fixture Channel"}], "poster_path": "/show.jpg",
        "backdrop_path": "/show-wide.jpg", "vote_average": 7.5, "vote_count": 40,
        "external_ids": {"tvdb_id": tmdb + 1, "imdb_id": format!("tt{}", 8_000_000 + tmdb)},
        "last_episode_to_air": episode(1, -7), "next_episode_to_air": episode(2, 3),
        "seasons": [
            {"season_number": 0, "episode_count": 1, "air_date": "2020-05-01"},
            {"season_number": 1, "episode_count": 8, "air_date": "2020-03-01"},
            {"season_number": 2, "episode_count": 3, "air_date": day(-7)}]});
    let season = json!({"id": tmdb * 10, "season_number": 2, "name": "Season 2",
        "air_date": day(-7), "episodes": [episode(1, -7), episode(2, 3), episode(3, 10)]});
    (title.to_string(), season.to_string())
}

async fn row(pool: &sqlx::PgPool, tmdb: i64) -> Value {
    sqlx::query_scalar("SELECT to_jsonb(t) FROM titles t WHERE tmdb_id = $1")
        .bind(tmdb)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The calendar over the coming two weeks and the last ones: day, title, what comes, its state.
async fn calendar(app: &axum::Router) -> Vec<(String, String, String, String)> {
    let path = format!("/api/v1/calendar?from={}&to={}", day(-10), day(12));
    let (status, _, answer) = call(app, "GET", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            let what = match i["release"].as_str() {
                Some(release) => release.to_string(),
                None => format!("{}x{}", i["episode"]["season"], i["episode"]["number"]),
            };
            let text = |v: &Value| v.as_str().unwrap().to_string();
            (
                text(&i["date"]),
                text(&i["title"]["title"]),
                what,
                text(&i["state"]),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_title_without_a_manager_gets_its_facts_and_the_calendar_its_days() {
    let sonarr = [("SONARR_URL", SONARR), ("SONARR_API_KEY", "fixture")];
    let Some(fx) = setup_with("title_facts", &sonarr).await else {
        return;
    };
    let pool = &fx.t.pool;
    let answer = |path: &str, body: &str| {
        fx.recorded
            .answer(Method::Get, &format!("{TMDB}{path}"), 200, body);
    };
    // A movie on its way: in theaters a month ago, on disc soon.
    let dates = (day(-30), vec![(3, day(-30)), (4, day(5)), (5, day(200))]);
    answer(
        "/movie/901?",
        &movie_answer(901, "Pier Lights", Some(dates)),
    );
    for (tmdb, name) in [(902, "Harbor Watch"), (903, "Night Ferry")] {
        let (title, season) = show(tmdb, name);
        answer(&format!("/tv/{tmdb}?"), &title);
        answer(&format!("/tv/{tmdb}/season/2"), &season);
    }
    // Sonarr holds Night Ferry and lists its episode of the week; the library here watches it too.
    fx.recorded.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/calendar"),
        200,
        &json!([{"seriesId": 50, "seasonNumber": 2, "episodeNumber": 2, "title": "Part 2",
            "airDate": day(3), "airDateUtc": format!("{}T20:00:00Z", day(3)), "hasFile": false,
            "monitored": true}])
        .to_string(),
    );
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('sonarr', 'sonarr') ON CONFLICT DO NOTHING;
         INSERT INTO libraries (id, name, kind, integration) VALUES ('sonarr', 'Shows', 'show', 'sonarr');
         INSERT INTO titles (id, ext_key, kind, title, sort_title, tmdb_id, tvdb_id) VALUES
           (9001, 'movie:tmdb:603', 'movie', 'The Matrix', 'matrix', 603, NULL),
           (9002, 'movie:tmdb:901', 'movie', 'Pier Lights', 'pier lights', 901, NULL),
           (9003, 'show:tmdb:902', 'show', 'Harbor Watch', 'harbor watch', 902, NULL),
           (9004, 'show:tvdb:904', 'show', 'Night Ferry', 'night ferry', 903, 904),
           (9005, 'movie:tmdb:999', 'movie', 'Unanswered', 'unanswered', 999, NULL);
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
           VALUES ('sonarr', 50, 9004, 'sonarr', true);",
    )
    .execute(pool)
    .await
    .unwrap();
    put_ok(
        &fx,
        "movie-901",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    for show in ["show-902", "show-903"] {
        put_ok(
            &fx,
            show,
            json!({"library": "series", "changes": [{"monitored": true}]}),
        )
        .await;
    }

    // Four titles are read. The one TMDB gives no answer for holds up no other.
    let read = facts::pass(pool, &fx.st.metadata).await.unwrap();
    assert_eq!(
        read,
        Read {
            titles: 4,
            refused: 1,
            more: false
        }
    );

    // A title no manager holds has TMDB's word on it, in the words the managers use.
    let matrix = row(pool, 603).await;
    for (fact, value) in [
        (
            "poster_url",
            json!("https://image.tmdb.org/t/p/original/matrix.jpg"),
        ),
        ("genres", json!(["Action", "Science Fiction"])),
        ("runtime_minutes", json!(136)),
        ("certification", json!("R")),
        ("studio", json!("Warner Bros. Pictures")),
        ("collection", json!("The Matrix Collection")),
        ("collection_tmdb_id", json!(2344)),
        ("status", json!("released")),
        ("original_language", json!("English")),
        ("year", json!(1999)),
    ] {
        assert_eq!(matrix[fact], value, "{fact}");
    }
    assert_eq!(row(pool, 901).await["status"], "inCinemas");
    let watch = row(pool, 902).await;
    assert_eq!(
        watch["genres"],
        json!(["Science Fiction", "Fantasy", "Drama"])
    );
    assert_eq!(watch["status"], "continuing");
    assert_eq!(watch["network"], "Fixture Channel");
    assert_eq!(watch["original_language"], "Korean");
    assert_eq!(watch["tvdb_id"], 903);
    assert!(watch["next_airing"].as_str().unwrap().starts_with(&day(3)));
    let seasons: Vec<(i32, i32, i32)> = sqlx::query_as(
        "SELECT season_number, episode_count, total_episode_count FROM seasons
         WHERE title_id = 9003 ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(seasons, [(0, 1, 1), (1, 8, 8), (2, 1, 3)]);
    // The manager's title keeps the manager's word, though its days were read.
    assert_eq!(row(pool, 903).await["poster_url"], Value::Null);
    // What nobody here watches is not stored as a full record.
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT key FROM metadata_cache WHERE key LIKE '/movie/603%'")
            .fetch_all(pool)
            .await
            .unwrap();
    assert!(stored.is_empty(), "{stored:?}");

    // The calendar: Night Ferry's second part once, from Sonarr with its hour; the rest from here.
    let line = |at: i64, title: &str, what: &str, state: &str| {
        (
            day(at),
            title.to_string(),
            what.to_string(),
            state.to_string(),
        )
    };
    let mut expected = vec![
        line(-7, "Harbor Watch", "2x1", "missing"),
        line(-7, "Night Ferry", "2x1", "missing"),
        line(3, "Harbor Watch", "2x2", "unaired"),
        line(3, "Night Ferry", "2x2", "unaired"),
        line(5, "Pier Lights", "digital", "unreleased"),
        line(10, "Harbor Watch", "2x3", "unaired"),
        line(10, "Night Ferry", "2x3", "unaired"),
    ];
    let listed = calendar(&fx.app).await;
    let mut sorted = listed.clone();
    sorted.sort();
    expected.sort();
    assert_eq!(sorted, expected);

    // An episode turned off leaves the calendar, and nothing is asked twice in a day.
    put_ok(
        &fx,
        "show-902",
        json!({"library": "series",
            "changes": [{"season": 2, "episode": 3, "monitored": false}]}),
    )
    .await;
    assert_eq!(calendar(&fx.app).await.len(), expected.len() - 1);
    let again = facts::pass(pool, &fx.st.metadata).await.unwrap();
    assert_eq!(again, Read::default());

    // Once Sonarr lets the show go, its facts are read too.
    sqlx::query("DELETE FROM title_engines WHERE title_id = 9004")
        .execute(pool)
        .await
        .unwrap();
    let read = facts::pass(pool, &fx.st.metadata).await.unwrap();
    assert_eq!(read.titles, 1);
    assert_eq!(
        row(pool, 903).await["poster_url"],
        "https://image.tmdb.org/t/p/original/show.jpg"
    );
    fx.t.drop_db().await;
}

/// What the lists say of the show's episodes: with a file, of how many, and its profile.
async fn counted(fx: &super::native_monitoring::Fx) -> (Value, Value, Value) {
    let answer = get_ok(
        &fx.app,
        "/api/v1/library/shows/browse?library=series&size=50",
    )
    .await;
    let at = |name: &str| {
        let columns = answer["columns"].as_array().unwrap();
        let i = columns.iter().position(|c| c == name).unwrap();
        answer["rows"][0][i].clone()
    };
    let shown = (at("have"), at("episodes"), at("profile"));
    let row = store::library_rows_for(&fx.t.pool, "show", None)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        (json!(row.have), json!(row.episodes)),
        (shown.0.clone(), shown.1.clone())
    );
    let card = store::title_cards(&fx.t.pool, &[row.id])
        .await
        .unwrap()
        .remove(0);
    assert_eq!((card.have, card.episodes), (row.have, row.episodes));
    shown
}

/// A show no manager holds counts its episodes as a manager would: those with a file, of those that
/// are wanted and out, or held.
#[tokio::test]
async fn a_show_without_a_manager_counts_its_episodes() {
    let Some(fx) = setup("own_episodes").await else {
        return;
    };
    let pool = &fx.t.pool;
    pass(pool, &[item("90", "show", "s2", 1396, None)]).await;
    sqlx::raw_sql(
        "INSERT INTO seasons (title_id, season_number, episode_count, total_episode_count)
         SELECT t.id, s.n, s.aired, s.total FROM titles t,
                (VALUES (0, 2, 2), (1, 3, 3), (2, 2, 4)) AS s(n, aired, total)
         WHERE t.tmdb_id = 1396",
    )
    .execute(pool)
    .await
    .unwrap();
    let change = |changes: Value| json!({"library": "series", "changes": changes});
    put_ok(&fx, "show-1396", change(json!([{"monitored": true}]))).await;

    // The server lists the show, and none of its files was read: nothing is said of its episodes.
    let (have, episodes, profile) = counted(&fx).await;
    assert_eq!((have, episodes), (Value::Null, Value::Null));
    let label = fx
        .st
        .policy
        .current()
        .policy
        .lane("shows-hd")
        .unwrap()
        .label
        .clone();
    assert_eq!(profile, json!(label));

    for (id, at) in [(1, (1, 1)), (2, (1, 2)), (3, (2, 1)), (4, (2, 2))] {
        file(
            pool,
            1396,
            "s2",
            id,
            Some(at),
            &format!("Fixture.S0{}E0{}", at.0, at.1),
        )
        .await;
    }
    let counts = |c: (Value, Value, Value)| (c.0, c.1);
    assert_eq!(counts(counted(&fx).await), (json!(4), json!(5)));
    let total = store::kind_totals(pool, "show").await.unwrap();
    assert_eq!((total.episode_files, total.episodes), (4, 5));

    // The missing episode is not wanted: nothing is missing. Neither is a season turned off.
    let off = json!([{"season": 1, "episode": 3, "monitored": false}]);
    put_ok(&fx, "show-1396", change(off)).await;
    assert_eq!(counts(counted(&fx).await), (json!(4), json!(4)));
    let back = json!([{"season": 1, "episode": 3, "monitored": true},
        {"season": 1, "monitored": false}]);
    put_ok(&fx, "show-1396", change(back)).await;
    let (have, _) = counts(counted(&fx).await);
    assert_eq!(have, json!(4));

    // The server lists more episodes than were read: which ones are missing is not known.
    sqlx::query("UPDATE title_server SET listed_episodes = 9")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(counts(counted(&fx).await), (Value::Null, Value::Null));
    fx.t.drop_db().await;
}

/// Radarr's tag protects a movie's files. It stays with the title when Radarr lets the movie go,
/// and the owner changes it here afterwards.
#[tokio::test]
async fn a_managers_tags_stay_with_the_title_and_can_be_changed_here() {
    let Some(fx) = setup("title_tags").await else {
        return;
    };
    let pool = &fx.t.pool;
    let policy = include_str!("../../src/policy/builtin.toml").replace(
        "current = { edition = [\"Open Matte\"] }",
        "tags = [\"Keep-Frame\"]\ncurrent = { edition = [\"Open Matte\"] }",
    );
    fx.st.policy.replace(
        singularr::policy::ActivePolicy::from_text(
            &policy,
            singularr::policy::PolicySource::Builtin,
        )
        .unwrap(),
    );
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    file(
        pool,
        603,
        "s1",
        1,
        None,
        "Fixture.1999.1080p.BluRay.x264-GRP",
    )
    .await;
    let id = super::native_monitoring::title_id(pool, "movie", 603)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, tags)
         SELECT 'radarr', 9, $1, library_id, '{\" Keep-Frame\",archive}' FROM copies WHERE title_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    let path = "/api/v1/titles/movie-603/tags";
    let read = |answer: &Value| {
        answer["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["tag"].as_str().unwrap().to_string(),
                    t["manager"].as_str().map(str::to_string),
                    t["own"].as_bool().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let tag = |t: &str, m: Option<&str>, own: bool| (t.to_string(), m.map(str::to_string), own);
    let answer = get_ok(&fx.app, path).await;
    assert_eq!(
        read(&answer),
        [
            tag("archive", Some("radarr"), false),
            tag("keep-frame", Some("radarr"), false)
        ]
    );
    assert_eq!(answer["protecting"][0]["tag"], "keep-frame", "{answer}");

    let of = || async { singularr::catalog::tags::of(pool, id).await.unwrap() };
    assert_eq!(of().await, ["archive", "keep-frame"]);
    sqlx::query("DELETE FROM title_engines WHERE title_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(of().await, ["archive", "keep-frame"]);
    assert_eq!(
        read(&get_ok(&fx.app, path).await),
        [tag("archive", None, true), tag("keep-frame", None, true)]
    );

    // The file is protected by the tag that stayed, and no longer once it is taken off.
    let protected = || async {
        let assess: std::sync::Arc<dyn singularr::catalog::ingest::Assess> =
            std::sync::Arc::new(singularr::releases::assess::Assessor::live(
                fx.st.policy.clone(),
                std::sync::Arc::new(singularr::policy::ActiveEditions::shipped()),
                "test",
            ));
        sqlx::query("UPDATE copies SET assessed_with = ''")
            .execute(pool)
            .await
            .unwrap();
        singularr::catalog::sync::reassess(pool, &fx.st.journal, assess, None)
            .await
            .unwrap();
        sqlx::query_scalar::<_, Vec<String>>("SELECT protections FROM copies")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    assert_eq!(protected().await, ["open-matte"]);
    let put = |headers: Vec<(String, String)>, tags: Value| {
        let app = fx.app.clone();
        async move {
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(n, v)| (n.as_str(), v.as_str()))
                .collect();
            let body = json!({"tags": tags}).to_string();
            let (status, _, answer) = call(&app, "PUT", path, &headers, Some(&body)).await;
            (status, answer)
        }
    };
    let owner = || vec![(OWNER[0].0.to_string(), OWNER[0].1.to_string())];
    for _ in 0..2 {
        let (status, answer) = put(owner(), json!([" Archive ", "archive", ""])).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(read(&answer), [tag("archive", None, true)]);
    }
    assert!(protected().await.is_empty());
    let journal: Vec<Value> =
        sqlx::query_scalar("SELECT body FROM events WHERE kind = 'title_tags_changed'")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(
        (&journal[0]["before"], &journal[0]["after"]),
        (&json!(["archive", "keep-frame"]), &json!(["archive"]))
    );

    // The title's page says the tags, and the profile and the day a manager would have given.
    put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let page = get_ok(&fx.app, "/api/v1/metadata/titles/movie/603").await;
    let label = fx
        .st
        .policy
        .current()
        .policy
        .lane("movies-hd")
        .unwrap()
        .label
        .clone();
    assert_eq!(
        (&page["library"]["tags"], &page["library"]["profile"]),
        (&json!(["archive"]), &json!(label)),
        "{page}"
    );
    assert!(page["library"]["added"].is_string(), "{page}");
    assert_eq!(
        store::lane_title_counts(pool).await.unwrap(),
        [("movies-hd".to_string(), 1)]
    );

    let (status, _) = put(owner(), json!(["x".repeat(41)])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (reader, _) = granted(&fx.st, "Read", vec![Grant::only(Area::Acquire, &[])]).await;
    let (status, _) = put(vec![("authorization".into(), reader)], json!([])).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/api/v1/titles/movie-604/tags",
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A title that goes takes its tags along.
    sqlx::query("DELETE FROM titles WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM title_tags")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    fx.t.drop_db().await;
}
