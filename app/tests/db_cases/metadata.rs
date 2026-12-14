//! Metadata: the TMDB routes with the library state, cached ratings and their batches.
use super::*;

#[tokio::test]
async fn the_metadata_routes_answer_from_tmdb_with_the_library_state() {
    let Some(t) = TestDb::new("metadata").await else {
        return;
    };
    // The catalog of the recorded Radarr: 10 Cloverfield Lane held, A Movie Not Yet Held
    // listed without a file. And a request for The Matrix Reloaded.
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let tmdb = |path: &str| format!("https://api.themoviedb.org/3{path}");
    recorded.answer(
        Method::Get,
        &tmdb("/movie/603?append_to_response="),
        200,
        &fixture("tmdb_movie_603.json"),
    );
    let held = fixture("tmdb_movie_603.json").replacen("\"id\": 603", "\"id\": 333371", 1);
    recorded.answer(
        Method::Get,
        &tmdb("/movie/333371?append_to_response="),
        200,
        &held,
    );
    let reloaded = fixture("tmdb_movie_603.json").replacen("\"id\": 603", "\"id\": 604", 1);
    recorded.answer(
        Method::Get,
        &tmdb("/movie/604?append_to_response="),
        200,
        &reloaded,
    );
    recorded.answer(
        Method::Get,
        &tmdb("/tv/1396/season/1"),
        200,
        &fixture("tmdb_tv_1396_season_1.json"),
    );
    recorded.answer(
        Method::Get,
        &tmdb("/person/6384?append_to_response="),
        200,
        &fixture("tmdb_person_6384.json"),
    );
    recorded.answer(
        Method::Get,
        &tmdb("/collection/2344"),
        200,
        &fixture("tmdb_collection_2344.json"),
    );
    recorded.answer(
        Method::Get,
        &tmdb("/discover/movie?with_genres=28"),
        200,
        &fixture("tmdb_trending.json"),
    );
    recorded.answer(
        Method::Get,
        &tmdb("/genre/movie/list"),
        200,
        &fixture("tmdb_genre_movie_list.json"),
    );
    recorded.answer(
        Method::Get,
        &tmdb("/search/multi?query=matrix"),
        200,
        &fixture("tmdb_search_multi.json"),
    );
    recorded.answer(
        Method::Get,
        &tmdb("/search/collection?query=matrix"),
        200,
        &fixture("tmdb_search_collection.json"),
    );
    let out = outbound(recorded.clone());
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines, &policy);
    titles_pass(&deps, &engine, true).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO requests (site, seerr_id, kind, tmdb_id, is_4k, request_status, media_status,
                               status, requested_by, requested_by_id, requested_at, seasons)
         VALUES ('plex', 900, 'movie', 604, false, 'pending', 'pending', 'pending', 'Friend', 7, now(), '{}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();

    let st = state_on(
        &t.pool,
        journal.clone(),
        &[("SINGULARR_TMDB_TOKEN", "test-token")],
        recorded.clone(),
    );
    // The search index of what the library has, as the index loop writes it.
    let report = singularr::search::index::pass(&t.pool, &st.search, &st.metadata)
        .await
        .unwrap();
    assert!(
        report.builtin.is_ok() && report.meilisearch.is_none(),
        "{report:?}"
    );
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let get = |path: &'static str| {
        let app = app.clone();
        async move {
            let (status, _, body) = call(&app, "GET", path, &session, None).await;
            (status, body)
        }
    };

    // A title outside the library: every card says what the library holds of it.
    let (status, matrix) = get("/api/v1/metadata/titles/movie/603").await;
    assert_eq!(status, StatusCode::OK, "{matrix}");
    assert_eq!(matrix["id"], "movie-603");
    assert!(matrix["library"].is_null());
    let state_of = |id: &str| {
        matrix["recommendations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .map(|c| c["state"].clone())
            .unwrap()
    };
    assert_eq!(state_of("movie-604"), "requested");
    assert_eq!(state_of("movie-333371"), "available");
    assert_eq!(state_of("movie-999001"), "missing");
    assert!(
        matrix["similar"][0].get("state").is_none(),
        "a title nobody holds or asked for has no state"
    );
    assert_eq!(matrix["cast"][0]["id"], "person-6384");
    // The second answer comes from the cache: TMDB was asked once.
    let (status, _) = get("/api/v1/metadata/titles/movie/603").await;
    assert_eq!(status, StatusCode::OK);
    let asked = |part: &str| {
        recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains(part))
            .count()
    };
    assert_eq!(asked("/3/movie/603?"), 1);

    // A title the library holds carries its library facts.
    let (status, held) = get("/api/v1/metadata/titles/movie/333371").await;
    assert_eq!(status, StatusCode::OK, "{held}");
    assert_eq!(held["library"]["state"], "available");
    assert_eq!(held["state"], "available");
    // Without a Plex server the library is the manager's.
    assert_eq!(held["library"]["libraryId"], "radarr");
    assert!(held["library"]["library"].is_string());
    assert!(
        held["library"]["plays"].is_null(),
        "plays is null, never a number"
    );
    assert!(held["library"].get("plex").is_none());
    let editions = held["library"]["editions"].as_array().unwrap();
    assert!(!editions.is_empty());
    let file = &editions[0]["files"][0];
    let (copy_id, manager): (i64, String) = sqlx::query_as(
        "SELECT c.id, c.engine FROM copies c JOIN titles t ON t.id = c.title_id
         WHERE t.tmdb_id = 333371 AND c.relative_path = $1",
    )
    .bind(file["fileName"].as_str().unwrap())
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(file["copyId"], copy_id);
    assert_eq!(file["manager"], manager);
    assert!(
        file["fileName"].as_str().unwrap().ends_with(".mkv"),
        "{file}"
    );
    assert!(file["size"].as_i64().unwrap() > 0);
    // A file reads here as it reads in the library table: the product's words, never the
    // names of the parser's values (`H265`, `Eac3`, `WEBDL`).
    assert_eq!(
        (
            file["source"].as_str(),
            file["codec"].as_str(),
            file["hdr"].as_str(),
            file["audio"].as_str()
        ),
        (
            Some("BluRay"),
            Some("HEVC"),
            Some("DV HDR10"),
            Some("EAC3 Atmos 5.1")
        ),
        "{file}"
    );
    // And what it is, one name per fact: the manager's x265 is HEVC.
    assert_eq!(
        file["media"],
        serde_json::json!({"video": "HEVC", "bitDepth": 10, "range": "DV HDR10",
                           "audio": "EAC3 Atmos", "channels": "5.1", "languages": ["eng"]}),
        "{file}"
    );
    assert!(file.get("cutoffMet").is_some() && file["trace"].is_array());
    assert!(
        file["resolution"].is_number() || file["resolution"].is_null(),
        "{file}"
    );
    assert!(held["library"]["protections"].is_array());
    // The history of a held title: the journal's events about it, newest first.
    let history = held["history"].as_array().unwrap();
    assert!(
        history.iter().any(|h| h["event"] == "imported"),
        "{history:?}"
    );
    assert!(history.iter().any(|h| h["event"] == "added"), "{history:?}");
    // Cast and crew with their totals, and everything of them on the credits route.
    assert_eq!(held["castTotal"], held["cast"].as_array().unwrap().len());
    let (status, credits) = get("/api/v1/metadata/titles/movie/333371/credits").await;
    assert_eq!(status, StatusCode::OK, "{credits}");
    assert_eq!(credits["id"], "movie-333371");
    assert!(credits["crew"][0]["dept"].is_string());
    assert_eq!(
        asked("/3/movie/333371?"),
        1,
        "the credits come from the same answer"
    );
    // A requested title outside the library says so, with who asked.
    let (status, asked_for) = get("/api/v1/metadata/titles/movie/604").await;
    assert_eq!(status, StatusCode::OK, "{asked_for}");
    assert_eq!(asked_for["state"], "requested");
    assert_eq!(asked_for["requests"][0]["by"]["name"], "Friend");
    assert_eq!(asked_for["requests"][0]["what"]["type"], "movie");
    assert_eq!(asked_for["requests"][0]["target"], "HD");

    // A season of a show the library does not hold.
    let (status, season) = get("/api/v1/metadata/shows/1396/seasons/1").await;
    assert_eq!(status, StatusCode::OK, "{season}");
    assert_eq!(season["show"], "show-1396");
    assert_eq!(season["episodes"][0]["state"], "missing");
    assert_eq!(season["episodes"][2]["state"], "unaired");
    assert_eq!(season["have"], 0);

    // A person and a collection.
    let (status, person) = get("/api/v1/metadata/people/person-6384").await;
    assert_eq!(status, StatusCode::OK, "{person}");
    assert_eq!(person["credits"]["cast"][0]["role"], "Neo");
    let (status, collection) = get("/api/v1/metadata/collections/2344").await;
    assert_eq!(status, StatusCode::OK, "{collection}");
    assert_eq!(collection["parts"].as_array().unwrap().len(), 3);
    assert_eq!(collection["rich"], true);

    // The collections the library has a part of: 10 Cloverfield Lane's, from the stored
    // record when there is one, else the library's own parts.
    sqlx::query("UPDATE titles SET collection_tmdb_id = 2344, collection = 'The Matrix Collection' WHERE tmdb_id = 333371")
        .execute(&t.pool)
        .await
        .unwrap();
    let (status, all) = get("/api/v1/collections").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    let matrix_parts = &all["collection-2344"];
    assert_eq!(matrix_parts["rich"], true, "{all}");
    assert_eq!(matrix_parts["parts"].as_array().unwrap().len(), 3);
    sqlx::query("UPDATE titles SET collection_tmdb_id = 777, collection = 'Lane Collection' WHERE tmdb_id = 333371")
        .execute(&t.pool)
        .await
        .unwrap();
    recorded.answer(Method::Get, &tmdb("/collection/777"), 404, "{}");
    let (status, all) = get("/api/v1/collections").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    let lane = &all["collection-777"];
    assert_eq!(
        (lane["name"].as_str(), lane["rich"].as_bool()),
        (Some("Lane Collection"), Some(false))
    );
    assert_eq!(lane["parts"][0]["id"], "movie-333371");
    assert_eq!(lane["parts"][0]["state"], "available");

    // A browse list by genre, named by TMDB's genre list.
    let (status, action) = get("/api/v1/discover/genre-movie-28").await;
    assert_eq!(status, StatusCode::OK, "{action}");
    assert_eq!(
        (action["title"].as_str(), action["kind"].as_str()),
        (Some("Action"), Some("movie"))
    );
    assert_eq!(action["totalPages"], 500);
    let (status, _) = get("/api/v1/discover/popular").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Search: the library's titles, the outside ones, people and collections.
    let (status, found) = get("/api/v1/search?q=matrix").await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["titles"][0]["id"], "movie-603");
    assert_eq!(found["people"][0]["id"], "person-6384");
    assert_eq!(found["collections"][0]["id"], "collection-2344");
    let (status, clover) = get("/api/v1/search?q=cloverfield").await;
    assert_eq!(status, StatusCode::OK, "{clover}");
    assert_eq!(clover["library"][0]["id"], "movie-333371");
    assert_eq!(clover["library"][0]["state"], "available");
    assert!(
        clover["collections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "Cloverfield Collection"),
        "the library's collections are found too: {clover}"
    );
    assert!(clover["albums"].is_array() && clover["artists"].is_array());
    let (status, _) = get("/api/v1/search?q=").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Built-in search: its status, typo tolerance where the database has the trigram
    // extension, and a kind that narrows the answer.
    let (status, search_status) = get("/api/v1/search/status").await;
    assert_eq!(status, StatusCode::OK, "{search_status}");
    assert_eq!(search_status["provider"], "postgresql");
    assert_eq!(search_status["configured"], "postgresql");
    assert_eq!(search_status["state"], "ok", "{search_status}");
    assert!(
        search_status["documents"].as_i64().unwrap() >= 3,
        "{search_status}"
    );
    assert!(search_status["lastIndexed"].is_string());
    // The gate's PostgreSQL has the trigram extension (it ships with the server), so the
    // typo-tolerant query is the one tested here.
    assert_eq!(search_status["typoTolerant"], true, "{search_status}");
    let (status, typo) = get("/api/v1/search?q=cloverfeild").await;
    assert_eq!(status, StatusCode::OK, "{typo}");
    assert_eq!(typo["library"][0]["id"], "movie-333371", "{typo}");
    // The query a database without the extension gets: words and prefixes only.
    let kinds = vec!["movie".to_string()];
    let plain = singularr::search::store::search(
        &t.pool,
        &singularr::search::store::Query {
            phrase: "cloverf",
            tsquery: "cloverf:*",
            prefix: "cloverf%",
            contains: "%cloverf%",
            kinds: &kinds,
            limit: 5,
        },
        false,
    )
    .await
    .unwrap();
    assert_eq!(plain[0].0.id, "movie-333371", "{plain:?}");
    let (status, shows) = get("/api/v1/search?q=cloverfield&kind=show").await;
    assert_eq!(status, StatusCode::OK, "{shows}");
    assert!(shows["library"].as_array().unwrap().is_empty(), "{shows}");
    assert!(shows["people"].as_array().unwrap().is_empty());
    let (status, _) = get("/api/v1/search?q=x&kind=everything").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Discover in the client's shape: the billboard, the rows, the genres each with a
    // backdrop, the studios the library has titles of, and the recent requests.
    for list in [
        "/trending/all/week",
        "/movie/popular",
        "/movie/upcoming",
        "/tv/popular",
        "/tv/on_the_air",
    ] {
        recorded.answer(
            Method::Get,
            &tmdb(list),
            200,
            &fixture("tmdb_trending.json"),
        );
    }
    recorded.answer(
        Method::Get,
        &tmdb("/genre/tv/list"),
        200,
        r#"{"genres": [{"id": 18, "name": "Drama"}]}"#,
    );
    recorded.answer(
        Method::Get,
        &tmdb("/tv/1396?append_to_response="),
        200,
        &fixture("tmdb_tv_1396.json"),
    );
    sqlx::query("UPDATE titles SET studio = 'Warner Bros. Pictures' WHERE tmdb_id = 333371")
        .execute(&t.pool)
        .await
        .unwrap();
    let (status, disc) = get("/api/v1/discover").await;
    assert_eq!(status, StatusCode::OK, "{disc}");
    let rows: Vec<&str> = disc["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            "trending",
            "popular-movies",
            "upcoming-movies",
            "popular-shows",
            "on-the-air",
            "recent-requests"
        ]
    );
    assert_eq!(disc["billboard"][0]["id"], "movie-603", "{disc}");
    assert_eq!(disc["billboard"][0]["backdrop"], "/matrix-bd.jpg");
    assert_eq!(disc["billboard"][0]["certification"], "R");
    assert_eq!(disc["billboard"][1]["id"], "show-1396");
    let action = disc["genres"]["movie"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["key"] == "genre-movie-28")
        .unwrap();
    assert_eq!(action["backdrop"], "/matrix-bd.jpg");
    assert_eq!(disc["genres"]["show"][0]["key"], "genre-show-18");
    assert_eq!(disc["genres"]["show"][0]["backdrop"], "/bb-bd.jpg");
    assert_eq!(disc["studios"][0]["key"], "studio-174", "{disc}");
    assert_eq!(disc["studios"][0]["logo"], "/wb.png");
    assert!(disc["networks"].as_array().unwrap().is_empty());
    let recent = &disc["rows"][5]["items"][0];
    assert_eq!(
        (recent["id"].as_str(), recent["state"].as_str()),
        (Some("movie-604"), Some("requested"))
    );
    let (status, list) = get("/api/v1/discover/recent-requests").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["items"][0]["id"], "movie-604");

    // Nothing reached TMDB but GET.
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));

    // Without a TMDB token a record is a 502 that says why, and a stored one is still served.
    let bare = routes::router(state_on(&t.pool, journal.clone(), &[], Recorded::new()));
    let (status, _, body) = call(
        &bare,
        "GET",
        "/api/v1/metadata/titles/movie/605",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(body.to_string().contains("SINGULARR_TMDB_TOKEN"));
    t.drop_db().await;
}

