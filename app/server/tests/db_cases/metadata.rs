//! Metadata: the TMDB routes with the library state, cached ratings and their batches.
use super::*;

#[tokio::test]
async fn artwork_rollback_preserves_links_if_a_later_migration_is_installed() {
    use super::native_monitoring_down::applied;
    let Some(t) = TestDb::new("artwork_down").await else {
        return;
    };
    let mut conn = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO artwork_references (source, artwork) VALUES (repeat('a',64),repeat('b',64));
         INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         SELECT max(version)+1, 'later', true, 'test'::bytea, 0 FROM _sqlx_migrations",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let err = sqlx::raw_sql(include_str!("../../rollback/0111_webhook_replays.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    assert!(
        err.to_string()
            .contains("Another migration was applied after 0111")
    );
    let err = sqlx::raw_sql(include_str!(
        "../../rollback/0110_movie_rule_observations.sql"
    ))
    .execute(&mut *conn)
    .await
    .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    assert!(
        err.to_string()
            .contains("Another migration was applied after 0110")
    );
    let err = sqlx::raw_sql(include_str!("../../rollback/0109_viewer_artwork.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    assert!(
        err.to_string()
            .contains("Another migration was applied after 0109")
    );
    let err = sqlx::raw_sql(include_str!("../../rollback/0105_artwork_references.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(
        err.to_string()
            .contains("Another migration was applied after 0105")
    );
    assert!(applied(&t.pool, 105).await);
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM artwork_references")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(links, 1);
    t.drop_db().await;
}

#[tokio::test]
async fn title_artwork_belongs_to_the_current_record_and_owner() {
    use serde_json::json;
    use singularr::catalog::model::TitleKind;
    use singularr::metadata::{
        records::{localized, title_path},
        store,
    };
    let Some(t) = TestDb::new("title_art").await else {
        return;
    };
    let data = Folder::new("title-art");
    let env = [("SINGULARR_DATA_DIR", data.0.to_str().unwrap())];
    let mock = Recorded::new();
    let poster_color = [18, 80, 123];
    let backdrop_color = [134, 50, 74];
    let hash = |[r, g, b]: [u8; 3]| {
        singularr_platform::smtp::base64(
            &singularr::metadata::thumbhash::encode(20, 30, &[r, g, b, 255].repeat(600)).unwrap(),
        )
    };
    let expected = hash(poster_color);
    let wide = hash(backdrop_color);
    assert_ne!(expected, wide);
    for (image, color) in [
        ("w500/dock.png", poster_color),
        ("w1280/pier.png", backdrop_color),
    ] {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let rgb = image::RgbImage::from_pixel(20, 30, image::Rgb(color));
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        mock.answer_bytes_with(
            Method::Get,
            &format!("https://image.tmdb.org/t/p/{image}"),
            200,
            bytes.get_ref(),
            &[("content-type", "image/png")],
        );
    }
    let state = state_on(&t.pool, Journal::new(), &env, mock.clone());
    let (key, _) = granted(&state, "Library", vec![Grant::only(Area::Library, &[])]).await;
    let app = routes::router(state);
    let owner = &[("x-auth-request-email", "owner@example.com")];
    let reader = &[("authorization", key.as_str())];
    let title = "/api/v1/metadata/titles/movie/819";
    let path = title_path(TitleKind::Movie, 819);
    let mut raw =
        json!({"id":819,"title":"Dock","poster_path":"/dock.png","backdrop_path":"/pier.png"});
    store::put(&t.pool, &path, Some(&raw)).await.unwrap();
    let (status, _, first) = call(&app, "GET", title, owner, None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let poster = first["poster"].as_str().unwrap();
    let backdrop = first["backdrop"].as_str().unwrap();
    assert!(
        poster.starts_with(&format!("{title}/artwork/poster/")),
        "{poster}"
    );
    assert!(backdrop.starts_with(&format!("{title}/artwork/backdrop/")));
    assert!(first.get("posterHash").is_none() && first.get("backdropHash").is_none());
    assert_eq!(
        call(&app, "GET", poster, reader, None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, "GET", poster, &[], None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert!(mock.urls_seen().is_empty());
    for (url, color) in [(poster, poster_color), (backdrop, backdrop_color)] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(url)
                    .header(owner[0].0, owner[0].1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["cache-control"], "private, no-store");
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        let body = axum::body::to_bytes(res.into_body(), 8 * 1024 * 1024)
            .await
            .unwrap();
        let picture = image::load_from_memory(&body).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (20, 30));
        // Opaque images are rendered as JPEG. Compare the measured
        // color with rounding tolerance, but require exact hash bytes.
        for (actual, expected) in picture.get_pixel(0, 0).0.into_iter().zip(color) {
            assert!(actual.abs_diff(expected) <= 2);
        }
    }
    assert_eq!(mock.urls_seen().len(), 2);
    let offline = Recorded::new();
    let restart = routes::router(state_on(&t.pool, Journal::new(), &env, offline.clone()));
    let (_, _, cached) = call(&restart, "GET", title, owner, None).await;
    assert_eq!(cached["posterHash"], expected);
    assert_eq!(cached["backdropHash"], wide);
    // The same recorded images are eligible only through the viewer's own list.
    use singularr::requests::store as rs;
    let (role, face) = face_role(&t).await;
    let viewer = |kind: &'static str, id: i64| {
        let face = &face;
        async move {
            let art = rs::face_artwork(face, &[id]).await?;
            Ok::<_, sqlx::Error>((
                art.poster(kind, id, Some("/dock.png")).map(str::to_owned),
                art.backdrop(kind, id, Some("/pier.png")).map(str::to_owned),
            ))
        }
    };
    assert_eq!(viewer("movie", 819).await.unwrap(), (None, None));
    sqlx::query("INSERT INTO discover_items(list,position,kind,tmdb_id,title,poster_path,backdrop_path,fetched_at)
         VALUES ('popular',0,'movie',819,'Dock','/dock.png','/pier.png',now()),
                ('popular',1,'show',819,'Pier','/pier.png','/dock.png',now())")
       .execute(&t.pool).await.unwrap();
    let visible = rs::face_discover(&face).await.unwrap();
    sqlx::query("UPDATE artwork_references SET thumbhash=NULL WHERE source=$1")
        .bind(poster.rsplit('/').next().unwrap())
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        viewer("movie", 819).await.unwrap(),
        (None, Some(wide.clone()))
    );
    assert_eq!(
        call(&restart, "GET", poster, owner, None).await.0,
        StatusCode::OK
    );
    assert!(offline.urls_seen().is_empty());
    assert_eq!(visible.len(), 2);
    let record = json!(visible[0]);
    assert_eq!(record["posterHash"], expected);
    assert_eq!(record["backdropHash"], wide);
    assert!(record.get("source").is_none() && record.get("artwork").is_none());
    assert_eq!(
        viewer("movie", 819).await.unwrap(),
        (Some(expected.clone()), Some(wide.clone()))
    );
    assert_eq!(viewer("movie", 820).await.unwrap(), (None, None));
    assert_eq!(viewer("show", 819).await.unwrap(), (None, None));
    assert!(visible[1].poster_hash.is_none() && visible[1].backdrop_hash.is_none());
    sqlx::query("UPDATE discover_items SET poster_path='/changed.png' WHERE kind='movie'")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        viewer("movie", 819).await.unwrap(),
        (None, Some(wide.clone()))
    );
    sqlx::query("DELETE FROM discover_items")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(viewer("movie", 819).await.unwrap(), (None, None));
    assert_eq!(
        call(&restart, "GET", poster, owner, None).await.0,
        StatusCode::OK
    );
    let (status, _, external) = call(&restart, "GET", title, reader, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(external["poster"], "/dock.png");
    assert!(external.get("posterHash").is_none());
    for (header, value) in [owner[0], reader[0]] {
        let res = restart
            .clone()
            .oneshot(
                Request::builder()
                    .uri(title)
                    .header(header, value)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
    }
    let other = title_path(TitleKind::Show, 819);
    store::put(&t.pool, &other, Some(&raw)).await.unwrap();
    let show = poster.replace("/movie/", "/show/");
    assert_eq!(
        call(&restart, "GET", &show, owner, None).await.0,
        StatusCode::NOT_FOUND
    );
    store::put(
        &t.pool,
        &other,
        Some(&json!({"id":819,"name":"Pier","poster_path":"/dock.png"})),
    )
    .await
    .unwrap();
    assert_eq!(
        call(&restart, "GET", &show, owner, None).await.0,
        StatusCode::OK
    );
    // The movie index caches the base page across callers. Only the
    // owner's returned rows can refer to the local title image.
    sqlx::raw_sql("INSERT INTO movie_browse_titles(title_id,sort_title,sort_key,item,facets,search_text)
        VALUES (819,'dock',NULL,'{\"title\":\"Dock\",\"id\":\"movie-819\",\"poster\":\"/dock.png\",\"state\":\"available\",\"files\":1,\"size\":10}', '{}','dock');
        UPDATE movie_browse_state SET ready=true, generation=generation+1;
        INSERT INTO titles(ext_key,kind,title,sort_title,tmdb_id,poster_url)
          VALUES ('pier','show','Pier','pier',819,'/dock.png');")
        .execute(&t.pool).await.unwrap();
    let movies = "/api/v1/library/movies/browse";
    let shows = "/api/v1/library/shows/browse";
    for (uri, local) in [(movies, poster), (shows, show.as_str())] {
        let mut previous = None;
        for (auth, owned) in [
            (reader, false),
            (owner, true),
            (reader, false),
            (owner, true),
        ] {
            let (status, _, page) = call(&restart, "GET", uri, auth, None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let rows = table_rows(&page);
            assert_eq!(rows.len(), 1, "{page}");
            let row = &rows[0];
            if owned {
                assert_eq!(row["poster"], local, "{row:?}");
                assert_eq!(row["posterHash"], expected);
            } else {
                assert_eq!(row["poster"], "/dock.png");
                assert!(row.get("posterHash").is_none());
            }
            assert!(row["selectionId"].is_string());
            if let Some(first) = previous.as_ref() {
                assert_eq!(first, &row["selectionId"]);
            }
            previous = Some(row["selectionId"].clone());
        }
    }
    let mut translated = raw.clone();
    translated["poster_path"] = json!("/spanish.png");
    store::put(&t.pool, &localized(&path, "es-ES"), Some(&translated))
        .await
        .unwrap();
    for language in ["es-ES", "en-US"] {
        let body = json!({"values":{"general.language":language}}).to_string();
        let (status, _, saved) =
            call(&restart, "PATCH", "/api/v1/settings", owner, Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let (_, _, local) = call(&restart, "GET", title, owner, None).await;
        if language == "es-ES" {
            let (_, _, movies_page) = call(&restart, "GET", movies, owner, None).await;
            let rows = table_rows(&movies_page);
            assert_eq!(rows[0]["poster"], "/dock.png");
            assert!(rows[0].get("posterHash").is_none());
            assert_ne!(local["poster"], poster);
            assert!(local.get("posterHash").is_none());
            assert_eq!(
                call(&restart, "GET", poster, owner, None).await.0,
                StatusCode::NOT_FOUND
            );
        } else {
            assert_eq!(local["poster"], poster);
            assert_eq!(local["posterHash"], expected);
        }
        assert_eq!(local["backdropHash"], wide);
    }
    // A retained reference whose bytes were evicted must not cause a
    // provider request from a browse page.
    let gone = sqlx::query("UPDATE artwork_references SET artwork=repeat('0',64) WHERE source=$1")
        .bind(poster.rsplit('/').next().unwrap())
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(gone.rows_affected(), 1);
    for uri in [movies, shows] {
        let (status, _, page) = call(&restart, "GET", uri, owner, None).await;
        assert_eq!(status, StatusCode::OK);
        let rows = table_rows(&page);
        assert_eq!(rows[0]["poster"], "/dock.png");
        assert!(rows[0].get("posterHash").is_none());
        for (header, value) in [owner[0], reader[0]] {
            let res = restart
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header(header, value)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            assert_eq!(
                res.headers()
                    .get("cache-control")
                    .and_then(|v| v.to_str().ok()),
                Some("private, no-store")
            );
        }
    }
    assert!(offline.urls_seen().is_empty());
    raw["poster_path"] = json!("/boat.png");
    store::put(&t.pool, &path, Some(&raw)).await.unwrap();
    assert_eq!(
        call(&restart, "GET", poster, owner, None).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, _, changed) = call(&restart, "GET", title, owner, None).await;
    assert!(changed.get("posterHash").is_none());
    assert_eq!(changed["backdropHash"], wide);
    assert!(offline.urls_seen().is_empty());
    let absent = changed["poster"].as_str().unwrap();
    offline.answer(
        Method::Get,
        "https://image.tmdb.org/t/p/w500/boat.png",
        503,
        "{}",
    );
    assert_eq!(
        call(&restart, "GET", absent, owner, None).await.0,
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        call(&restart, "GET", backdrop, owner, None).await.0,
        StatusCode::OK
    );
    raw["poster_path"] = json!("//example.org/file.png");
    store::put(&t.pool, &path, Some(&raw)).await.unwrap();
    let (_, _, invalid) = call(&restart, "GET", title, owner, None).await;
    assert!(invalid["poster"].is_null());
    assert!(invalid.get("posterHash").is_none());
    assert_eq!(invalid["backdropHash"], wide);
    assert_eq!(
        call(&restart, "GET", absent, owner, None).await.0,
        StatusCode::NOT_FOUND
    );
    raw["id"] = json!(900);
    store::put(&t.pool, &path, Some(&raw)).await.unwrap();
    assert_eq!(
        call(&restart, "GET", backdrop, owner, None).await.0,
        StatusCode::NOT_FOUND
    );
    // A custom viewer role retains its original SELECT and no access to the table.
    let mut conn = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(crate::rollbacks::back_to(110))
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../rollback/0110_movie_rule_observations.sql"
    ))
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0109_viewer_artwork.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    assert!(!super::native_monitoring_down::applied(&t.pool, 109).await);
    sqlx::query("SELECT poster_path,backdrop_path FROM face_discover LIMIT 0")
        .execute(&face)
        .await
        .unwrap();
    assert!(denied(
        &sqlx::query("SELECT * FROM artwork_references")
            .execute(&face)
            .await
            .unwrap_err()
    ));
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn the_households_lists_come_from_tmdb_without_seerr() {
    use singularr::requests::{store::face_discover, sync::own_discover_pass};
    let Some(t) = TestDb::new("own_discover").await else {
        return;
    };
    let recorded = Recorded::new();
    let list = |path: &str| format!("https://api.themoviedb.org/3{path}");
    for path in [
        "/trending/all/week",
        "/movie/popular",
        "/movie/upcoming",
        "/tv/popular",
    ] {
        recorded.answer(
            Method::Get,
            &list(path),
            200,
            &fixture("tmdb_trending.json"),
        );
    }
    let with = |more: &[(&str, &str)]| {
        let mut env = vec![("SINGULARR_TMDB_TOKEN", "test-token")];
        env.extend_from_slice(more);
        state_on(&t.pool, Journal::new(), &env, recorded.clone())
    };
    // The job runs where no Seerr is connected.
    let own = |st: &AppState| {
        runtime_jobs::schedules(&st.config, &st.settings, Some(&st.engines))
            .iter()
            .any(|s| s.key == "singularr:discover")
    };
    let st = with(&[]);
    assert!(own(&st));
    assert!(!own(&with(&[
        ("SEERR_URL", SEERR),
        ("SEERR_API_KEY", "test-key")
    ])));

    // What Seerr left is replaced, each title with TMDB's own rating and no person among them.
    sqlx::query("INSERT INTO discover_items(list,position,kind,tmdb_id,title,rating) VALUES ('trending',0,'movie',5,'Left by Seerr',5)")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(own_discover_pass(&t.pool, &st.metadata).await, 4);
    let kept = face_discover(&t.pool).await.unwrap();
    let trending: Vec<_> = kept.iter().filter(|i| i.list == "trending").collect();
    assert_eq!(
        trending
            .iter()
            .map(|i| (i.kind.as_str(), i.tmdb_id, i.title.as_str(), i.year))
            .collect::<Vec<_>>(),
        [
            ("movie", 603, "The Matrix", Some(1999)),
            ("show", 1396, "Breaking Bad", Some(2008))
        ]
    );
    let rating = &trending[0].rating_sources[0];
    assert_eq!(
        (rating.source.as_str(), rating.via.as_str()),
        ("tmdb", "tmdb")
    );

    // An empty answer leaves the kept list.
    sqlx::query("DELETE FROM metadata_cache")
        .execute(&t.pool)
        .await
        .unwrap();
    recorded.answer(
        Method::Get,
        &list("/trending/all/week"),
        200,
        r#"{"page":1,"results":[]}"#,
    );
    assert_eq!(own_discover_pass(&t.pool, &st.metadata).await, 3);
    assert_eq!(
        face_discover(&t.pool).await.unwrap().len(),
        kept.len(),
        "the list stays"
    );
}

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
    // No media server is read and no play was kept. One that was kept is still shown.
    assert!(held["plays"].is_null(), "{held}");
    sqlx::query(
        "INSERT INTO plays (server, kind, title, title_id, account_name, started_at, stopped_at)
         SELECT 'plex', 'movie', title, id, 'viewer', now() - interval '3 hours', now()
         FROM titles WHERE tmdb_id = 333371",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (_, played) = get("/api/v1/metadata/titles/movie/333371").await;
    assert_eq!(played["plays"]["count"], 1, "{played}");
    assert_eq!(played["plays"]["recent"][0]["person"]["name"], "viewer");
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
    // A held show whose network no stored answer has, under the name its catalog gives it; and the
    // list of a genre whose one title in the rows shows its picture on another genre.
    sqlx::query(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, network)
         VALUES ('show:1399', 'show', 1399, 'Held show', 'held show', 'HBO (US)')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let thrones = fixture("tmdb_tv_1396.json")
        .replacen("\"id\": 1396", "\"id\": 1399", 1)
        .replace("\"AMC\"", "\"HBO\"")
        .replace("\"id\": 174", "\"id\": 49");
    recorded.answer(
        Method::Get,
        &tmdb("/tv/1399?append_to_response="),
        200,
        &thrones,
    );
    recorded.answer(
        Method::Get,
        &tmdb("/discover/movie?with_genres=878"),
        200,
        r#"{"page": 1, "results": [{"id": 603, "title": "The Matrix", "backdrop_path": "/matrix-bd.jpg"},
            {"id": 157336, "title": "Interstellar", "backdrop_path": "/interstellar-bd.jpg"}]}"#,
    );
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
    // Learned at this visit from the held show.
    assert_eq!(disc["networks"][0]["key"], "network-49", "{disc}");
    assert_eq!(disc["networks"][0]["name"], "HBO");
    let science = disc["genres"]["movie"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["key"] == "genre-movie-878")
        .unwrap();
    assert_eq!(science["backdrop"], "/interstellar-bd.jpg", "{disc}");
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
    assert!(body.to_string().contains("TMDB is not connected"));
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

/// A card has a show's episodes held and wanted, as the show's own page counts them (#834): one of
/// three held is `partial` on every card, in the search too, not `available`.
#[tokio::test]
async fn a_card_counts_the_episodes_of_a_show() {
    let Some(t) = TestDb::new("card_episodes").await else {
        return;
    };
    sqlx::query(
        "INSERT INTO libraries (id, name) VALUES ('sonarr', 'Shows') ON CONFLICT DO NOTHING",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let mut shows = Vec::new();
    for (tmdb, files) in [(990_001_i64, 1), (990_002, 3)] {
        let title: i64 = sqlx::query_scalar(
            "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year, original_language)
             VALUES ('show:' || $1, 'show', $1, 'Series ' || $1, 'series', 2020, 'English') RETURNING id",
        )
        .bind(tmdb)
        .fetch_one(&t.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, path,
                                        file_count, episode_count, total_episode_count)
             VALUES ('sonarr', $1, $2, 'sonarr', '/shows/' || $1, $3, 3, 3)",
        )
        .bind(tmdb)
        .bind(title)
        .bind(files)
        .execute(&t.pool)
        .await
        .unwrap();
        shows.push(title);
    }
    // `labels::card_state` makes the word of these: `partial` for the first, `available` for the other.
    let counts = singularr::catalog::store::episode_counts(&t.pool, &shows)
        .await
        .unwrap();
    assert_eq!(counts[&shows[0]], (1, 3));
    assert_eq!(counts[&shows[1]], (3, 3));
    t.drop_db().await;
}
