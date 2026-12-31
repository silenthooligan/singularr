//! Music, home movies and search.
use super::*;

#[tokio::test]
async fn the_music_folder_becomes_artists_albums_and_tracks() {
    let Some(t) = TestDb::new("music").await else {
        return;
    };
    let journal = Journal::new();
    let folder = Folder::new("music");
    folder.file("B.B. King/Riding with the King (2000)/cover.jpg", 10);
    folder.file(
        "B.B. King/Riding With the King (2000)/B.B. King - Riding With the King - 01 - Riding With the King.flac",
        300,
    );
    folder.file(
        "B.B. King/Riding With the King (2000)/B.B. King - Riding With the King - 02 - Ten Long Years.flac",
        200,
    );
    folder.file(
        "B.B. King/The Best Of B.B. King (1971)/01 - Hummingbird.mp3",
        50,
    );
    folder.file("Various/Mixed Bag (0000)/01 - One.mp3", 30);
    folder.file("Various/Mixed Bag (0000)/02 - Two.flac", 40);
    folder.file("Various/Mixed Bag (0000)/front.png", 4);
    let root = folder.root();
    let library = folder_library(&t.pool, "music", "Music", &[root.as_str()]).await;
    let lib = MusicLibrary::new(&root);

    let report = music::scan(&t.pool, &journal, &lib, "test").await.unwrap();
    assert_eq!((report.found, report.added, report.removed), (4, 4, 0));
    assert_eq!(count(&kinds(&t.pool, 0).await, "album_added"), 4);

    let all = music::albums(&t.pool, &AlbumQuery::default())
        .await
        .unwrap();
    assert_eq!(all.total, 4);
    let c = &all.counts;
    assert_eq!((c.artists, c.tracks, c.duplicates), (2, 5, 2));
    assert_eq!((c.no_year, c.mixed_formats, c.empty), (1, 1, 1));
    let albums = |q: AlbumQuery| {
        let pool = t.pool.clone();
        async move { music::albums(&pool, &q).await.unwrap() }
    };
    let duplicates = albums(AlbumQuery {
        duplicates: Some(true),
        ..AlbumQuery::default()
    })
    .await;
    assert_eq!(duplicates.total, 2);
    let flac = albums(AlbumQuery {
        format: Some("FLAC".into()),
        ..AlbumQuery::default()
    })
    .await;
    assert_eq!(flac.total, 2);
    let mixed = albums(AlbumQuery {
        format: Some("mixed".into()),
        ..AlbumQuery::default()
    })
    .await;
    assert_eq!(mixed.items[0].format.as_deref(), Some("mixed"));
    let no_cover = albums(AlbumQuery {
        missing_cover: Some(true),
        ..AlbumQuery::default()
    })
    .await;
    assert_eq!(no_cover.total, 2);
    let no_year = albums(AlbumQuery {
        no_year: Some(true),
        ..AlbumQuery::default()
    })
    .await;
    assert_eq!(no_year.items[0].name, "Mixed Bag");
    assert!(
        music::albums(
            &t.pool,
            &AlbumQuery {
                format: Some("vinyl".into()),
                ..AlbumQuery::default()
            }
        )
        .await
        .is_err()
    );

    let artists = music::artists(&t.pool, &ArtistQuery::default())
        .await
        .unwrap();
    assert_eq!(artists.total, 2);
    let king = &artists.items[0];
    assert_eq!(
        (king.name.as_str(), king.album_count, king.track_count),
        ("B.B. King", 3, 3)
    );
    assert_eq!(king.formats, vec!["flac", "mp3"]);
    let detail = music::artist(&t.pool, king.id).await.unwrap();
    assert_eq!(detail.albums.len(), 3);
    assert!(detail.problems.iter().any(|p| p.kind == "duplicate"));
    assert!(detail.problems.iter().any(|p| p.kind == "empty"));
    let riding = detail
        .albums
        .iter()
        .find(|a| a.album.folder == "Riding With the King (2000)")
        .unwrap();
    assert_eq!(riding.tracks.len(), 2);
    assert_eq!(riding.tracks[1].title.as_deref(), Some("Ten Long Years"));
    assert_eq!(riding.duplicates.len(), 1);
    let cover_only = riding.duplicates[0].id;
    let (bytes, kind) = music::cover(&t.pool, &lib, cover_only).await.unwrap();
    assert_eq!((bytes.len(), kind), (10, "image/jpeg"));
    assert!(music::cover(&t.pool, &lib, riding.album.id).await.is_err());

    // A path in the database that leads out of the folder is never served.
    sqlx::query(
        "UPDATE music_albums SET cover_path = '../../etc/passwd.jpg', facts_hash = '' WHERE id = $1",
    )
        .bind(cover_only)
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(matches!(
        music::cover(&t.pool, &lib, cover_only).await,
        Err(AppError::NotFound(_))
    ));

    // The next scan sees the row differ from the folder and writes the folder's facts back,
    // without an event; a folder that is gone is one album removed.
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = music::scan(&t.pool, &journal, &lib, "test").await.unwrap();
    assert_eq!((report.added, report.removed, report.changed), (0, 0, 1));
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), mark);
    assert!(music::cover(&t.pool, &lib, cover_only).await.is_ok());
    std::fs::remove_dir_all(folder.0.join("Various")).unwrap();
    let report = music::scan(&t.pool, &journal, &lib, "test").await.unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(kinds(&t.pool, mark).await, vec!["album_removed"]);
    let artists = music::artists(&t.pool, &ArtistQuery::default())
        .await
        .unwrap();
    assert_eq!(artists.total, 1, "an artist without albums is gone");

    // An empty folder (a mount that is down) removes nothing.
    let away = format!("{root}-away");
    std::fs::rename(&root, &away).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    assert!(music::scan(&t.pool, &journal, &lib, "test").await.is_err());
    assert_eq!(
        music::albums(&t.pool, &AlbumQuery::default())
            .await
            .unwrap()
            .total,
        3
    );
    let states = singularr::catalog::folders::states(&t.pool).await.unwrap();
    let scan_state = states
        .iter()
        .find(|s| s.library.as_deref() == Some(library.as_str()))
        .unwrap();
    assert!(!scan_state.ok && scan_state.error.is_some());
    assert_eq!(
        scan_state.counts["albums"], 3,
        "the last good scan's counts"
    );
    std::fs::remove_dir(&root).unwrap();
    std::fs::rename(&away, &root).unwrap();

    // The routes. A scan from the API is a run of the libraries' job: the runtime runs it.
    let st = state_with(
        &t.pool,
        journal.clone(),
        &[("SINGULARR_MUSIC_ROOT", root.as_str())],
    );
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let reader = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "reader".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    let read = format!("Bearer {}", reader.secret);
    let auth_read: [(&str, &str); 1] = [("authorization", &read)];
    let (status, _, body) = call(
        &app,
        "GET",
        "/api/v1/music/albums?sort=-year",
        &auth_read,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 3);
    assert!(body["counts"]["formats"].is_array());
    let cover_url = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == cover_only)
        .and_then(|a| a["cover_url"].as_str())
        .unwrap()
        .to_string();
    assert_eq!(
        cover_url,
        format!("/api/v1/music/albums/{cover_only}/cover")
    );
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&cover_url)
                .header("authorization", &read)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/jpeg");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let (status, _, body) = call(
        &app,
        "GET",
        "/api/v1/music/artists?q=king",
        &auth_read,
        None,
    )
    .await;
    assert_eq!((status, body["total"].as_i64()), (StatusCode::OK, Some(1)));
    let (status, _, _) = call(&app, "GET", "/api/v1/music/albums/424242", &auth_read, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "POST", "/api/v1/music/scan", &auth_read, None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a scan needs the library scope"
    );
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, body) = call(&app, "POST", "/api/v1/music/scan", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["folder"], "music");
    assert_eq!(body["found"], 3, "the run's report");
    jobs.stop().await;
    t.drop_db().await;
}