#[tokio::test]
async fn cached_ratings_keep_kind_counts_stale_success_and_public_fields() {
    use singularr::catalog::model::TitleKind;
    use singularr::requests::{ratings, store::face_ratings};
    let Some(t) = TestDb::new("ratings").await else {
        return;
    };
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    recorded.answer(
        Method::Get,
        "/movie/42/ratingscombined",
        200,
        r#"{"rt":{"criticsScore":48,"audienceScore":0,"audienceRating":"Spilled"}}"#,
    );
    recorded.answer(
        Method::Get,
        "/tv/42/ratings",
        200,
        r#"{"criticsScore":81,"criticsRating":"Certified Fresh"}"#,
    );
    let (a, b) = tokio::join!(
        ratings::refresh(&t.pool, site.as_ref(), TitleKind::Movie, 42),
        ratings::refresh(&t.pool, site.as_ref(), TitleKind::Movie, 42)
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(recorded.urls_seen().len(), 1);
    ratings::refresh(&t.pool, site.as_ref(), TitleKind::Show, 42)
        .await
        .unwrap();
    for (path, body) in [
        (
            "/movie/42?append_to_response=credits",
            serde_json::json!({"id":42,"vote_average":0,"vote_count":10}),
        ),
        (
            "/tv/42?append_to_response=credits",
            serde_json::json!({"id":42,"vote_average":0,"vote_count":0}),
        ),
        (
            "/movie/41?append_to_response=credits",
            serde_json::json!({"id":42,"vote_average":9,"vote_count":2}),
        ),
    ] {
        singularr::metadata::store::put(&t.pool, path, Some(&body))
            .await
            .unwrap();
    }
    let movie = ("movie".to_string(), 42);
    let show = ("show".to_string(), 42);
    let keys = [movie.clone(), show.clone(), movie.clone()];
    let show_id:i64 = sqlx::query_scalar("INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,imdb_id) VALUES('show:test-42','show',42,'Test show','test show','tt1234567') RETURNING id").fetch_one(&t.pool).await.unwrap();
    sqlx::query("INSERT INTO title_server(server,rating_key,title_id,audience_image,audience_rating,server_kind) VALUES('server','42',$1,'imdb://image.rating',8.3,'plex')").bind(show_id).execute(&t.pool).await.unwrap();
    use singularr_sdk::model::RtClassification::*;
    sqlx::query("INSERT INTO title_server(server,rating_key,title_id,audience_image,audience_rating,server_kind) VALUES('server','43',$1,'rottentomatoes://image.rating.upright',7.4,'plex')")
        .bind(show_id).execute(&t.pool).await.unwrap();
    // Unrecognized or cross-publisher labels in old connector JSON must never leave the restricted view.
    sqlx::query("UPDATE request_rating_sets SET readings=jsonb_set(readings,'{0,classification}', to_jsonb('some-private-connector-text'::text)) WHERE kind='movie'")
        .execute(&t.pool).await.unwrap();
    let before = face_ratings(&t.pool, &keys).await.unwrap();
    assert!(
        before[&movie]
            .iter()
            .any(|r| r.source == "rtCritics" && r.classification.is_none())
    );
    assert!(
        before[&movie]
            .iter()
            .any(|r| r.source == "rtAudience" && r.classification == Some(Spilled))
    );
    assert!(
        before[&show]
            .iter()
            .any(|r| r.source == "rtCritics" && r.classification == Some(CertifiedFresh))
    );
    assert!(
        before[&show]
            .iter()
            .any(|r| r.source == "rtAudience" && r.classification == Some(Upright))
    );
    assert_eq!(before[&movie].len(), 3);
    assert!(before[&movie].iter().any(|r| r.source == "tmdb"
        && r.score == 0.0
        && r.votes == Some(10)
        && r.observed_at.is_some()));
    assert!(
        before[&movie]
            .iter()
            .any(|r| r.source == "rtAudience" && r.score == 0.0)
    );
    assert_eq!(before[&show].len(), 3);
    assert!(
        before[&show]
            .iter()
            .any(|r| r.source == "rtCritics" && r.score == 81.0)
    );
    assert!(before[&show].iter().any(|r| r.source == "imdb"
        && r.via == "plex"
        && r.score == 8.3
        && r.url.as_deref() == Some("https://www.imdb.com/title/tt1234567")));
    // A failed read keeps the scores it had, says why, and waits longer the second time. A 500 is
    // the site's answer; a gateway's 502 to 504 is none and backs nothing off (`requests_holds`).
    for (status, body, reason, wait) in [
        (500, "{}", "Service error", "5 minutes"),
        (
            200,
            r#"{"error":"temporary provider failure"}"#,
            "Provider error",
            "1 hour",
        ),
    ] {
        sqlx::query("UPDATE request_rating_sets SET retry_at=now() WHERE kind='movie'")
            .execute(&t.pool)
            .await
            .unwrap();
        recorded.answer_once(Method::Get, "/movie/42/ratingscombined", status, body, &[]);
        ratings::refresh(&t.pool, site.as_ref(), TitleKind::Movie, 42)
            .await
            .unwrap();
        assert_eq!(before, face_ratings(&t.pool, &keys).await.unwrap());
        let (said, waits): (String, bool) = sqlx::query_as(
            "SELECT error, retry_at BETWEEN now() + $1::interval - interval '1 minute'
                                    AND now() + $1::interval
             FROM request_rating_sets WHERE connector='seerr' AND kind='movie' AND tmdb_id=42",
        )
        .bind(wait)
        .fetch_one(&t.pool)
        .await
        .unwrap();
        assert_eq!(said, reason);
        assert!(waits, "{wait}");
    }
    t.drop_db().await;
}

#[tokio::test]
async fn ratings_batches_share_capacity_and_keep_missing_scores_distinct_from_zero() {
    use singularr::catalog::model::TitleKind;
    use singularr::requests::{ratings, store};
    let Some(t) = TestDb::new("rating_batches").await else {
        return;
    };
    sqlx::raw_sql("INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
          SELECT kind||'-'||n,kind,n,'Fixture','fixture' FROM generate_series(1,30) n CROSS JOIN (VALUES ('movie'),('show')) k(kind);
        INSERT INTO title_server(server,rating_key,title_id,server_kind,critic_image,critic_rating)
          SELECT 'server',id::text,id,'plex',CASE WHEN tmdb_id BETWEEN 11 AND 20 THEN 'rottentomatoes://image.rating.rotten' END,0 FROM titles;
        INSERT INTO request_rating_sets(connector,kind,tmdb_id,retry_at) SELECT 'seerr',kind,tmdb_id,now()-interval '1 hour' FROM titles WHERE tmdb_id>20;
        INSERT INTO discover_items(list,position,kind,tmdb_id,title) SELECT 'popular',n,'show',n,'Discover' FROM generate_series(29,60) n")
        .execute(&t.pool).await.unwrap();
    let due = store::due_ratings(&t.pool, "seerr", 12).await.unwrap();
    let unique: std::collections::HashSet<_> = due.iter().collect();
    assert_eq!((due.len(), unique.len()), (12, 12));
    for kind in ["movie", "show"] {
        let has = |first, last| {
            due.iter()
                .any(|(k, id)| k == kind && (first..=last).contains(id))
        };
        assert!(has(1, 10) && has(11, 20) && has(21, 30), "{due:?}");
    }
    assert!(due.iter().any(|(_, n)| *n > 30));
    let recorded = Recorded::new();
    let site = seerr_site(&outbound(recorded.clone()));
    recorded.answer(Method::Get, "/ratings", 404, "{}");
    let (first, second) = tokio::join!(
        ratings::warm(&t.pool, site.as_ref()),
        ratings::warm(&t.pool, site.as_ref())
    );
    let reports = [first.unwrap(), second.unwrap()];
    assert!(
        reports.iter().any(|r| r.contains("12 without scores")),
        "{reports:?}"
    );
    assert!(reports.iter().any(|r| r.contains("window")), "{reports:?}");
    assert_eq!(recorded.urls_seen().len(), 12);
    let empty:i64=sqlx::query_scalar("SELECT count(*) FROM request_rating_sets WHERE observed_at IS NOT NULL AND readings='[]' AND retry_at>now()+interval '6 days'").fetch_one(&t.pool).await.unwrap();
    assert_eq!(empty, 12);
    recorded.answer_once(
        Method::Get,
        "/tv/100/ratings",
        429,
        "{}",
        &[("Retry-After", "900")],
    );
    ratings::refresh(&t.pool, site.as_ref(), TitleKind::Show, 100)
        .await
        .unwrap();
    ratings::refresh(&t.pool, site.as_ref(), TitleKind::Movie, 101)
        .await
        .unwrap();
    assert_eq!(recorded.urls_seen().len(), 13);
    let paused:bool=sqlx::query_scalar("SELECT blocked_until>now()+interval '14 minutes' FROM request_rating_windows WHERE connector='seerr'").fetch_one(&t.pool).await.unwrap();
    assert!(paused);
    t.drop_db().await;
}
