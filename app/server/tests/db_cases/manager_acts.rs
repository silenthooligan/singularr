//! The managers' acts: the owner's asks with write access, a refused download, grabs, removals and searches sent again.
use super::*;

/// Search, grab and import are the owner's, each asked of the title's manager: the
/// interactive search is a read and answers under read access; every act answers 403
/// `singularr.not_allowed` under read access with nothing sent, goes in its one form under write
/// access, and is journaled with the title and the release. A second search of a title while
/// one runs answers 409. A download the manager refused carries the refusal in Singularr's words.
#[tokio::test]
async fn the_managers_are_asked_by_the_owner_only_with_write_access() {
    let Some(t) = TestDb::new("acquire").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    let journal = Journal::new();
    let recorded = Recorded::new();
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let damsel = title_with_tmdb(&t.pool, 763215).await;
    // What the managers answer.
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/release"),
        200,
        &fixture("radarr_release.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/release"),
        200,
        &fixture("sonarr_release.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/episode"),
        200,
        r#"[{"id": 16846, "seriesId": 7, "seasonNumber": 1, "episodeNumber": 1, "hasFile": true, "monitored": true},
            {"id": 16847, "seriesId": 7, "seasonNumber": 1, "episodeNumber": 2, "hasFile": false, "monitored": true}]"#,
    );
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/moviefile?movieId=4806"),
        200,
        "[]",
    );
    let queue = format!(
        r#"{{"page": 1, "pageSize": 500, "totalRecords": 1, "records": {}}}"#,
        fixture("radarr_queue_import_refused.json")
    );
    recorded.answer(Method::Get, &format!("{RADARR}/api/v3/queue"), 200, &queue);
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/manualimport"),
        200,
        &fixture("radarr_manualimport.json"),
    );
    recorded.answer(
        Method::Post,
        &format!("{RADARR}/api/v3/release"),
        200,
        r#"{"guid": "g"}"#,
    );
    recorded.answer(
        Method::Post,
        &format!("{RADARR}/api/v3/command"),
        201,
        r#"{"id": 501, "status": "queued"}"#,
    );
    recorded.answer(
        Method::Post,
        &format!("{SONARR}/api/v3/command"),
        201,
        r#"{"id": 601, "status": "queued"}"#,
    );
    recorded.answer(Method::Delete, &format!("{RADARR}/api/v3/queue/"), 200, "");

    // The refused download, as the downloads pass stores it: Radarr's, for Damsel, stuck.
    let message = "Not a Custom Format upgrade for existing movie file(s). New: [5.1 Surround, Bluray, DD+, Open Matte, x264] (300) do not improve on Existing: [5.1 Surround, House SHH, Opus, x265 (HD)] (600)";
    let torrent = singularr::engines::ClientDownload {
        id: REFUSED_HASH.to_ascii_lowercase(),
        download_id: REFUSED_HASH.to_string(),
        protocol: singularr::engines::Protocol::Torrent,
        name: "The.Devil.Wears.Prada.2006.Open.Matte.BRRip.1080p.x264.DD5.1.gerald99".to_string(),
        category: Some("radarr".to_string()),
        status: singularr::engines::DownloadStatus::Seeding,
        state: "uploading".to_string(),
        progress: 1.0,
        size_bytes: 7_911_404_354,
        downloaded_bytes: None,
        added_at: None,
        completed_at: None,
        save_path: Some("/downloads".to_string()),
        content_path: None,
        speed: None,
        upload_speed: None,
        eta: None,
        tracker: None,
        seeds: None,
        peers: None,
        ratio: None,
        seeding_seconds: 60,
    };
    let mut claims = Claims::default();
    claims.queues.insert(
        "radarr".to_string(),
        vec![singularr::engines::QueueItem {
            queue_id: 1374604330,
            engine_title_id: Some(500),
            title: torrent.name.clone(),
            download_id: Some(REFUSED_HASH.to_string()),
            status: Some("completed".to_string()),
            tracked_state: Some("importPending".to_string()),
            tracked_status: Some("warning".to_string()),
            messages: vec![message.to_string()],
            indexer: Some("TorrentDownload (Prowlarr)".to_string()),
        }],
    );
    reconcile(&t.pool, &journal, "qbittorrent", vec![torrent], &claims)
        .await
        .unwrap();

    let out = acting_outbound(recorded.clone());
    let st = state_over(
        &t.pool,
        journal.clone(),
        &[("RADARR_API_KEY", "k"), ("SONARR_API_KEY", "k")],
        &out,
    );
    let app = routes::router(st.clone());
    let acts_running = acts_runtime(&st);
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let row = format!("q-{}", REFUSED_HASH.to_ascii_lowercase());
    let grab = json!({"guid": "https://indexer.example.org/guid/9af2921d9d47", "indexerId": 17});
    let acts: Vec<(&str, String, Option<String>)> = vec![
        (
            "POST",
            "/api/v1/titles/movie-763215/grab".to_string(),
            Some(grab.to_string()),
        ),
        (
            "POST",
            "/api/v1/titles/movie-763215/search".to_string(),
            Some("{}".to_string()),
        ),
        (
            "POST",
            "/api/v1/titles/show-82452/search".to_string(),
            Some(json!({"season": 1, "episodes": [1]}).to_string()),
        ),
        ("POST", format!("/api/v1/activity/queue/{row}/import"), None),
        (
            "DELETE",
            format!("/api/v1/activity/queue/{row}?blocklist=true"),
            None,
        ),
        (
            "POST",
            "/api/v1/search".to_string(),
            Some(json!({"items": [{"title": "movie-1495"}]}).to_string()),
        ),
    ];

    // The refusal reads in Singularr's words on the queue row and in the bell, the manager's
    // sentence beside it.
    let queued = get_ok(&app, "/api/v1/activity/queue").await;
    let refused = queued["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["id"] == row)
        .cloned()
        .expect("the refused download is a queue row");
    assert_eq!(
        refused["refusal"],
        json!({
            "by": "Radarr",
            "reason": "Not a custom format upgrade",
            "new": {"score": 300, "formats": ["5.1 Surround", "Bluray", "DD+", "Open Matte", "x264"]},
            "held": {"score": 600, "formats": ["5.1 Surround", "House SHH", "Opus", "x265 (HD)"]}
        })
    );
    assert_eq!(
        refused["attention"]["reason"],
        "Radarr refused the import \u{b7} 300 against 600"
    );
    assert_eq!(refused["attention"]["message"], message);
    let ws = get_ok(&app, "/api/v1/workspace").await;
    let bell = ws["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == row)
        .cloned()
        .expect("the refused download is in the bell");
    assert_eq!(
        bell["detail"],
        "Radarr refused the import \u{b7} 300 against 600"
    );

    // Read access: every act says so, and nothing at all is asked of a manager.
    let before = recorded.calls_sent().len();
    for (method, path, body) in &acts {
        let (status, content_type, problem) =
            call(&app, method, path, &session, body.as_deref()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {problem}");
        assert!(content_type.starts_with("application/problem+json"));
        assert_eq!(problem["code"], "singularr.not_allowed", "{path}");
        assert!(
            problem["detail"]
                .as_str()
                .unwrap()
                .contains(" is read-only on "),
            "{problem}"
        );
    }
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");

    // A key granted every area but `acquire` asks nothing, the search included.
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let admin = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "everything".into(),
            grants: all_but(&[Area::Acquire]),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", admin.secret);
    let with_key: [(&str, &str); 1] = [("authorization", bearer.as_str())];
    let (status, _, problem) = call(
        &app,
        "GET",
        "/api/v1/titles/movie-763215/releases",
        &with_key,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert_eq!(problem["code"], "singularr.forbidden");
    for (method, path, body) in &acts {
        let (status, _, problem) = call(&app, method, path, &with_key, body.as_deref()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {problem}");
        assert_ne!(problem["code"], "singularr.not_allowed", "{path}");
    }
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");

    // A renamed profile can leave a stored choice that no policy offers.
    let lane: String =
        sqlx::query_scalar("SELECT lane FROM title_engines WHERE title_id=$1 AND engine='radarr'")
            .bind(damsel)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    sqlx::query(
        "UPDATE title_engines SET lane='missing-lane' WHERE title_id=$1 AND engine='radarr'",
    )
    .bind(damsel)
    .execute(&t.pool)
    .await
    .unwrap();
    let (status, _, gap) = call(
        &app,
        "GET",
        "/api/v1/titles/movie-763215/releases",
        &[("x-auth-request-email", "owner@example.com")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{gap}");
    assert_eq!(gap["code"], "singularr.profile_missing");
    assert!(gap["detail"].as_str().unwrap().contains("radarr"));
    assert_eq!(recorded.calls_sent().len(), before);
    sqlx::query("UPDATE title_engines SET lane=$2 WHERE title_id=$1 AND engine='radarr'")
        .bind(damsel)
        .bind(lane)
        .execute(&t.pool)
        .await
        .unwrap();

    // The interactive search is a read: it answers under read access, with both verdicts.
    let list = get_ok(&app, "/api/v1/titles/movie-763215/releases").await;
    assert_eq!(list["releases"].as_array().unwrap().len(), 205);
    assert_eq!(
        (&list["manager"]["id"], &list["manager"]["access"]),
        (&json!("radarr"), &json!("read"))
    );
    assert_eq!(list["manager"]["canGrab"], false);
    let copy = list["held"][0]["copyId"].as_i64().unwrap();
    let selected = get_ok(
        &app,
        &format!("/api/v1/titles/movie-763215/releases?copyId={copy}"),
    )
    .await;
    assert_eq!(selected["held"], list["held"]);
    assert!(selected["releases"].as_array().unwrap().iter().all(|r| {
        let v = &r["singularr"];
        if v["chips"][0]["code"] == "other_edition" {
            v["against"].is_null() && v["accepted"] == false && v["action"] == "hold"
        } else {
            v["against"] == copy
        }
    }));
    let (status, _, _) = call(
        &app,
        "GET",
        &format!("/api/v1/titles/show-82452/releases?season=1&copyId={copy}"),
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(list["counts"]["total"], 205);
    assert_eq!(list["counts"]["managerAccepted"], 0);
    assert_eq!(list["profile"]["id"], "movies-hd");
    assert_eq!(list["profile"]["managerProfile"], "HD-1080p");
    assert_eq!(list["profile"]["mappingCurrent"], true);
    assert_eq!(list["profile"]["fallback"], false);
    assert_eq!(
        list["held"].as_array().unwrap().len(),
        1,
        "{}",
        list["held"]
    );
    assert!(
        list["held"][0]["file"]
            .as_str()
            .unwrap()
            .starts_with("Damsel (2024)")
    );
    let first = &list["releases"][0];
    for key in [
        "singularr",
        "manager",
        "guid",
        "indexerId",
        "name",
        "quality",
        "size",
        "age",
        "seeders",
    ] {
        assert!(first.get(key).is_some(), "a release has no `{key}`");
    }
    assert!(list["searched"].is_string() && list["took"].is_number());
    let searched = recorded.calls_sent();
    let asked = searched.last().unwrap();
    assert_eq!(asked.method, Method::Get);
    assert!(
        asked.url.ends_with("/api/v3/release?movieId=500"),
        "{}",
        asked.url
    );
    assert_eq!(asked.timeout, Some(Duration::from_secs(120)));
    // A show is searched by season or episode.
    let (status, _, problem) = call(
        &app,
        "GET",
        "/api/v1/titles/show-82452/releases",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    let episode = get_ok(
        &app,
        "/api/v1/titles/show-82452/releases?season=1&episode=1",
    )
    .await;
    assert_eq!(episode["releases"].as_array().unwrap().len(), 110);
    assert_eq!(episode["scope"], json!({"season": 1, "episode": 1}));
    let copy = episode["held"][0]["copyId"].as_i64().unwrap();
    let (status, _, _) = call(
        &app,
        "GET",
        &format!("/api/v1/titles/show-82452/releases?season=1&copyId={copy}"),
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(
        &app,
        "GET",
        &format!("/api/v1/titles/show-82452/releases?season=2&episode=1&copyId={copy}"),
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        recorded
            .urls_seen()
            .iter()
            .any(|u| u.ends_with("/api/v3/release?episodeId=16846"))
    );
    // While a search of a title runs, a second one waits.
    {
        let _running = st
            .engines
            .searches
            .hold(&[format!("title:{damsel}")])
            .unwrap();
        let sent = recorded.calls_sent().len();
        let (status, _, problem) = call(
            &app,
            "GET",
            "/api/v1/titles/movie-763215/releases",
            &session,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "singularr.busy");
        assert_eq!(recorded.calls_sent().len(), sent, "nothing was sent");
    }
    let after_reads = core_store::latest_event_id(&t.pool).await.unwrap();
    assert!(
        acts_sent(&recorded).is_empty(),
        "no act left while the access was read"
    );

    // Write access to both managers.
    for manager in ["radarr", "sonarr"] {
        st.engines
            .access
            .set(
                &t.pool,
                &journal,
                "user:owner@example.com",
                manager,
                Access::Act,
            )
            .await
            .unwrap();
    }
    let after_access = core_store::latest_event_id(&t.pool).await.unwrap();
    assert!(after_access > after_reads);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/titles/show-82452/search",
        &session,
        Some(&json!({"season":1,"copyId":copy}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A release the last search did not list is not grabbed; one it listed is.
    let unknown = json!({"guid": "https://indexer.example.org/guid/unknown", "indexerId": 17});
    let (status, _, problem) = call(
        &app,
        "POST",
        "/api/v1/titles/movie-763215/grab",
        &session,
        Some(&unknown.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
    assert!(acts_sent(&recorded).is_empty());
    let mut answers = Vec::new();
    for (method, path, body) in &acts {
        let (status, _, answer) = call(&app, method, path, &session, body.as_deref()).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");
        answers.push(answer);
    }
    assert_eq!(answers[0]["act"], "grab");
    assert_eq!(
        answers[0]["detail"],
        "The Devil Wears Prada 2006 BluRay 1080p DTS-HD MA 5 1 AVC REMUX-FraMeSToR"
    );
    assert_eq!(
        (&answers[1]["detail"], &answers[1]["command"]),
        (&json!("MoviesSearch"), &json!(501))
    );
    assert_eq!(answers[2]["detail"], "EpisodeSearch");
    assert_eq!(answers[3]["act"], "import");
    assert_eq!(answers[4]["act"], "remove");
    assert_eq!(answers[5]["sent"][0]["detail"], "MoviesSearch");
    // Each in its one form.
    let import = json!({"name": "ManualImport", "importMode": "copy", "files": [{
        "path": "/downloads/The Devil Wears Prada.mkv",
        "movieId": 4806,
        "quality": {
            "quality": {"id": 7, "name": "Bluray-1080p", "source": "bluray", "resolution": 1080, "modifier": "none"},
            "revision": {"version": 1, "real": 0, "isRepack": false}
        },
        "languages": [{"id": 1, "name": "English"}],
        "downloadId": REFUSED_HASH,
        "indexerFlags": 1
    }]});
    let post = |body: serde_json::Value| (Method::Post, "/api/v3/command".to_string(), Some(body));
    assert_eq!(
        acts_sent(&recorded),
        vec![
            (Method::Post, "/api/v3/release".to_string(), Some(grab)),
            post(json!({"name": "MoviesSearch", "movieIds": [500]})),
            post(json!({"name": "EpisodeSearch", "episodeIds": [16846]})),
            post(import),
            (
                Method::Delete,
                "/api/v3/queue/1374604330?removeFromClient=true&blocklist=true".to_string(),
                None
            ),
            post(json!({"name": "MoviesSearch", "movieIds": [501]})),
        ]
    );
    // Each one journaled, naming the title and the release: a search and an import once the
    // manager took them, a grab and a removal once a read found them done.
    let domain = || {
        let pool = t.pool.clone();
        async move {
            core_store::events_after(&pool, after_access, 200)
                .await
                .unwrap()
                .into_iter()
                .filter(|e| !e.kind.starts_with("act_"))
                .collect::<Vec<_>>()
        }
    };
    let kinds = |events: &[singularr::core::model::Event]| -> Vec<String> {
        events.iter().map(|e| e.kind.clone()).collect()
    };
    assert_eq!(
        kinds(&domain().await),
        [
            "search_sent",
            "search_sent",
            "download_import_forced",
            "search_sent"
        ]
    );
    // The reads: the queue lists the release and no longer the refused download.
    acts_running.stop().await;
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue_page(&[queue_record(77, 500, GRAB_NAME, "ABC123")]),
    );
    let outbox = st.outbox();
    for answer in [&answers[0], &answers[4]] {
        let act = answer["act_id"].as_i64().unwrap();
        assert_eq!(outbox.confirm(act, 1, 1).await.unwrap(), "Confirmed");
    }
    let events = domain().await;
    assert_eq!(
        kinds(&events),
        [
            "search_sent",
            "search_sent",
            "download_import_forced",
            "search_sent",
            "release_grabbed",
            "download_queue_removed"
        ]
    );
    let grabbed = &events[4];
    assert_eq!(
        (grabbed.subject_type.as_str(), grabbed.subject_id.clone()),
        ("title", damsel.to_string())
    );
    assert_eq!(grabbed.actor, "user:owner@example.com");
    assert_eq!(grabbed.body["title"], "Damsel");
    assert_eq!(grabbed.body["release"], GRAB_NAME);
    assert_eq!(events[1].body["episodes"], json!([1]));
    let forced = &events[2];
    assert_eq!(
        (forced.subject_type.as_str(), forced.subject_id.as_str()),
        ("download", REFUSED_HASH)
    );
    assert_eq!(forced.body["title"], "Damsel");
    assert_eq!(forced.body["mode"], "copy");
    assert_eq!(forced.body["files"], json!(["The Devil Wears Prada.mkv"]));
    assert_eq!(events[5].body["blocklist"], true);
    assert_eq!(events[3].subject_type, "engine");
    assert_eq!(events[3].body["titles"], json!(["Kingdom of Heaven"]));
    // The journal reads them in words.
    let page = get_ok(&app, "/api/v1/journal?kind=release.grabbed").await;
    assert!(page.to_string().contains("Grabbed by Radarr"), "{page}");
    let acts_running = acts_runtime(&st);

    // A second search of a title while one runs answers 409, and nothing is sent.
    {
        let _running = st
            .engines
            .searches
            .hold(&[format!("title:{damsel}")])
            .unwrap();
        let sent = recorded.calls_sent().len();
        for (path, body) in [
            ("/api/v1/titles/movie-763215/search", json!({})),
            (
                "/api/v1/search",
                json!({"items": [{"title": "movie-763215"}]}),
            ),
        ] {
            let (status, _, problem) =
                call(&app, "POST", path, &session, Some(&body.to_string())).await;
            assert_eq!(status, StatusCode::CONFLICT, "{path}: {problem}");
            assert_eq!(problem["code"], "singularr.busy");
        }
        assert_eq!(recorded.calls_sent().len(), sent, "nothing was sent");
    }

    // The wanted list: one command per manager, the episodes by the manager's ids.
    let before = acts_sent(&recorded).len();
    let items = json!({"items": [
        {"title": "movie-763215"}, {"title": "movie-1495"},
        {"title": "show-82452", "season": 1, "episode": 2}
    ]});
    let (status, _, many) = call(
        &app,
        "POST",
        "/api/v1/search",
        &session,
        Some(&items.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{many}");
    assert_eq!(many["count"], 3);
    // The two managers' acts go out side by side: in either order.
    let mut asked = acts_sent(&recorded)[before..].to_vec();
    asked.sort_by_key(|(_, _, body)| body.as_ref().map(|b| b["name"].to_string()));
    assert_eq!(
        asked,
        vec![
            post(json!({"name": "EpisodeSearch", "episodeIds": [16847]})),
            post(json!({"name": "MoviesSearch", "movieIds": [500, 501]})),
        ]
    );
    // What cannot be asked: more than 50, none, a show without its episode, a movie's season,
    // a title the library does not hold, an id that is none, a grab without its indexer.
    let too_many: Vec<serde_json::Value> =
        (0..51).map(|_| json!({"title": "movie-763215"})).collect();
    for (path, body, expected) in [
        (
            "/api/v1/search",
            json!({"items": too_many}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/search",
            json!({"items": []}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/search",
            json!({"items": [{"title": "show-82452"}]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/search",
            json!({"items": [{"title": "movie-763215", "season": 1}]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/search",
            json!({"items": [{"title": "movie-1"}]}),
            StatusCode::NOT_FOUND,
        ),
        (
            "/api/v1/titles/movie-763215/search",
            json!({"season": 1}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/titles/show-82452/search",
            json!({"episodes": [1]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/titles/show-82452/search",
            json!({"season": 1, "episodes": [9]}),
            StatusCode::NOT_FOUND,
        ),
        (
            "/api/v1/titles/nothing/search",
            json!({}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/titles/movie-763215/grab",
            json!({"guid": "g"}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let sent = acts_sent(&recorded).len();
        let (status, _, problem) =
            call(&app, "POST", path, &session, Some(&body.to_string())).await;
        assert_eq!(status, expected, "{path} {body}: {problem}");
        assert_eq!(
            acts_sent(&recorded).len(),
            sent,
            "{path} {body}: nothing was sent"
        );
    }
    // The search of the title above holds its scope until its command is seen: it completed.
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/command/501"),
        200,
        r#"{"id": 501, "name": "MoviesSearch", "status": "completed", "body": {"movieIds": [500]}}"#,
    );
    let searched = answers[1]["act_id"].as_i64().unwrap();
    outbox.confirm(searched, 1, 1).await.unwrap();
    let confirmed = singularr::core::outbox::act(&t.pool, searched)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(confirmed.state, "confirmed");
    // The manager says no in its own words. A key of its own: the search of the title above is
    // the same request in the same 5 min.
    recorded.answer(
        Method::Post,
        &format!("{RADARR}/api/v3/command"),
        400,
        r#"[{"propertyName": "MovieIds", "errorMessage": "Movie does not exist"}]"#,
    );
    let keyed: [(&str, &str); 2] = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "refused-1"),
    ];
    let (status, _, problem) = call(
        &app,
        "POST",
        "/api/v1/titles/movie-763215/search",
        &keyed,
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    assert_eq!(problem["code"], "singularr.refused");
    assert_eq!(problem["detail"], "Radarr refused: Movie does not exist");
    assert!(problem["act"].is_i64(), "{problem}");
    acts_running.stop().await;
    t.drop_db().await;
}

/// A usenet download keeps its id in its client's case (SABnzbd's `nzo_id`). The import of one
/// its manager refused asks the manual import and sends the command under the id the manager
/// wrote. Its files are moved.
#[tokio::test]
async fn a_refused_usenet_download_is_imported_under_the_id_its_manager_wrote() {
    let Some(t) = TestDb::new("usenet_import").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    const NZO: &str = "SABnzbd_nzo_x7f3k2ab";
    let journal = Journal::new();
    let recorded = Recorded::new();
    let mut records: serde_json::Value =
        serde_json::from_str(&fixture("radarr_queue_import_refused.json")).unwrap();
    records[0]["downloadId"] = json!(NZO);
    records[0]["protocol"] = json!("usenet");
    records[0]["downloadClient"] = json!("SABnzbd");
    let queue = json!({"page": 1, "pageSize": 500, "totalRecords": 1, "records": records});
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue.to_string(),
    );
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/moviefile?movieId=4806"),
        200,
        "[]",
    );
    // The offer names no download: the import gives its files the queue entry's id.
    let mut offer: serde_json::Value =
        serde_json::from_str(&fixture("radarr_manualimport.json")).unwrap();
    offer[0].as_object_mut().unwrap().remove("downloadId");
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/manualimport"),
        200,
        &offer.to_string(),
    );
    recorded.answer(
        Method::Post,
        &format!("{RADARR}/api/v3/command"),
        201,
        r#"{"id": 502, "status": "queued"}"#,
    );

    // The job as the SABnzbd adapter lists it, claimed by Radarr's queue.
    let job = singularr::engines::ClientDownload {
        id: NZO.to_string(),
        download_id: NZO.to_ascii_uppercase(),
        protocol: singularr::engines::Protocol::Usenet,
        name: "The.Devil.Wears.Prada.2006.1080p.BluRay.x264-GRP".to_string(),
        category: Some("movies".to_string()),
        status: singularr::engines::DownloadStatus::Completed,
        state: "Completed".to_string(),
        progress: 1.0,
        size_bytes: 7_911_404_354,
        downloaded_bytes: Some(7_911_404_354),
        added_at: None,
        completed_at: None,
        save_path: Some("/downloads/complete".to_string()),
        content_path: None,
        speed: None,
        upload_speed: None,
        eta: None,
        tracker: None,
        seeds: None,
        peers: None,
        ratio: None,
        seeding_seconds: 0,
    };
    let mut claims = Claims::default();
    claims.queues.insert(
        "radarr".to_string(),
        vec![singularr::engines::QueueItem {
            queue_id: 1374604330,
            engine_title_id: Some(4806),
            title: job.name.clone(),
            download_id: Some(NZO.to_ascii_uppercase()),
            status: Some("completed".to_string()),
            tracked_state: Some("importPending".to_string()),
            tracked_status: Some("warning".to_string()),
            messages: Vec::new(),
            indexer: None,
        }],
    );
    reconcile(&t.pool, &journal, "sabnzbd", vec![job], &claims)
        .await
        .unwrap();

    let out = acting_outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &[("RADARR_API_KEY", "k")], &out);
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "radarr",
            Access::Act,
        )
        .await
        .unwrap();
    let app = routes::router(st.clone());
    let acts_running = acts_runtime(&st);
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let path = format!(
        "/api/v1/activity/queue/q-{}/import",
        NZO.to_ascii_lowercase()
    );
    let (status, _, answer) = call(&app, "POST", &path, &session, None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["command"], 502);
    assert_eq!(answer["act"], "import");
    let asked = recorded.urls_seen();
    assert!(
        asked
            .iter()
            .any(|u| u.ends_with("/api/v3/manualimport?downloadId=SABnzbd_nzo_x7f3k2ab")),
        "{asked:?}"
    );
    let acts = acts_sent(&recorded);
    assert_eq!(acts.len(), 1, "{acts:?}");
    let body = acts[0].2.clone().unwrap();
    assert_eq!(
        (&body["importMode"], &body["files"][0]["downloadId"]),
        (&json!("move"), &json!(NZO))
    );
    t.drop_db().await;
}

/// A grab that timed out is unconfirmed: the bell offers to mark it not sent. Its reads find the
/// release neither in the queue nor in the history: at the last read it fails as not in queue.
/// A failure after the route's wait is in the bell too.
#[tokio::test]
async fn a_grab_that_timed_out_fails_when_its_reads_never_find_it() {
    let Some(t) = TestDb::new("acts_grab_timeout").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    let acts_running = acts_runtime(&st);
    let app = routes::router(st.clone());
    recorded.fail_once(
        Method::Post,
        &format!("{RADARR}/api/v3/release"),
        singularr::core::outbound::TIMED_OUT,
    );
    let grab = json!({"guid": GRAB_GUID, "indexerId": 17}).to_string();
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, timed_out) = call(
        &app,
        "POST",
        "/api/v1/titles/movie-763215/grab",
        &session,
        Some(&grab),
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{timed_out}");
    assert_eq!(
        timed_out["detail"],
        "Radarr gave no clear answer and may have taken it."
    );
    let act = timed_out["act"].as_i64().unwrap();
    // The bell: the title, what the act does, its control.
    let item = act_item(&app, act).await;
    assert_eq!(
        (
            &item["kind"],
            &item["title"],
            &item["detail"],
            &item["tone"],
            &item["act"],
            &item["page"]
        ),
        (
            &json!("act"),
            &json!("Damsel"),
            &json!(format!("Unconfirmed: Grab of {GRAB_NAME}")),
            &json!("warn"),
            &json!(act),
            &json!("movie-763215")
        )
    );
    // Every read, at once: the queue and the history are empty.
    deliver_acts(&st).await;
    let failed = singularr::core::outbox::act(&t.pool, act)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            failed.state.as_str(),
            failed.error_class.as_deref(),
            failed.error.as_deref(),
            failed.attempts
        ),
        ("failed", Some("absent"), Some("Not in queue"), 1)
    );
    assert!(bodies_of(&t.pool, "release_grabbed").await.is_empty());
    // It failed long after the route answered: the bell says why.
    sqlx::query("UPDATE acts SET created_at = created_at - interval '1 minute' WHERE id = $1")
        .bind(act)
        .execute(&t.pool)
        .await
        .unwrap();
    let item = act_item(&app, act).await;
    assert_eq!(
        (&item["detail"], &item["tone"]),
        (
            &json!(format!("Failed: Grab of {GRAB_NAME} \u{b7} Not in queue")),
            &json!("bad")
        )
    );
    t.drop_db().await;
}

/// A removal is confirmed when the manager's queue no longer lists the entry. One the queue still
/// lists at the last read is sent again, three sends at most: then it fails, still in the queue.
/// `download_queue_removed` follows a confirmation alone.
#[tokio::test]
async fn a_removal_the_queue_still_lists_is_sent_three_times_at_most() {
    let Some(t) = TestDb::new("acts_remove").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    refused_in_queue(&t, &journal, &recorded).await;
    let acts_running = acts_runtime(&st);
    let app = routes::router(st.clone());
    let path = format!(
        "/api/v1/activity/queue/q-{}?blocklist=false",
        REFUSED_HASH.to_ascii_lowercase()
    );
    let keyed = |key: &'static str| {
        [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key),
        ]
    };
    let queue = "/api/v1/activity/queue";
    let only = format!("{queue}?ids=q-{}", REFUSED_HASH.to_ascii_lowercase());
    let instance = get_ok(&app, &only).await["queue"][0]["instance"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(instance.len(), 64);
    let stale = format!("{path}&instance=stale");
    let (status, _, _) = call(&app, "DELETE", &stale, &keyed("rm-1"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let guarded = format!("{path}&instance={instance}");
    let (status, _, removed) = call(&app, "DELETE", &guarded, &keyed("rm-1"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["act"], "remove");
    let act = removed["act_id"].as_i64().unwrap();
    let detail = get_ok(&app, &format!("/api/v1/acts/{act}")).await;
    assert!(detail["request"].get("instance").is_none());
    // Two tabs can share an identical request, but removing is not blocklisting.
    let (status, _, repeated) = call(&app, "DELETE", &guarded, &keyed("rm-same"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(repeated["act_id"], act);
    let blocked = guarded.replace("blocklist=false", "blocklist=true");
    let (status, _, _) = call(&app, "DELETE", &blocked, &keyed("rm-block"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // A different copy must not inherit an open act or get a second send.
    sqlx::query("UPDATE downloads SET added_at = now() WHERE hash = $1")
        .bind(REFUSED_HASH)
        .execute(&t.pool)
        .await
        .unwrap();
    let fresh = get_ok(&app, &only).await;
    let changed = fresh["queue"][0]["instance"].as_str().unwrap();
    assert_ne!(changed, instance);
    let next = format!("{path}&instance={changed}");
    let (status, _, _) = call(&app, "DELETE", &next, &keyed("rm-new"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    sqlx::query("UPDATE downloads SET added_at = NULL WHERE hash = $1")
        .bind(REFUSED_HASH)
        .execute(&t.pool)
        .await
        .unwrap();
    for route in [queue, &only] {
        let list = get_ok(&app, route).await;
        assert_eq!(list["queue"][0]["removal"], "pending");
        assert!(list["queue"][0]["refusal"].is_object());
    }
    let removals = || {
        acts_sent(&recorded)
            .iter()
            .filter(|(m, _, _)| *m == Method::Delete)
            .count()
    };
    // The queue keeps the entry: every read finds it, each last read sends it again.
    deliver_acts(&st).await;
    let failed = singularr::core::outbox::act(&t.pool, act)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            failed.state.as_str(),
            failed.error_class.as_deref(),
            failed.error.as_deref(),
            failed.attempts
        ),
        ("failed", Some("absent"), Some("Still in queue"), 3)
    );
    let row = &get_ok(&app, &only).await["queue"][0];
    assert_eq!(row["removal"], "failed");
    assert!(row["refusal"].is_object());
    assert_eq!(removals(), 3, "three sends at most");
    assert_eq!(
        bodies_of(&t.pool, "act_resent").await.len(),
        2,
        "sent again twice"
    );
    assert!(
        bodies_of(&t.pool, "download_queue_removed")
            .await
            .is_empty()
    );
    sqlx::query("UPDATE acts SET created_at = created_at - interval '1 minute' WHERE id = $1")
        .bind(act)
        .execute(&t.pool)
        .await
        .unwrap();
    let item = act_item(&app, act).await;
    assert_eq!(
        (&item["title"], &item["detail"]),
        (
            &json!("Damsel"),
            &json!(
                "Failed: Removal of The.Devil.Wears.Prada.2006.Open.Matte.BRRip.1080p.x264.DD5.1.gerald99 \u{b7} Still in queue"
            )
        )
    );
    // The same key is that act: it answers as it ended.
    let (status, _, same) = call(&app, "DELETE", &guarded, &keyed("rm-1"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{same}");
    assert_eq!(
        (&same["title"], &same["detail"], &same["act"]),
        (
            &json!("Not done"),
            &json!("Radarr: Still in queue."),
            &json!(act)
        )
    );
    // A removal under a key of its own, the queue letting go: its read confirms it.
    let acts_running = acts_runtime(&st);
    let (status, _, second) = call(&app, "DELETE", &path, &keyed("rm-2"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{second}");
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue_page(&[]),
    );
    let earlier = chrono::Utc::now();
    deliver_acts(&st).await;
    let confirmed = singularr::core::outbox::act(&t.pool, second["act_id"].as_i64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (confirmed.state.as_str(), confirmed.attempts),
        ("confirmed", 1)
    );
    let gone = bodies_of(&t.pool, "download_queue_removed").await;
    assert_eq!(gone.len(), 1);
    assert_eq!(
        (&gone[0]["hash"], &gone[0]["blocklist"], &gone[0]["title"]),
        (&json!(REFUSED_HASH), &json!(false), &json!("Damsel"))
    );
    // A listing started before confirmation can arrive after it. Neither a no-op
    // nor a changed row written from that listing can resurrect this download.
    assert_eq!(get_ok(&app, &only).await["queue"], json!([]));
    refused_in_queue_at(&t, &journal, &recorded, earlier).await;
    assert_eq!(get_ok(&app, &only).await["queue"], json!([]));
    sqlx::query("UPDATE downloads SET state = 'paused' WHERE hash = $1")
        .bind(REFUSED_HASH)
        .execute(&t.pool)
        .await
        .unwrap();
    refused_in_queue_at(&t, &journal, &recorded, earlier).await;
    assert_eq!(get_ok(&app, &only).await["queue"], json!([]));
    // A later unchanged listing counts once.
    refused_in_queue(&t, &journal, &recorded).await;
    assert_eq!(
        get_ok(&app, &only).await["queue"][0]["removal"],
        "stillListed"
    );
    let observed = || {
        sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "SELECT updated_at FROM downloads WHERE hash = $1",
        )
        .bind(REFUSED_HASH)
        .fetch_one(&t.pool)
    };
    let first = observed().await.unwrap();
    refused_in_queue(&t, &journal, &recorded).await;
    assert_eq!(observed().await.unwrap(), first, "do not write every poll");
    // The ID can be reused. Neither a new first sighting nor a new added time inherits this removal.
    for update in [
        "UPDATE downloads SET added_at = now() WHERE hash = $1",
        "UPDATE downloads SET added_at = NULL, first_seen_at = now() WHERE hash = $1",
    ] {
        sqlx::query(update)
            .bind(REFUSED_HASH)
            .execute(&t.pool)
            .await
            .unwrap();
        let row = &get_ok(&app, &only).await["queue"][0];
        assert!(row.is_object() && row.get("removal").is_none());
        assert_ne!(row["instance"], instance);
        let (status, _, _) = call(&app, "DELETE", &guarded, &keyed("rm-stale"), None).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert_eq!(removals(), 4);
    t.drop_db().await;
}

/// A search is confirmed by its command. A second ask of its scope while it is sent is that act.
/// A command the manager no longer knows is absent: the search is sent again at its last read. A
/// command the manager failed is its no, in its words: the search fails at once and is never
/// sent again. A search without a clear answer is looked for among the commands queued since its
/// send: one of its name and scope confirms it. An act pending when its manager's access is taken
/// back fails before anything leaves.
#[tokio::test]
async fn a_search_is_sent_again_only_when_its_command_is_gone() {
    let Some(t) = TestDb::new("acts_search").await else {
        return;
    };
    use serde_json::json;
    use singularr::acquire::acts;
    use singularr::core::outbound::Access;
    use singularr::core::outbox::Enqueued;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    let outbox = st.outbox();
    let radarr = |path: &str| format!("{RADARR}/api/v3{path}");
    let ask = |movies: Vec<i64>, key: &str| {
        let call = singularr::engines::ManagerAct::SearchMovies { movies };
        let mut act = acts::search(
            "radarr",
            "Radarr",
            &call,
            acts::Searched::default(),
            "user:owner@example.com",
        );
        act.key = format!("api:user:owner@example.com:{key}");
        act
    };
    let enqueue = |new: singularr::core::outbox::NewAct| {
        let (pool, journal, outbox) = (t.pool.clone(), journal.clone(), outbox.clone());
        async move {
            let mut tx = journal.begin(&pool).await.unwrap();
            let enqueued = outbox.enqueue(&mut tx, new).await.unwrap();
            tx.commit().await.unwrap();
            enqueued
        }
    };
    let act_of = |id: i64| {
        let pool = t.pool.clone();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let commands = || {
        acts_sent(&recorded)
            .iter()
            .filter(|(m, at, _)| *m == Method::Post && at == "/api/v3/command")
            .count()
    };
    // Sent: its command is 501. A second ask of the scope while it is sent is that act.
    let first = enqueue(ask(vec![500], "s-1")).await.into_act();
    assert_eq!(outbox.send(first.id).await.unwrap(), "Sent");
    let second = enqueue(ask(vec![500], "s-2")).await;
    assert!(
        matches!(&second, Enqueued::Open(open) if open.id == first.id),
        "{second:?}"
    );
    // The manager no longer knows the command: each read finds it absent. The last sends it again.
    recorded.answer(Method::Get, &radarr("/command/501"), 404, "");
    let mut last = String::new();
    for read in 1..=singularr::core::outbox::READS {
        last = outbox.confirm(first.id, 1, read).await.unwrap();
    }
    assert_eq!(last, "Absent: sent again");
    assert_eq!(outbox.send(first.id).await.unwrap(), "Sent");
    assert_eq!(commands(), 2);
    assert_eq!(bodies_of(&t.pool, "act_resent").await.len(), 1);
    recorded.answer(
        Method::Get,
        &radarr("/command/501"),
        200,
        &json!({"id": 501, "name": "MoviesSearch", "status": "completed",
                "body": {"movieIds": [500]}})
        .to_string(),
    );
    assert_eq!(outbox.confirm(first.id, 2, 1).await.unwrap(), "Confirmed");
    assert_eq!(act_of(first.id).await.attempts, 2);
    // A search the manager failed: its no, in its words. It is never sent again.
    recorded.answer_once(
        Method::Post,
        &radarr("/command"),
        201,
        r#"{"id": 502, "status": "queued"}"#,
        &[],
    );
    let refused = enqueue(ask(vec![501], "s-3")).await.into_act();
    assert_eq!(outbox.send(refused.id).await.unwrap(), "Sent");
    let words = "No indexers available with Interactive Search enabled";
    recorded.answer(
        Method::Get,
        &radarr("/command/502"),
        200,
        &json!({"id": 502, "name": "MoviesSearch", "status": "failed", "message": words,
                "body": {"movieIds": [501]}})
        .to_string(),
    );
    assert_eq!(
        outbox.confirm(refused.id, 1, 1).await.unwrap(),
        format!("Failed: {words}")
    );
    let failed = act_of(refused.id).await;
    assert_eq!(
        (
            failed.state.as_str(),
            failed.error_class.as_deref(),
            failed.attempts
        ),
        ("failed", Some("refused"), 1)
    );
    for read in 2..=singularr::core::outbox::READS {
        assert_eq!(
            outbox.confirm(refused.id, 1, read).await.unwrap(),
            "Already failed"
        );
    }
    assert_eq!(commands(), 3, "never sent again");
    // A search without a clear answer: looked for among the manager's commands. An older one of
    // its scope and one of another name answer nothing. The one queued since its send confirms it.
    recorded.fail_once(
        Method::Post,
        &radarr("/command"),
        "connection reset by peer",
    );
    let unclear = enqueue(ask(vec![500, 501], "s-4")).await.into_act();
    assert_eq!(outbox.send(unclear.id).await.unwrap(), "Unconfirmed");
    let now = chrono::Utc::now().to_rfc3339();
    let older = json!({"id": 480, "name": "MoviesSearch", "status": "completed",
                       "queued": (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339(),
                       "body": {"movieIds": [500, 501]}});
    let other = json!({"id": 481, "name": "RefreshMovie", "status": "started", "queued": now,
                       "body": {"movieIds": [500, 501]}});
    recorded.answer(
        Method::Get,
        &radarr("/command"),
        200,
        &json!([older, other]).to_string(),
    );
    assert_eq!(
        outbox.confirm(unclear.id, 1, 1).await.unwrap(),
        "Not seen yet: read 1 of 6"
    );
    let since = json!({"id": 503, "name": "MoviesSearch", "status": "started", "queued": now,
                       "body": {"movieIds": [501, 500]}});
    recorded.answer(
        Method::Get,
        &radarr("/command"),
        200,
        &json!([older, other, since]).to_string(),
    );
    assert_eq!(outbox.confirm(unclear.id, 1, 2).await.unwrap(), "Confirmed");
    let found = act_of(unclear.id).await;
    assert_eq!(
        (
            found.attempts,
            &found.result.unwrap()["confirmed"]["command"]
        ),
        (1, &json!(503))
    );
    assert_eq!(commands(), 4, "the search was not sent again");
    // An act pending when its manager's access is taken back: it fails, nothing leaves.
    let waiting = enqueue(ask(vec![500], "s-5")).await.into_act();
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "radarr",
            Access::Read,
        )
        .await
        .unwrap();
    deliver_acts(&st).await;
    let held = act_of(waiting.id).await;
    assert_eq!(
        (
            held.state.as_str(),
            held.error_class.as_deref(),
            held.attempts
        ),
        ("failed", Some("access"), 0)
    );
    assert_eq!(commands(), 4, "nothing left");
    t.drop_db().await;
}