#[tokio::test]
async fn home_movies_are_read_annotated_and_kept_through_a_rename() {
    let Some(t) = TestDb::new("homemovies").await else {
        return;
    };
    let journal = Journal::new();
    let folder = Folder::new("tapes");
    folder.file("1986 - montana - reptile gardens - bear country.mp4", 120);
    folder.file("1988-1991 - easter 88 - easter 91.mp4", 80);
    folder.file("montana - san jose - xmas.mp4", 60);
    let root = folder.root();
    folder_library(&t.pool, "homevideo", "Home videos", &[root.as_str()]).await;
    let lib = HomeMovies::new(&root, &root);

    let report = homemovies::scan(&t.pool, &journal, &lib, "test")
        .await
        .unwrap();
    assert_eq!((report.found, report.added), (3, 3));
    assert_eq!(count(&kinds(&t.pool, 0).await, "tape_added"), 3);
    let page = homemovies::list(&t.pool, &TapeQuery::default())
        .await
        .unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.totals.inbox, 3, "nothing is annotated yet");
    assert_eq!(page.totals.size_bytes, 260);
    assert_eq!(
        (page.totals.first_year, page.totals.last_year),
        (Some(1986), Some(1991))
    );
    let montana = &page.items[0];
    assert_eq!(montana.year_from, Some(1986));
    assert_eq!(montana.chapters.len(), 3);
    assert_eq!(montana.title, "Montana, Reptile gardens, Bear country");
    assert_eq!(montana.still_url, None);
    assert!(page.items[1].uncertain, "1988 to 1991 is uncertain");
    assert!(page.items[2].uncertain && page.items[2].year_from.is_none());

    // Annotate one tape: it leaves the inbox and shows the owner's values.
    let patch: TapePatch = serde_json::from_value(serde_json::json!({
        "title": "Montana trip",
        "people": ["Opa", "Omi"],
        "places": ["Montana"],
        "chapters": [
            {"label": "Reptile Gardens", "start_seconds": 0},
            {"label": "Bear Country", "start_seconds": 1500}
        ],
        "private": true
    }))
    .unwrap();
    let id = montana.id;
    let tape = homemovies::patch(&t.pool, &journal, "user:owner@example.com", id, &patch)
        .await
        .unwrap();
    assert!(tape.annotated && tape.private);
    assert_eq!(tape.title, "Montana trip");
    assert_eq!(tape.read.title, "Montana, Reptile gardens, Bear country");
    assert_eq!(tape.chapters[1].start_seconds, Some(1500));
    let inbox = homemovies::inbox(&t.pool, &InboxQuery::default())
        .await
        .unwrap();
    assert_eq!(inbox.total, 2);
    let tapes = |q: TapeQuery| {
        let pool = t.pool.clone();
        async move { homemovies::list(&pool, &q).await.unwrap() }
    };
    let with_opa = tapes(TapeQuery {
        person: Some("opa".into()),
        ..TapeQuery::default()
    })
    .await;
    assert_eq!(with_opa.total, 1);
    assert_eq!(with_opa.people.len(), 2);
    let in_1990 = tapes(TapeQuery {
        year: Some(1990),
        ..TapeQuery::default()
    })
    .await;
    assert_eq!(in_1990.total, 1);
    let events = core_store::events_after(&t.pool, 0, 100).await.unwrap();
    let annotated = events.iter().find(|e| e.kind == "tape_annotated").unwrap();
    assert_eq!(annotated.actor, "user:owner@example.com");
    assert!(
        !annotated.body.to_string().contains("Opa"),
        "the journal names the fields, not the values"
    );

    // Renamed on disk: the tape and its annotation follow the file.
    std::fs::rename(
        folder
            .0
            .join("1986 - montana - reptile gardens - bear country.mp4"),
        folder.0.join("1986 - montana trip.mp4"),
    )
    .unwrap();
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = homemovies::scan(&t.pool, &journal, &lib, "test")
        .await
        .unwrap();
    assert_eq!((report.added, report.changed, report.removed), (0, 1, 0));
    assert_eq!(kinds(&t.pool, mark).await, vec!["tape_moved"]);
    let moved = homemovies::get(&t.pool, id).await.unwrap();
    assert_eq!(moved.path, "1986 - montana trip.mp4");
    assert_eq!(moved.title, "Montana trip", "the annotation stays");
    assert_eq!(moved.read.chapters[0].label, "Montana trip");

    // Gone, then back.
    std::fs::remove_file(folder.0.join("montana - san jose - xmas.mp4")).unwrap();
    let report = homemovies::scan(&t.pool, &journal, &lib, "test")
        .await
        .unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(
        homemovies::list(&t.pool, &TapeQuery::default())
            .await
            .unwrap()
            .total,
        2
    );
    let missing = tapes(TapeQuery {
        missing: Some(true),
        ..TapeQuery::default()
    })
    .await;
    assert_eq!(missing.total, 1);
    folder.file("montana - san jose - xmas.mp4", 60);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    homemovies::scan(&t.pool, &journal, &lib, "test")
        .await
        .unwrap();
    let back = core_store::events_after(&t.pool, mark, 10).await.unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].kind, "tape_added");
    assert_eq!(back[0].body["returned"], true);

    // The routes.
    let app = routes::router(state_with(
        &t.pool,
        journal.clone(),
        &[("SINGULARR_HOME_MOVIES_ROOT", root.as_str())],
    ));
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let reader = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "reader".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    let librarian = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "librarian".into(),
            grants: vec![Grant::whole(Area::Library)],
        },
        &[],
    )
    .await
    .unwrap();
    let read = format!("Bearer {}", reader.secret);
    let library = format!("Bearer {}", librarian.secret);
    let auth_read: [(&str, &str); 1] = [("authorization", &read)];
    let auth_library: [(&str, &str); 1] = [("authorization", &library)];
    let (status, _, body) = call(
        &app,
        "GET",
        "/api/v1/home-movies?place=montana",
        &auth_read,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["totals"]["tapes"], 3);
    assert!(body["items"][0]["still_url"].is_null());
    let (status, _, body) = call(&app, "GET", "/api/v1/home-movies/inbox", &auth_read, None).await;
    assert_eq!((status, body["total"].as_i64()), (StatusCode::OK, Some(2)));
    let other = body["items"][0]["id"].as_i64().unwrap();
    let path = format!("/api/v1/home-movies/{other}");
    let (status, _, _) = call(&app, "PATCH", &path, &auth_read, Some("{}")).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a write needs the library scope"
    );
    let (status, _, problem) = call(
        &app,
        "PATCH",
        &path,
        &auth_library,
        Some("{\"titel\":\"x\"}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    let (status, _, problem) = call(
        &app,
        "PATCH",
        &path,
        &auth_library,
        Some("{\"year_from\":1991,\"year_to\":1988}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    let (status, _, body) = call(&app, "PATCH", &path, &auth_library, Some("{}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["annotated"], true,
        "an empty patch accepts the reading"
    );
    let (status, _, body) = call(&app, "GET", &path, &auth_read, None).await;
    assert_eq!(
        (status, body["annotated"].as_bool()),
        (StatusCode::OK, Some(true))
    );
    let (status, _, _) = call(&app, "GET", "/api/v1/home-movies/424242", &auth_read, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, body) = call(
        &app,
        "POST",
        "/api/v1/home-movies/scan",
        &auth_library,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["found"], 3);

    // The sidebar's summary.
    let (status, _, summary) = call(&app, "GET", "/api/v1/summary", &auth_read, None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["home_movies_inbox"], 1);
    assert_eq!(summary["requests_pending"], 0);
    assert_eq!(summary["folders"].as_array().unwrap().len(), 1);
    assert_eq!(summary["folders"][0]["folder"], "home_movies");
    assert_eq!(summary["folders"][0]["name"], "Home videos");
    assert_eq!(summary["folders"][0]["ok"], true);
    assert_eq!(summary["engines"].as_array().unwrap().len(), 4);
    t.drop_db().await;
}

#[tokio::test]
async fn search_falls_back_to_built_in_when_meilisearch_does_not_answer() {
    let Some(t) = TestDb::new("search").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let at = |path: &str| format!("{MEILI}{path}");
    recorded.answer(
        Method::Put,
        &at("/indexes/singularr_library/settings/"),
        202,
        r#"{"taskUid": 1}"#,
    );
    recorded.answer(
        Method::Post,
        &at("/indexes/singularr_library/documents?primaryKey=id"),
        202,
        r#"{"taskUid": 2}"#,
    );
    recorded.answer(
        Method::Post,
        &at("/indexes/singularr_library/documents/delete"),
        202,
        r#"{"taskUid": 3}"#,
    );
    recorded.answer(
        Method::Get,
        &at("/tasks/"),
        200,
        r#"{"status": "succeeded"}"#,
    );
    recorded.answer(
        Method::Get,
        &at("/indexes/singularr_library/stats"),
        200,
        r#"{"numberOfDocuments": 3}"#,
    );
    recorded.answer(
        Method::Post,
        &at("/multi-search"),
        503,
        r#"{"message": "the search engine is overloaded"}"#,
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

    let st = state_on(
        &t.pool,
        journal.clone(),
        &[
            ("SINGULARR_SEARCH_URL", MEILI),
            ("SINGULARR_SEARCH_KEY", "meili-key"),
        ],
        recorded.clone(),
    );
    let report = singularr::search::index::pass(&t.pool, &st.search, &st.metadata)
        .await
        .unwrap();
    assert!(report.builtin.is_ok(), "{report:?}");
    assert_eq!(report.meilisearch, Some(Ok(3)), "{report:?}");
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, before) = call(&app, "GET", "/api/v1/search/status", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(
        (before["provider"].as_str(), before["configured"].as_str()),
        (Some("meilisearch"), Some("meilisearch"))
    );
    assert_eq!(
        (before["state"].as_str(), before["documents"].as_i64()),
        (Some("ok"), Some(3))
    );

    // Meilisearch does not answer: built-in search does, and the status says so.
    let (status, _, found) = call(
        &app,
        "GET",
        "/api/v1/search?q=cloverfield&kind=movie",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["library"][0]["id"], "movie-333371", "{found}");
    let (status, _, after) = call(&app, "GET", "/api/v1/search/status", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(
        (
            after["provider"].as_str(),
            after["configured"].as_str(),
            after["state"].as_str()
        ),
        (Some("postgresql"), Some("meilisearch"), Some("warn"))
    );
    assert!(
        after["detail"].as_str().unwrap().contains("overloaded"),
        "{after}"
    );
    let isolated = Recorded::new();
    let invalid = state_on(
        &t.pool,
        journal.clone(),
        &[
            ("SINGULARR_SEARCH_URL", MEILI),
            ("SINGULARR_SEARCH_KEY", "fixture"),
            ("SINGULARR_SEARCH_PREFIX", ""),
        ],
        isolated.clone(),
    );
    let indexed = singularr::search::index::pass(&t.pool, &invalid.search, &invalid.metadata)
        .await
        .unwrap();
    assert!(indexed.builtin.is_ok() && indexed.meilisearch.is_none());
    let local = routes::router(invalid);
    let (_, _, status) = call(&local, "GET", "/api/v1/search/status", &session, None).await;
    assert_eq!(status["provider"], "postgresql");
    assert_eq!(status["configured"], "meilisearch");
    assert_eq!(status["state"], "warn");
    assert!(
        status["detail"]
            .as_str()
            .unwrap()
            .contains("SINGULARR_SEARCH_PREFIX")
    );
    let (_, _, local_hits) = call(
        &local,
        "GET",
        "/api/v1/search?q=cloverfield&kind=movie",
        &session,
        None,
    )
    .await;
    assert_eq!(local_hits["library"][0]["id"], "movie-333371");
    assert!(
        isolated
            .seen
            .lock()
            .unwrap()
            .iter()
            .all(|(_, address)| !address.starts_with(MEILI))
    );
    // Writes went to Meilisearch alone, with its key in a header and never in an address.
    let seen = recorded.seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .filter(|(m, _)| *m != Method::Get)
            .all(|(_, u)| u.starts_with(MEILI)),
        "{seen:?}"
    );
    assert!(seen.iter().all(|(_, u)| !u.contains("meili-key")));
    t.drop_db().await;
}
