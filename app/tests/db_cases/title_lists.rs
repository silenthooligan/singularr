//! Titles a library adds by itself from lists (#712): what a trial shows, what is added and how many a
//! day, and what stays out: held, turned off, excluded or removed. TMDB, a public list and the managers
//! answer from the test.

use super::native_monitoring::{OWNER, TMDB, file, item, pass, put_ok, setup, setup_with, view};
use super::*;
use serde_json::{Value, json};
use singularr::title_lists::{self, Passed};

const LISTS: &str = "/api/v1/acquire/title-lists";
const EXCLUSIONS: &str = "/api/v1/acquire/title-exclusions";
const PUBLIC: &str = "https://mdblist.com/lists/someone/best-of-the-week/json";

async fn owner(app: &axum::Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let body = (!body.is_null()).then(|| body.to_string());
    let (status, _, answer) = call(app, method, path, &OWNER, body.as_deref()).await;
    (status, answer)
}

/// A movie as a list of TMDB names it.
fn listed(tmdb: i64, title: &str, rating: f64, votes: i64) -> Value {
    json!({"id": tmdb, "title": title, "media_type": "movie", "release_date": "1999-03-30",
        "vote_average": rating, "vote_count": votes, "adult": false})
}

fn answer(recorded: &Recorded, path: &str, titles: Value) {
    recorded.answer(
        Method::Get,
        &format!("{TMDB}{path}"),
        200,
        &json!({"page": 1, "total_pages": 1, "results": titles}).to_string(),
    );
}

