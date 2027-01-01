//! The number a title goes by: found by its other ids when TMDB's is missing, another show's or
//! gone; another source's where TMDB has no record that fits; and everything that hangs on it.

use super::native_monitoring::{Fx, TMDB, file, movie_answer, put_ok, setup_with};
use super::native_monitoring_holds::managed;
use super::*;
use serde_json::{Value, json};
use singularr::catalog::numbers::{self, Numbers, Outcome, STAYS};
use singularr::catalog::{facts, ingest::TitleFacts, model::TitleKind, store};
use singularr_sdk::numbers::Source;

const TVDB: &str = "https://api4.thetvdb.com/v4";
const TVMAZE: &str = "https://api.tvmaze.com";

/// A show as TMDB lists it: its ids elsewhere, and its regular seasons with their episodes.
fn listed(tmdb: i64, name: &str, ids: Value, seasons: &[(i32, usize)]) -> String {
    let seasons: Vec<Value> = seasons
        .iter()
        .map(|(n, count)| json!({"season_number": n, "episode_count": count, "air_date": "2018-10-12"}))
        .collect();
    json!({"id": tmdb, "name": name, "first_air_date": "2018-10-12", "status": "Ended",
        "external_ids": ids, "seasons": seasons})
    .to_string()
}

fn found(id: Option<i64>) -> String {
    let rows: Vec<Value> = id.iter().map(|id| json!({"id": id, "name": "x"})).collect();
    json!({"tv_results": rows, "movie_results": rows}).to_string()
}

