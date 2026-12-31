//! What a manager would take beside what Singularr took, for the titles that moved here (#771).
//! Read from what Singularr keeps: the manager is not asked, and nothing is sent.
use super::native_import::{Fx, Grab, film, fixture_with, grab, library};
use super::*;
use serde_json::{Value, json};

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];
const PATH: &str = "/api/v1/activity/compared";

/// The titles of `kind` moved from `manager` to `library` this many hours ago.
async fn moved(fx: &Fx, manager: &str, library: &str, kind: &str, titles: &[i64], hours: i32) {
    sqlx::query(
        "INSERT INTO monitoring_transfers (target, manager, kind, titles, before_rows, after_rows,
             created_at)
         VALUES ($1, $2, $3, $4, '[]', '[]', now() - make_interval(hours => $5))",
    )
    .bind(library)
    .bind(manager)
    .bind(kind)
    .bind(titles)
    .bind(hours)
    .execute(fx.pool())
    .await
    .unwrap();
}

/// A record of the manager's history: a grab this many minutes ago.
async fn took(
    fx: &Fx,
    manager: &str,
    n: i64,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    of: (&str, i32),
) {
    sqlx::query(
        "INSERT INTO manager_history (manager, record_id, at, kind, event, title, tmdb_id, season,
             episode, release, size, indexer)
         VALUES ($1, $2, now() - make_interval(mins => $3), $4, 'grabbed', 'Fixture', $5, $6, $7,
                 $8, 9000000000, 'An Indexer')",
    )
    .bind(manager)
    .bind(n)
    .bind(of.1)
    .bind(if episode.is_some() { "show" } else { "movie" })
    .bind(tmdb)
    .bind(episode.map(|e| e.0))
    .bind(episode.map(|e| e.1))
    .bind(of.0)
    .execute(fx.pool())
    .await
    .unwrap();
}

/// A movie that a library was given by itself, and whether a manager lists it as well.
async fn added(fx: &Fx, library: &str, manager: &str, tmdb: i64, listed: bool) {
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('movie:' || $1, 'movie', $1, 'Fixture Film', 'fixture film', 1999) RETURNING id",
    )
    .bind(tmdb)
    .fetch_one(fx.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_monitoring (library_id, kind, tmdb_id, monitored, set_by)
         VALUES ($1, 'movie', $2, true, 'owner')",
    )
    .bind(library)
    .bind(tmdb)
    .execute(fx.pool())
    .await
    .unwrap();
    if listed {
        sqlx::query(
            "INSERT INTO libraries (id, name) VALUES ($1, 'Movies') ON CONFLICT DO NOTHING",
        )
        .bind(manager)
        .execute(fx.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id)
             VALUES ($1, $2, $3, $1)",
        )
        .bind(manager)
        .bind(tmdb)
        .bind(title)
        .execute(fx.pool())
        .await
        .unwrap();
    }
}