/// The TMDB ids and the lists of one page.
async fn titles(app: &axum::Router, library: &str, show: &str) -> Vec<(i64, String)> {
    let path = format!("{LISTS}/{library}/titles?show={show}");
    let (status, answer) = owner(app, "GET", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["tmdb"].as_i64().unwrap(),
                r["list"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

async fn library_row(app: &axum::Router, library: &str) -> Value {
    let (status, answer) = owner(app, "GET", LISTS, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["library"] == library)
        .unwrap()
        .clone()
}

async fn run(st: &AppState) -> (usize, usize) {
    let Passed { read, added } = title_lists::pass(st).await.unwrap();
    (read, added)
}

/// The change a list made to a title's monitoring.
async fn monitored(app: &axum::Router, title: &str, library: &str) -> bool {
    let v = view(app, title, "").await;
    v["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["id"] == library && l["monitored"] == true)
}

#[tokio::test]
async fn lists_add_what_nothing_holds_and_no_more_a_day_than_allowed() {
    let Some(fx) = setup("title_lists_add").await else {
        return;
    };
    let pool = &fx.t.pool;
    answer(
        &fx.recorded,
        "/trending/all/week?",
        json!([
            listed(603, "The Matrix", 8.2, 26000),
            listed(605, "Fixture Second", 7.1, 900),
            listed(606, "Fixture Third", 4.0, 900),
            listed(607, "Fixture Recent", 7.0, 900),
            listed(608, "Fixture Older", 7.0, 900),
            {"id": 1396, "name": "Breaking Bad", "media_type": "tv", "first_air_date": "2008-01-20",
                "vote_average": 8.9, "vote_count": 15000},
            {"id": 17419, "name": "Somebody", "media_type": "person"},
        ]),
    );
    answer(
        &fx.recorded,
        "/movie/popular?",
        json!([
            {"id": 606, "title": "Fixture Third", "release_date": "1999-03-30", "vote_average": 4.0, "vote_count": 900},
            {"id": 605, "title": "Fixture Second", "release_date": "1999-03-30", "vote_average": 7.1, "vote_count": 900},
        ]),
    );
    // One is held, one was turned off by hand, and one is excluded.
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    put_ok(
        &fx,
        "movie-607",
        json!({"library": "films", "changes": [{"monitored": false}]}),
    )
    .await;
    for _ in 0..2 {
        let (status, answer) = owner(
            &fx.app,
            "PUT",
            &format!("{EXCLUSIONS}/movie-608"),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    }

    let rules = |revision: i64, mode: &str, limit: i64| {
        json!({"revision": revision, "mode": mode, "dailyLimit": limit, "lists": [
            {"source": "trending", "leastRating": 6, "leastVotes": 100}, {"source": "popular-movies"}]})
    };
    let films = format!("{LISTS}/films");
    for (wrong, why) in [
        (
            json!({"revision": 0, "mode": "always", "dailyLimit": 5, "lists": []}),
            "a mode",
        ),
        (
            json!({"revision": 0, "mode": "on", "dailyLimit": 5, "lists": []}),
            "no list",
        ),
        (
            json!({"revision": 0, "mode": "on", "dailyLimit": 0, "lists": [{"source": "trending"}]}),
            "no title",
        ),
        (
            json!({"revision": 0, "mode": "on", "dailyLimit": 5, "lists": [{"source": "popular-shows"}]}),
            "shows",
        ),
        (
            json!({"revision": 0, "mode": "on", "dailyLimit": 5, "lists": [{"source": "http://192.0.2.1/x.json"}]}),
            "an address",
        ),
        (
            json!({"revision": 0, "mode": "on", "dailyLimit": 5, "lists": [{"source": "trending"}, {"source": "Trending"}]}),
            "twice",
        ),
        (
            json!({"revision": 0, "mode": "on", "dailyLimit": 5, "lists": [{"source": "trending", "leastRating": 11}]}),
            "a rating",
        ),
    ] {
        let (status, answer) = owner(&fx.app, "PUT", &films, wrong).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {answer}");
    }

    // A trial reads the lists and adds nothing.
    let (status, saved) = owner(&fx.app, "PUT", &films, rules(0, "trial", 1)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(run(&fx.st).await, (2, 0));
    assert_eq!(run(&fx.st).await, (0, 0), "read again only when due");
    assert_eq!(
        titles(&fx.app, "films", "waiting").await,
        [
            (606, "Popular movies".to_string()),
            (605, "Trending".to_string())
        ]
    );
    let row = library_row(&fx.app, "films").await;
    assert_eq!(
        (&row["waiting"], &row["today"]),
        (&json!(2), &json!(0)),
        "{row}"
    );
    assert_eq!(row["lists"][0]["titles"], json!(5), "{row}");
    assert!(!monitored(&fx.app, "movie-605", "films").await);

    // On: as many a day as chosen, in the lists' order.
    let (status, answer) = owner(&fx.app, "PUT", &films, rules(0, "on", 1)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let (status, answer) = owner(&fx.app, "PUT", &films, rules(1, "on", 1)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(run(&fx.st).await, (0, 1));
    assert_eq!(run(&fx.st).await, (0, 0), "one a day");
    assert!(monitored(&fx.app, "movie-606", "films").await);
    let (status, answer) = owner(&fx.app, "PUT", &films, rules(2, "on", 10)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(run(&fx.st).await, (0, 1));
    assert!(monitored(&fx.app, "movie-605", "films").await);
    assert_eq!(run(&fx.st).await, (0, 0));
    assert_eq!(titles(&fx.app, "films", "added").await.len(), 2);
    let by_owner = "user:owner@example.com";
    for (kind, actor, times) in [
        ("title_lists_changed", by_owner, 3),
        ("title_excluded", by_owner, 1),
        ("title_added", title_lists::ACTOR, 2),
        ("monitoring_changed", title_lists::ACTOR, 2),
    ] {
        let events: i64 =
            sqlx::query_scalar("SELECT count(*) FROM events WHERE kind = $1 AND actor = $2")
                .bind(kind)
                .bind(actor)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(events, times, "{kind}");
    }
    for title in ["movie-603", "movie-607", "movie-608"] {
        assert!(!monitored(&fx.app, title, "films").await, "{title}");
    }

    // Removed by hand it stays away, until its owner allows it again.
    let gone = "/api/v1/titles/movie-605/monitoring?library=films";
    let (status, answer) = owner(&fx.app, "DELETE", gone, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(run(&fx.st).await, (0, 0));
    let (_, excluded) = owner(
        &fx.app,
        "GET",
        &format!("{EXCLUSIONS}?kind=movie"),
        Value::Null,
    )
    .await;
    let names: Vec<_> = excluded["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["title"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Fixture Older", "Fixture Second"]);
    let (status, _) = owner(
        &fx.app,
        "DELETE",
        &format!("{EXCLUSIONS}/movie-605"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(run(&fx.st).await, (0, 1));
    assert!(monitored(&fx.app, "movie-605", "films").await);

    // Nobody but the owner, and a key with the grant, changes it.
    let (reader, _) = granted(&fx.st, "Read", vec![Grant::only(Area::Files, &[])]).await;
    let reader = [("authorization", reader.as_str())];
    let (status, _, _) = call(&fx.app, "GET", LISTS, &reader, None).await;
    assert_eq!(status, StatusCode::OK);
    let body = rules(3, "off", 10).to_string();
    let (status, _, _) = call(&fx.app, "PUT", &films, &reader, Some(&body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_list_that_does_not_answer_keeps_what_it_named() {
    let Some(fx) = setup("title_lists_unread").await else {
        return;
    };
    let pool = &fx.t.pool;
    let list = json!([
        {"id": 1396, "rank": 1, "adult": 0, "title": "Breaking Bad", "imdb_id": "tt0903747", "mediatype": "show", "release_year": 2008},
        {"id": 605, "rank": 2, "adult": 0, "title": "Fixture Second", "imdb_id": "tt9000605", "mediatype": "movie", "release_year": 2003},
    ]);
    fx.recorded
        .answer(Method::Get, PUBLIC, 200, &list.to_string());
    let series = format!("{LISTS}/series");
    let collections = json!({"revision": 0, "mode": "trial", "dailyLimit": 5, "lists": [{"source": "collections"}]});
    let (status, answer) = owner(&fx.app, "PUT", &series, collections).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let (status, saved) = owner(
        &fx.app,
        "PUT",
        &series,
        json!({"revision": 0, "mode": "trial", "dailyLimit": 5, "lists": [{"source": "mdblist.com/lists/someone/best-of-the-week"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        (&saved["lists"][0]["source"], &saved["lists"][0]["name"]),
        (&json!(PUBLIC), &json!("best-of-the-week by someone"))
    );
    assert_eq!(run(&fx.st).await, (1, 0));
    let named = [(1396, "best-of-the-week by someone".to_string())];
    assert_eq!(titles(&fx.app, "series", "waiting").await, named);
    fx.recorded.answer(Method::Get, PUBLIC, 404, "");
    sqlx::query("UPDATE title_list_sources SET due_at = now()")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(run(&fx.st).await, (0, 0));
    let row = library_row(&fx.app, "series").await;
    assert_eq!(row["lists"][0]["problem"], json!("HTTP 404"), "{row}");
    assert_eq!(titles(&fx.app, "series", "waiting").await, named);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn the_missing_parts_of_collections_are_listed_once_they_are_out() {
    let Some(fx) = setup("title_lists_collections").await else {
        return;
    };
    let pool = &fx.t.pool;
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    file(pool, 603, "s1", 1, None, "Fixture.1999.1080p").await;
    sqlx::query("UPDATE titles SET collection_tmdb_id = 2344 WHERE tmdb_id = 603")
        .execute(pool)
        .await
        .unwrap();
    let part = |tmdb: i64, title: &str, day: &str| json!({"id": tmdb, "title": title, "release_date": day, "vote_average": 7.0, "vote_count": 100});
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/collection/2344"),
        200,
        &json!({"id": 2344, "name": "Fixture Collection", "parts": [
            part(603, "The Matrix", "1999-03-30"), part(605, "Fixture Second", "2003-05-15"),
            part(604, "Fixture Future", "2199-01-01"), part(606, "Fixture Third", "")]})
        .to_string(),
    );
    let (status, answer) = owner(
        &fx.app,
        "PUT",
        &format!("{LISTS}/films"),
        json!({"revision": 0, "mode": "trial", "dailyLimit": 5, "lists": [{"source": "collections"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(run(&fx.st).await, (1, 0));
    assert_eq!(
        titles(&fx.app, "films", "waiting").await,
        [(605, "Missing parts of collections".to_string())]
    );
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_managers_exclusions_are_copied_once() {
    let extra = [
        ("RADARR_API_KEY", "test-key"),
        ("SONARR_API_KEY", "test-key"),
    ];
    let Some(fx) = setup_with("title_lists_exclusions", &extra).await else {
        return;
    };
    let pool = &fx.t.pool;
    fx.recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/exclusions"),
        200,
        r#"[{"id":1,"tmdbId":605,"movieTitle":"Fixture Second","movieYear":2003},
            {"id":2,"tmdbId":0,"movieTitle":"Nameless","movieYear":0}]"#,
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{}/api/v3/importlistexclusion", SONARR),
        200,
        r#"[{"id":1,"tvdbId":81189,"title":"Breaking Bad"}]"#,
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/find/81189"),
        200,
        r#"{"movie_results":[],"tv_results":[{"id":1396,"name":"Breaking Bad"}]}"#,
    );
    let import = format!("{EXCLUSIONS}/import");
    for (manager, first, again) in [
        ("radarr", (1, 0, 1), (0, 1, 1)),
        ("sonarr", (1, 0, 0), (0, 1, 0)),
    ] {
        for expected in [first, again] {
            let (status, got) = owner(&fx.app, "POST", &import, json!({"manager": manager})).await;
            assert_eq!(status, StatusCode::OK, "{got}");
            let got = (
                got["added"].as_i64().unwrap(),
                got["known"].as_i64().unwrap(),
                got["unmatched"].as_array().unwrap().len(),
            );
            assert_eq!(got, expected, "{manager}");
        }
    }
    let (status, _) = owner(&fx.app, "POST", &import, json!({"manager": "none"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let kept: Vec<(String, i64, String)> =
        sqlx::query_as("SELECT kind, tmdb_id, excluded_by FROM title_exclusions ORDER BY tmdb_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        kept,
        [
            ("movie".to_string(), 605, "radarr".to_string()),
            ("show".to_string(), 1396, "sonarr".to_string())
        ]
    );
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE kind = 'title_exclusions_imported'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(events, 2);
    fx.t.drop_db().await;
}