/// Every source answers; what a test does not name is not there.
async fn sources(name: &str) -> Option<Fx> {
    let fx = setup_with(name, &[("SINGULARR_TVDB_KEY", "fixture")]).await?;
    let get = |url: &str, status: u16, body: &str| {
        fx.recorded.answer(Method::Get, url, status, body);
    };
    get(&format!("{TMDB}/find/"), 200, &found(None));
    get(&format!("{TMDB}/search/"), 200, r#"{"results": []}"#);
    get(&format!("{TVDB}/series/"), 404, "{}");
    get(&format!("{TVMAZE}/lookup/shows?"), 404, "{}");
    fx.recorded.answer(
        Method::Post,
        &format!("{TVDB}/login"),
        200,
        r#"{"status": "success", "data": {"token": "session"}}"#,
    );
    Some(fx)
}

/// A show of two seasons with two episodes each, as TVDB has it.
fn at_tvdb(fx: &Fx, id: i64, imdb: &str) {
    let series = json!({"data": {"id": id, "name": "Marsh Lights", "firstAired": "2018-10-12",
        "status": {"name": "Ended"}, "originalLanguage": "eng", "originalCountry": "usa",
        "image": format!("https://artworks.thetvdb.com/banners/series/{id}/posters/a.jpg"),
        "remoteIds": [{"id": imdb, "type": 2}],
        "seasons": [{"number": 1, "type": {"type": "official"}, "name": "The House"},
                    {"number": 2, "type": {"type": "official"}, "name": "The Manor"}]}});
    let rows: Vec<Value> = [(1, 1), (1, 2), (2, 1), (2, 2)]
        .iter()
        .map(|(s, e)| {
            json!({"id": id * 10 + s * 2 + e, "seasonNumber": s, "number": e, "isMovie": 0,
                "name": format!("Part {e}"), "aired": "2018-10-12", "runtime": 50})
        })
        .collect();
    fx.recorded.answer(
        Method::Get,
        &format!("{TVDB}/series/{id}/extended"),
        200,
        &series.to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{TVDB}/series/{id}/episodes/default/eng?page=0"),
        200,
        &json!({"data": {"episodes": rows}}).to_string(),
    );
}

async fn number(pool: &PgPool, id: i64) -> Option<i64> {
    sqlx::query_scalar("SELECT tmdb_id FROM titles WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn settled(fx: &Fx) -> usize {
    numbers::pass(&fx.t.pool, &fx.st.journal, &fx.st.metadata)
        .await
        .unwrap()
}

/// What Sonarr says of a show.
fn told(tvdb: i64, tmdb: Option<i64>, title: &str) -> TitleFacts {
    TitleFacts {
        tmdb_id: tmdb,
        tvdb_id: Some(tvdb),
        title: title.into(),
        kind: TitleKind::Show,
        ..managed(1)
    }
}

#[tokio::test]
async fn a_show_without_a_tmdb_number_gets_the_one_whose_record_fits() {
    let Some(fx) = sources("numbers_found").await else {
        return;
    };
    let pool = &fx.t.pool;
    let get = |url: String, body: String| fx.recorded.answer(Method::Get, &url, 200, &body);
    // Two shows at TMDB of what is one with two seasons: neither covers its files.
    let half = json!({"imdb_id": "tt700", "tvdb_id": 700});
    get(format!("{TMDB}/find/tt700?"), found(Some(8001)));
    get(format!("{TMDB}/find/700?"), found(Some(8001)));
    get(
        format!("{TMDB}/tv/8001?"),
        listed(8001, "The House", half, &[(1, 2)]),
    );
    at_tvdb(&fx, 700, "tt700");
    // One TMDB lists under its IMDb id, beside another TVDB series.
    let ids = json!({"imdb_id": "tt701", "tvdb_id": 5});
    get(format!("{TMDB}/find/tt701?"), found(Some(8002)));
    get(
        format!("{TMDB}/tv/8002?"),
        listed(8002, "Lantern Hill", ids, &[(1, 6)]),
    );
    // One only TVmaze has, and one nobody has.
    fx.recorded.answer_with(
        Method::Get,
        &format!("{TVMAZE}/lookup/shows?thetvdb=702"),
        301,
        "",
        &[("location", "https://api.tvmaze.com/shows/33")],
    );
    let episode = |n: i64| {
        json!({"id": 330 + n, "season": 1, "number": n, "name": format!("Part {n}"),
            "airdate": "2017-01-07", "runtime": 50, "type": "regular"})
    };
    get(
        format!("{TVMAZE}/shows/33?"),
        json!({"id": 33, "name": "Tin Market", "status": "Ended", "premiered": "2017-01-07",
            "language": "English", "externals": {"thetvdb": 702},
            "_embedded": {"episodes": [episode(1), episode(2)], "seasons": [{"number": 1}]}})
        .to_string(),
    );
    sqlx::raw_sql(
        "INSERT INTO titles (id, ext_key, kind, title, sort_title, year, tvdb_id, imdb_id) VALUES
           (9101, 'show:tvdb:700', 'show', 'Marsh Lights', 'marsh lights', 2018, 700, 'tt700'),
           (9102, 'show:tvdb:701', 'show', 'Lantern Hill', 'lantern hill', 2018, 701, 'tt701'),
           (9103, 'show:tvdb:702', 'show', 'Tin Market', 'tin market', 2017, 702, NULL),
           (9104, 'show:tvdb:703', 'show', 'Nowhere', 'nowhere', 2017, 703, NULL);
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
             season_number, episode_numbers, relative_path, release_name, name_source, size_bytes,
             parsed, held)
         SELECT x.t, 's2', 'plex-a', x.t, x.t * 10 + x.s, x.s, '{1,2}', x.t || '-' || x.s || '.mkv',
             'x', 'scene', 1, '{}', '{}'
         FROM (VALUES (9101, 1), (9101, 2), (9102, 1), (9103, 1), (9104, 1)) AS x(t, s);",
    )
    .execute(pool)
    .await
    .unwrap();

    assert_eq!(settled(&fx).await, 3);
    let (tvdb, tvmaze) = (Source::Tvdb(700).number(), Source::Tvmaze(33).number());
    assert_eq!(number(pool, 9101).await, Some(tvdb));
    assert_eq!(number(pool, 9102).await, Some(8002));
    assert_eq!(number(pool, 9103).await, Some(tvmaze));
    assert_eq!(number(pool, 9104).await, None);
    // Asked again after a week, not at every run.
    let asked = fx.recorded.urls_seen().len();
    assert_eq!(settled(&fx).await, 0);
    assert_eq!(fx.recorded.urls_seen().len(), asked);

    // Its page reads as any other show's, and says where the details come from.
    facts::pass(pool, &fx.st.metadata).await.unwrap();
    let page = get_ok(&fx.app, &format!("/api/v1/metadata/titles/show/{tvdb}")).await;
    assert_eq!(page["title"], "Marsh Lights");
    assert_eq!(page["detailsFrom"], "TVDB");
    assert_eq!(
        page["poster"],
        "https://artworks.thetvdb.com/banners/series/700/posters/a.jpg"
    );
    assert!(page["links"].get("tmdb").is_none() && page["links"].get("trakt").is_none());
    assert_eq!(
        page["links"]["tvdb"],
        "https://thetvdb.com/dereferrer/series/700"
    );
    let numbers: Vec<i64> = page["seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["number"].as_i64().unwrap())
        .collect();
    assert_eq!(numbers, [1, 2]);
    let maze = get_ok(&fx.app, &format!("/api/v1/metadata/titles/show/{tvmaze}")).await;
    assert_eq!(maze["links"]["tvmaze"], "https://www.tvmaze.com/shows/33");
    // It is looked for like any other.
    let title = format!("show-{tvdb}");
    let body = json!({"library": "series", "changes": [{"monitored": true}]});
    put_ok(&fx, &title, body).await;
    let journal = get_ok(&fx.app, "/api/v1/journal?kind=title.record").await;
    assert_eq!(
        journal["events"].as_array().map(Vec::len),
        Some(3),
        "{journal}"
    );

    // What Sonarr and a media server say of the show later finds the same title.
    let mut tx = pool.begin().await.unwrap();
    let (id, new) = store::upsert_title(&mut tx, "sonarr", &told(700, None, "Marsh Lights"))
        .await
        .unwrap();
    assert_eq!((id, new), (9101, false));
    let wrong = told(700, Some(8001), "Marsh Lights");
    store::upsert_title(&mut tx, "sonarr", &wrong)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(number(pool, 9101).await, Some(tvdb));
    let known = Numbers::read(pool).await.unwrap();
    assert_eq!(known.of("show", Some(8001), Some(700)), Some(tvdb));
    assert_eq!(known.of("show", Some(1396), Some(81189)), Some(1396));
}

#[tokio::test]
async fn a_record_tmdb_drops_stays_and_the_title_moves_on_with_all_it_has() {
    let Some(fx) = sources("numbers_gone").await else {
        return;
    };
    let pool = &fx.t.pool;
    let tmdb = |path: &str, status: u16, body: &str| {
        fx.recorded
            .answer(Method::Get, &format!("{TMDB}{path}"), status, body);
    };
    tmdb("/movie/901?", 200, &movie_answer(901, "Pier Lights", None));
    let ids = json!({"imdb_id": "tt902", "tvdb_id": 904});
    let show = |id: i64| listed(id, "Harbor Watch", ids.clone(), &[(1, 2)]);
    let season = |id: i64| {
        json!({"id": id, "season_number": 1, "name": "Season 1", "episodes": [
            {"id": id * 10 + 1, "episode_number": 1, "season_number": 1, "name": "One", "air_date": "2018-10-12"},
            {"id": id * 10 + 2, "episode_number": 2, "season_number": 1, "name": "Two", "air_date": "2018-10-12"}]})
        .to_string()
    };
    tmdb("/tv/902?", 200, &show(902));
    tmdb("/tv/902/season/1", 200, &season(902));
    sqlx::raw_sql(
        "INSERT INTO titles (id, ext_key, kind, title, sort_title, tmdb_id, tvdb_id, imdb_id) VALUES
           (9201, 'movie:tmdb:901', 'movie', 'Pier Lights', 'pier lights', 901, NULL, 'tt9000901'),
           (9202, 'show:tvdb:904', 'show', 'Harbor Watch', 'harbor watch', 902, 904, 'tt902');",
    )
    .execute(pool)
    .await
    .unwrap();
    file(pool, 902, "s2", 1, Some((1, 1)), "Harbor.Watch.S01E01").await;
    let on = |library: &str, changes: Value| json!({"library": library, "changes": changes});
    put_ok(&fx, "movie-901", on("films", json!([{"monitored": true}]))).await;
    let one = json!([{"monitored": true}, {"season": 1, "episode": 2, "monitored": false}]);
    put_ok(&fx, "show-902", on("series", one)).await;
    sqlx::raw_sql(
        "INSERT INTO library_retention (library_id, mode, scope, watched_days, notice_days,
             daily_limit, changed_by) VALUES ('films', 'trial', 'everything', 3, 7, 5, 'user:owner');
         INSERT INTO library_keeps (library_id, kind, tmdb_id, title, kept_by)
           VALUES ('films', 'movie', 901, 'Pier Lights', 'user:owner');
         INSERT INTO title_exclusions (kind, tmdb_id, title, excluded_by)
           VALUES ('movie', 901, 'Pier Lights', 'user:owner');
         INSERT INTO shelved_titles (library_id, title_id, kind, tmdb_id, held)
           VALUES ('films', 9101, 'movie', 901, '{\"titles\": [{\"id\": 9101, \"tmdb_id\": 901}]}');",
    )
    .execute(pool)
    .await
    .unwrap();
    facts::pass(pool, &fx.st.metadata).await.unwrap();
    get_ok(&fx.app, "/api/v1/metadata/shows/902/seasons/1").await;
    let again = "UPDATE title_reads SET due_at = now();
                 UPDATE metadata_cache SET fetched_at = now() - interval '90 days'";
    sqlx::raw_sql(again).execute(pool).await.unwrap();

    // TMDB has neither any more: the pages keep what it last said, and say since when.
    tmdb("/movie/901?", 404, r#"{"status_code": 34}"#);
    tmdb("/tv/902", 404, r#"{"status_code": 34}"#);
    tmdb("/tv/902?", 404, r#"{"status_code": 34}"#);
    tmdb("/tv/902/season/1", 404, r#"{"status_code": 34}"#);
    facts::pass(pool, &fx.st.metadata).await.unwrap();
    let page = get_ok(&fx.app, "/api/v1/metadata/titles/movie/901").await;
    assert_eq!(page["title"], "Pier Lights");
    assert!(page["goneSince"].is_string(), "{page}");
    let kept = get_ok(&fx.app, "/api/v1/metadata/shows/902/seasons/1").await;
    assert_eq!(kept["episodes"].as_array().unwrap().len(), 2);

    // Both are there under another number, by the same IMDb id.
    tmdb("/find/tt9000901?", 200, &found(Some(951)));
    let mut moved: Value = serde_json::from_str(&movie_answer(951, "Pier Lights", None)).unwrap();
    moved["external_ids"] = json!({"imdb_id": "tt9000901"});
    moved["imdb_id"] = json!("tt9000901");
    tmdb("/movie/951?", 200, &moved.to_string());
    tmdb("/find/tt902?", 200, &found(Some(952)));
    tmdb("/tv/952?", 200, &show(952));
    tmdb("/tv/952/season/1", 200, &season(952));
    // Not while an import of it is open.
    sqlx::raw_sql(
        "INSERT INTO title_numbers (kind, known, asked_at) VALUES ('show', 'tmdb:902', now());",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(settled(&fx).await, 1, "the show was asked today");
    sqlx::raw_sql("DELETE FROM title_numbers WHERE kind = 'show'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(settled(&fx).await, 1);
    assert_eq!(number(pool, 9201).await, Some(951));
    assert_eq!(number(pool, 9202).await, Some(952));
    let left: Vec<(String, i64)> = sqlx::query_as(
        "SELECT 'monitoring', tmdb_id FROM native_monitoring WHERE tmdb_id IN (901, 902)
         UNION ALL SELECT 'keeps', tmdb_id FROM library_keeps WHERE tmdb_id = 901
         UNION ALL SELECT 'exclusions', tmdb_id FROM title_exclusions WHERE tmdb_id = 901",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(left, []);
    // An archived library's title set aside is the same title when it comes back.
    let shelved: (i64, Value) =
        sqlx::query_as("SELECT tmdb_id, held->'titles'->0->'tmdb_id' FROM shelved_titles")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(shelved, (951, json!(951)));
    // The episode's own choice is the same episode's under its new number.
    let chosen: Option<i64> = sqlx::query_scalar(
        "SELECT episode_tmdb_id FROM native_monitoring WHERE tmdb_id = 952 AND episode = 2",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(chosen, Some(9522));
    let key: String = sqlx::query_scalar("SELECT ext_key FROM titles WHERE id = 9201")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(key, "movie:tmdb:951");
}

#[tokio::test]
async fn a_number_waits_for_open_work_and_never_joins_two_titles() {
    let Some(fx) = sources("numbers_wait").await else {
        return;
    };
    let pool = &fx.t.pool;
    let ids = json!({"imdb_id": "tt31", "tvdb_id": 31});
    for (path, body) in [
        (
            "/tv/910?",
            listed(910, "Another Show", json!({"imdb_id": "tt99"}), &[(1, 2)]),
        ),
        ("/find/tt31?", found(Some(911))),
        ("/tv/911?", listed(911, "Quiet Water", ids, &[(1, 2)])),
    ] {
        fx.recorded
            .answer(Method::Get, &format!("{TMDB}{path}"), 200, &body);
    }
    sqlx::raw_sql(
        "INSERT INTO titles (id, ext_key, kind, title, sort_title, tmdb_id, tvdb_id, imdb_id) VALUES
           (9301, 'show:tvdb:31', 'show', 'Quiet Water', 'quiet water', 910, 31, 'tt31'),
           (9302, 'show:tvdb:32', 'show', 'Holder', 'holder', 911, 32, NULL);
         INSERT INTO monitoring_transfers (target, manager, kind, titles, before_rows, after_rows)
           VALUES ('series', 'sonarr', 'show', '{910}', '[]', '[]');",
    )
    .execute(pool)
    .await
    .unwrap();
    file(pool, 910, "s2", 1, Some((1, 1)), "Quiet.Water.S01E01").await;
    let verify = async || {
        numbers::verify(pool, &fx.st.journal, &fx.st.metadata, 9301)
            .await
            .unwrap()
    };
    // Another title has the number that was found.
    assert_eq!(verify().await, Outcome::Taken);
    sqlx::raw_sql("DELETE FROM titles WHERE id = 9302")
        .execute(pool)
        .await
        .unwrap();
    // Its move from Sonarr can still be taken back under the number it was made with.
    assert_eq!(verify().await, Outcome::Busy);
    assert_eq!(number(pool, 9301).await, Some(910));
    sqlx::raw_sql("UPDATE monitoring_transfers SET finalized_at = now()")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(verify().await, Outcome::Now(911));
    // And then the record holds.
    assert_eq!(verify().await, Outcome::Same);
}

/// A table with a TMDB number that is new here has to say whether it goes with its title.
#[tokio::test]
async fn every_table_with_a_number_is_moved_or_says_why_not() {
    let Some(db) = TestDb::new("numbers_tables").await else {
        return;
    };
    let held: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT c.table_name::text FROM information_schema.columns c
         JOIN information_schema.tables t USING (table_schema, table_name)
         WHERE c.table_schema = 'public' AND t.table_type = 'BASE TABLE'
           AND (c.column_name = 'tmdb_id' OR c.column_name = 'tmdb' OR c.column_name = 'titles')
         ORDER BY 1",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let moved = numbers::moved();
    for table in &held {
        assert!(
            moved.contains(&table.as_str()) || STAYS.iter().any(|(t, _)| t == table),
            "{table} holds a title's number: move it in catalog::numbers, or say why it stays"
        );
    }
    for table in moved {
        assert!(held.iter().any(|t| t == table), "{table} has no number");
    }
}