async fn answer(fx: &Fx, path: &str) -> Value {
    let app = routes::router(fx.st.clone());
    let (status, _, body) = call(&app, "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn seen(body: &Value) -> Vec<Value> {
    let mut rows: Vec<Value> = body["compared"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!([r["tmdbId"], r["episodes"], r["outcome"]]))
        .collect();
    rows.sort_by_key(ToString::to_string);
    rows
}

const WITH: &[(&str, &str)] = &[
    ("RADARR_API_KEY", "test-key"),
    ("SONARR_API_KEY", "test-key"),
];

#[tokio::test]
async fn a_managers_grabs_stand_beside_singularrs_since_the_move() {
    let Some(fx) = fixture_with("compared", WITH).await else {
        return;
    };
    // Nothing moved: nothing to compare, and the page has no tab for it.
    let body = answer(&fx, PATH).await;
    assert_eq!(
        (&body["managers"], &body["compared"]),
        (&json!([]), &json!([]))
    );
    let counts = |body: &Value| body["counts"].clone();
    assert!(counts(&answer(&fx, "/api/v1/workspace").await)["moved"].is_null());

    library(&fx, "films", "movie", "Films", false).await;
    library(&fx, "series", "show", "Series", false).await;
    moved(&fx, "radarr", "films", "movie", &[4242, 4243, 4244], 10).await;
    moved(&fx, "sonarr", "series", "show", &[4343], 10).await;
    let web = "Fixture.Film.1999.720p.WEB-DL.x264-GRP";
    let bluray = "Fixture.Film.1999.1080p.BluRay.x264-GRP";
    // Before the move the manager worked for real: not compared.
    took(&fx, "radarr", 1, 4242, None, (web, 900)).await;
    // It takes the same release again while its client fetches nothing.
    took(&fx, "radarr", 2, 4242, None, (web, 300)).await;
    took(&fx, "radarr", 3, 4242, None, (web, 100)).await;
    grab(
        &fx,
        &Grab {
            release: bluray,
            ..film("films", "aa")
        },
        "confirmed",
        true,
    )
    .await;
    // One the profile does not take, one Singularr has not looked for.
    took(
        &fx,
        "radarr",
        4,
        4243,
        None,
        ("Fixture.Film.1999.CAM.x264-GRP", 90),
    )
    .await;
    took(&fx, "radarr", 5, 4244, None, (bluray, 80)).await;
    // A title that stayed with the manager is its own business.
    took(&fx, "radarr", 6, 4999, None, (bluray, 70)).await;
    // One the library took on after the move counts once the manager lists it too.
    for (tmdb, listed) in [(4245, true), (4246, false)] {
        added(&fx, "films", "radarr", tmdb, listed).await;
        took(&fx, "radarr", tmdb, tmdb, None, (bluray, 65)).await;
    }
    // A season release: the manager has a record for each episode.
    let pack = "Fixture.Show.S01.1080p.BluRay.x265-GRP";
    for n in 1..=4 {
        took(
            &fx,
            "sonarr",
            10 + i64::from(n),
            4343,
            Some((1, n)),
            (pack, 60),
        )
        .await;
    }
    let show = |release, hash, episodes| Grab {
        kind: "show",
        tmdb: 4343,
        title: "Fixture Show",
        season: Some(1),
        episodes,
        release,
        hash,
        ..film("series", hash)
    };
    grab(&fx, &show(pack, "bb", vec![1, 2, 3]), "confirmed", true).await;
    let own = "Fixture.Show.S01E05.1080p.WEB-DL.x264-GRP";
    grab(&fx, &show(own, "cc", vec![5]), "confirmed", true).await;
    // One that was never sent took nothing.
    grab(&fx, &show(own, "dd", vec![6]), "failed", false).await;

    let calls = || fx.recorded.urls_seen().len();
    let before = calls();
    let body = answer(&fx, PATH).await;
    assert_eq!(calls(), before, "a manager was asked");
    let expected = json!([
        [4242, null, "better"],
        [4243, null, "manager"],
        [4244, null, "manager"],
        [4245, null, "manager"],
        [4343, [1, 2, 3], "same"],
        [4343, [4], "manager"],
        [4343, [5], "singularr"],
    ]);
    assert_eq!(json!(seen(&body)), expected, "{body}");
    assert_eq!(
        body["counts"],
        json!({"same": 3, "equal": 0, "better": 1, "lower": 0, "manager": 4, "singularr": 1})
    );
    let row = |tmdb: i64| {
        let rows = body["compared"].as_array().unwrap();
        rows.iter().find(|r| r["tmdbId"] == tmdb).unwrap().clone()
    };
    assert_eq!(row(4242)["theirs"]["times"], 2, "since the move");
    assert_eq!(row(4242)["library"], "Native films");
    assert_eq!(row(4243)["why"], "Pre-release");
    assert_eq!(row(4244)["why"], "Not searched yet");
    let titles: Vec<_> = body["managers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["titles"])
        .collect();
    assert_eq!(titles, [&json!(4), &json!(1)]);
    assert_eq!(counts(&answer(&fx, "/api/v1/workspace").await)["moved"], 5);

    // Fewer days leave older grabs out. A title brought back is the manager's again.
    let app = routes::router(fx.st.clone());
    let (status, _, _) = call(&app, "GET", &format!("{PATH}?days=91"), OWNER, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    sqlx::query("UPDATE monitoring_transfers SET restored_at = now() WHERE manager = 'radarr'")
        .execute(fx.pool())
        .await
        .unwrap();
    let body = answer(&fx, &format!("{PATH}?days=1")).await;
    assert_eq!(seen(&body).len(), 3, "{body}");

    // Without the managers there is nothing to compare with.
    let alone = state_on(fx.pool(), Journal::new(), &[], Recorded::new());
    let (status, _, body) = call(&routes::router(alone), "GET", PATH, OWNER, None).await;
    assert_eq!((status, &body["managers"]), (StatusCode::OK, &json!([])));
    fx.db.drop_db().await;
}
