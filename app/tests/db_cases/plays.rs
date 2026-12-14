//! The media server pass: libraries, ratings, plays, music and sessions.
use super::*;

#[tokio::test]
async fn the_plex_server_gives_libraries_ratings_plays_music_and_sessions() {
    let Some(t) = TestDb::new("plex").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let at = |path: &str| format!("{PLEX}{path}");
    recorded.answer(Method::Get, &at("/"), 200, &fixture("plex_root.json"));
    recorded.answer(
        Method::Get,
        &at("/library/sections"),
        200,
        &fixture("plex_library_sections.json"),
    );
    // The first movie of the section is 10 Cloverfield Lane, which the catalog holds.
    let movies = fixture("plex_section_movies.json")
        .replacen("tmdb://11974", "tmdb://333371", 1)
        .replacen("imdb://tt0096734", "imdb://tt1179933", 1);
    recorded.answer(
        Method::Get,
        &at("/library/sections/1/all?includeGuids=1&type=1"),
        200,
        &movies,
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/2/all?includeGuids=1&type=2"),
        200,
        "{\"MediaContainer\": {\"size\": 0}}",
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/5/all?includeGuids=1&type=1"),
        200,
        "{\"MediaContainer\": {\"size\": 0}}",
    );
    for (kind, file) in [
        (8, "plex_music_artists.json"),
        (9, "plex_music_albums.json"),
        (10, "plex_music_tracks.json"),
    ] {
        recorded.answer(
            Method::Get,
            &at(&format!(
                "/library/sections/6/all?includeGuids=1&type={kind}"
            )),
            200,
            &fixture(file),
        );
    }
    recorded.answer(
        Method::Get,
        &at("/status/sessions"),
        200,
        &fixture("plex_sessions.json"),
    );
    recorded.answer_with(
        Method::Get,
        &at("/photo/:/transcode"),
        200,
        "not really a jpeg",
        &[("content-type", "image/jpeg")],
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
    let server: Arc<dyn singularr::engines::MediaServer> = Arc::new(
        singularr::engines::plex::Plex::new(
            &singularr::core::config::MediaServerConfig {
                id: "plex".to_string(),
                kind: singularr::core::config::MediaServerKind::Plex,
                url: Some(PLEX.to_string()),
                secret: Some("plex-token".to_string()),
                web_url: None,
            },
            out.clone(),
        )
        .unwrap(),
    );
    let ok = singularr::lifecycle::server::server_pass(&deps, &server)
        .await
        .unwrap();
    assert_eq!(ok.version.as_deref(), Some("1.43.5.11079-b3b13e506"));
    assert_eq!(ok.counts["sections"], 4);
    assert_eq!(ok.counts["titles_matched"], 1);
    assert_eq!(ok.counts["albums"], 2);

    // The sections are libraries of the server, beside the Radarr library that holds copies.
    let libraries = catalog::libraries(&t.pool).await.unwrap();
    let plex: Vec<(&str, Option<&str>)> = libraries
        .iter()
        .filter(|l| l.integration.as_deref() == Some("plex"))
        .map(|l| (l.id.as_str(), l.kind.as_deref()))
        .collect();
    assert_eq!(plex.len(), 4, "{libraries:?}");
    assert!(plex.contains(&("plex-6", Some("music"))));
    assert!(plex.contains(&("plex-5", Some("homevideo"))));
    // A second pass changes nothing.
    singularr::lifecycle::server::server_pass(&deps, &server)
        .await
        .unwrap();
    assert_eq!(
        catalog::libraries(&t.pool).await.unwrap().len(),
        libraries.len()
    );
    // A server that answers with no section at all (it is starting, its answer changed shape)
    // is refused: the pass fails and the libraries stay.
    recorded.answer(
        Method::Get,
        &at("/library/sections"),
        200,
        r#"{"MediaContainer": {"size": 0}}"#,
    );
    let refused = singularr::lifecycle::server::server_pass(&deps, &server)
        .await
        .unwrap_err();
    assert!(refused.contains("no section"), "{refused}");
    assert_eq!(
        catalog::libraries(&t.pool).await.unwrap().len(),
        libraries.len(),
        "a refused listing removes nothing"
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections"),
        200,
        &fixture("plex_library_sections.json"),
    );

    let st = state_on(
        &t.pool,
        journal.clone(),
        &[
            ("PLEX_URL", PLEX),
            ("PLEX_TOKEN", "plex-token"),
            ("SINGULARR_TMDB_TOKEN", "test-token"),
        ],
        recorded.clone(),
    );
    singularr::search::index::pass(&t.pool, &st.search, &st.metadata)
        .await
        .unwrap();
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let held = fixture("tmdb_movie_603.json").replacen("\"id\": 603", "\"id\": 333371", 1);
    recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/333371?append_to_response=",
        200,
        &held,
    );
    let (status, _, record) = call(
        &app,
        "GET",
        "/api/v1/metadata/titles/movie/333371",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["ratings"]["rt"]["critics"], 57);
    assert_eq!(record["ratings"]["rt"]["audience"], 71);
    assert_eq!(record["library"]["plays"]["count"], 0);
    // The title is in the server's Movies section, and its Plex link names the server's
    // machine identifier and the item.
    assert_eq!(record["library"]["libraryId"], "plex-1", "{record}");
    assert_eq!(record["library"]["library"], "Movies");
    assert_eq!(record["library"]["plex"]["key"], "/library/metadata/109882");
    let url = record["library"]["plex"]["url"].as_str().unwrap();
    assert!(
        url.starts_with("https://app.plex.tv/desktop/#!/server/0123456789abcdef/details?key="),
        "{url}"
    );

    let (status, _, playing) = call(&app, "GET", "/api/v1/server/sessions", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{playing}");
    assert_eq!(playing["configured"], true);
    assert_eq!(playing["sessions"][0]["decision"], "transcode");
    assert_eq!(playing["sessions"][1]["show"], "Breaking Bad");

    let (status, _, music) = call(&app, "GET", "/api/v1/music", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{music}");
    let albums = music["albums"].as_array().unwrap();
    assert_eq!(albums.len(), 2);
    let first = albums.iter().find(|a| a["id"] == "album-120210").unwrap();
    assert_eq!(first["label"], "Interscope Records");
    assert_eq!(first["format"], "MP3");
    // A cover is an address the browser can load.
    assert_eq!(first["cover"], "/api/v1/music/albums/album-120210/cover");
    assert!(albums.iter().any(|a| {
        a["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "no-cover")
    }));
    assert_eq!(music["problemLabels"]["no-cover"], "No cover");
    assert_eq!(music["artists"][0]["id"], "artist-120209");
    assert!(music["artists"][0]["photo"].is_string() || music["artists"][0]["photo"].is_null());

    // An album with its tracks, and an artist with their albums, from the server.
    let (status, _, record) = call(
        &app,
        "GET",
        "/api/v1/music/albums/album-120210",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{record}");
    let tracks = record["tracks"].as_array().unwrap();
    assert!(!tracks.is_empty(), "{record}");
    assert_eq!(tracks[0]["format"], "MP3");
    assert!(tracks[0]["duration"].is_number() && tracks[0]["disc"].is_number());
    assert!(
        record["path"]
            .as_str()
            .unwrap()
            .contains("When Your Heart Stops Beating")
    );
    assert_eq!(record["trackCount"], tracks.len());
    let (status, _, artist) = call(
        &app,
        "GET",
        "/api/v1/music/artists/artist-120209",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{artist}");
    assert_eq!(artist["name"], "+44");
    assert_eq!(artist["discography"][0]["id"], "album-120210");
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/music/albums/album-404",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A plain video library: the server's files with what the owner noted on the tapes.
    recorded.answer(
        Method::Get,
        &at("/library/sections/5/all?includeGuids=1&type=1"),
        200,
        r#"{"MediaContainer": {"size": 1, "totalSize": 1, "Metadata": [{"ratingKey": "29499",
            "title": "1986 - montana", "year": 1986, "duration": 3720000, "addedAt": 1695674537,
            "thumb": "/library/metadata/29499/thumb/1",
            "Media": [{"videoCodec": "h264", "height": 480,
                       "Part": [{"file": "/homemovies/1986 - montana.mp4", "size": 1197602196}]}]}]}}"#,
    );
    let (status, _, videos) = call(&app, "GET", "/api/v1/library/videos", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{videos}");
    assert_eq!(videos["library"]["id"], "plex-5");
    assert_eq!(videos["library"]["kind"], "homevideo");
    assert_eq!(videos["library"]["titles"], 1);
    let rec = &videos["recordings"][0];
    assert_eq!(rec["id"], "video-29499");
    assert_eq!(
        (rec["codec"].as_str(), rec["duration"].as_i64()),
        (Some("H.264"), Some(62))
    );
    assert_eq!(rec["file"], "1986 - montana.mp4");
    assert_eq!(rec["still"], "/api/v1/library/videos/video-29499/still");
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/library/videos?id=plex-1",
        &session,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a movie library is not a plain video library"
    );
    let still = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/library/videos/video-29499/still?size=200")
                .header("x-auth-request-email", "owner@example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(still.status(), StatusCode::OK);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/library/videos/video-1%2F..%2Fx/still",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The cover comes from the server's transcoder, with cache headers; the token stays in the
    // request header.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/music/albums/album-120210/cover?size=300")
                .header("x-auth-request-email", "owner@example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/jpeg");
    assert!(
        res.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("max-age")
    );
    let photos: Vec<String> = recorded
        .urls_seen()
        .into_iter()
        .filter(|u| u.contains("/photo/:/transcode"))
        .collect();
    assert!(photos.iter().any(|u| u.contains("width=300")), "{photos:?}");
    assert!(photos.iter().all(|u| !u.contains("plex-token")));
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/music/artists/artist-999/photo",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Search finds the server's music: albums with their artist and cover, and artists.
    let (status, _, found) = call(
        &app,
        "GET",
        "/api/v1/search?q=heart&kind=music",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["albums"][0]["id"], "album-120210", "{found}");
    assert_eq!(found["albums"][0]["artistId"], "artist-120209");
    assert_eq!(
        found["albums"][0]["cover"],
        "/api/v1/music/albums/album-120210/cover"
    );
    assert!(found["library"].as_array().unwrap().is_empty());
    let (status, _, found) = call(
        &app,
        "GET",
        "/api/v1/search?q=44&kind=artist",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["artists"][0]["id"], "artist-120209", "{found}");
    // The server is asked with GET alone.
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
    t.drop_db().await;
}
