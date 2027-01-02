//! The page routes answer in the shapes of the web client's samples.
use super::*;

/// The keys of `answer` that the example does not have at the same place: an answer may leave a
/// field out, never add one the client's sample does not know. Each element of an array is
/// compared with the example's elements merged into one.
fn keys_beyond(answer: &serde_json::Value, example: &serde_json::Value, at: &str) -> Vec<String> {
    use serde_json::Value;
    match (answer, example) {
        (Value::Object(a), Value::Object(e)) => a
            .iter()
            .flat_map(|(k, v)| match e.get(k) {
                None => vec![format!("{at}.{k}")],
                Some(ev) => keys_beyond(v, ev, &format!("{at}.{k}")),
            })
            .collect(),
        (Value::Array(a), Value::Array(e)) if !e.is_empty() => {
            let model = merged(e);
            a.iter()
                .enumerate()
                .flat_map(|(i, v)| keys_beyond(v, &model, &format!("{at}[{i}]")))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The elements of an example array as one: every field any of them has, objects merged.
fn merged(items: &[serde_json::Value]) -> serde_json::Value {
    use serde_json::Value;
    let mut out = Value::Null;
    for item in items {
        out = match (out, item) {
            (Value::Object(mut m), Value::Object(n)) => {
                for (k, v) in n {
                    let next = match m.remove(k) {
                        Some(old) => merged(&[old, v.clone()]),
                        None => v.clone(),
                    };
                    m.insert(k.clone(), next);
                }
                Value::Object(m)
            }
            (Value::Null, v) => v.clone(),
            (Value::Array(mut a), Value::Array(b)) => {
                a.extend(b.iter().cloned());
                Value::Array(a)
            }
            (old, Value::Null) => old,
            (_, v) => v.clone(),
        };
    }
    out
}

#[tokio::test]
async fn the_pages_answer_in_the_shapes_of_their_samples() {
    let Some(t) = TestDb::new("pages").await else {
        return;
    };
    let examples: serde_json::Value =
        serde_json::from_str(&fixture("pages_examples.json")).unwrap();
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded_catalog(&t.pool, &journal, &recorded).await;
    let out = outbound(recorded.clone());

    // The downloads: the recorded torrents and one episode of 1883 that Sonarr's queue claims.
    let mut torrents: serde_json::Value =
        serde_json::from_str(&fixture("qbit_torrents.json")).unwrap();
    torrents.as_array_mut().unwrap().push(serde_json::json!({
        "hash": "ddddddddddddddddddddddddddddddddddddddd4",
        "name": "1883.S01E03.1080p.WEB-DL-GRP",
        "category": "sonarr", "state": "downloading", "progress": 0.5, "size": 2000000000,
        "added_on": 1763800000, "completion_on": -1, "seeding_time": 0,
        "save_path": "/downloads/sonarr", "ratio": 0, "tags": "",
        "dlspeed": 4000000, "eta": 250, "num_seeds": 12, "num_leechs": 3
    }));
    recorded.answer_with(
        Method::Post,
        "/api/v2/auth/login",
        200,
        "Ok.",
        &[("set-cookie", "SID=test; path=/")],
    );
    recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &torrents.to_string(),
    );
    let qbit = connect_qbit(
        &DownloadClientConfig {
            id: "qbittorrent".to_string(),
            kind: ClientKind::Qbittorrent,
            url: Some(QBIT.to_string()),
            user: Some("u".into()),
            secret: Some("p".into()),
        },
        out.clone(),
    )
    .unwrap();
    let radarr: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let sonarr: Arc<dyn LibraryEngine> = Arc::new(Sonarr(arr(
        "sonarr",
        ArrKind::Sonarr,
        "sonarr",
        SONARR,
        &out,
    )));
    // What the managers claim goes through its table, as the queue and history jobs write it and
    // the downloads job reads it.
    let mut conn = t.pool.acquire().await.unwrap();
    claims::put_queue(&mut conn, "radarr", &radarr.queue().await.unwrap())
        .await
        .unwrap();
    claims::put_queue(&mut conn, "sonarr", &sonarr.queue().await.unwrap())
        .await
        .unwrap();
    let grabs = radarr.grabs(1, 250).await.unwrap().download_ids;
    claims::add_history(&mut conn, "radarr", &grabs)
        .await
        .unwrap();
    drop(conn);
    let listing = qbit.listing().await.unwrap();
    let ids: Vec<String> = listing
        .downloads
        .iter()
        .map(|d| d.download_id.clone())
        .collect();
    let managers = ["radarr".to_string(), "sonarr".to_string()];
    let mut claims = claims::of_ids(&t.pool, &managers, &ids).await.unwrap();
    claims.complete = true;
    reconcile(&t.pool, &journal, "qbittorrent", listing, &claims)
        .await
        .unwrap();

    // The requests of the Seerr site.
    let requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    record_seerr(&recorded, &requests, 3);
    let pages_of_three = PassConfig {
        page_size: 3,
        lookups: 250,
    };
    requests_pass(&t.pool, &journal, &seerr_site(&out), pages_of_three)
        .await
        .unwrap();

    // The Plex server: its sections (the show section holds the shows' folder), plays and
    // ratings, what plays now.
    let at = |path: &str| format!("{PLEX}{path}");
    recorded.answer(Method::Get, &at("/"), 200, &fixture("plex_root.json"));
    recorded.answer(
        Method::Get,
        &at("/library/sections"),
        200,
        &fixture("plex_library_sections.json").replace("\"/tv\"", "\"/shows\""),
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/1/all?includeGuids=1&type=1"),
        200,
        &fixture("plex_section_movies.json")
            .replacen("tmdb://11974", "tmdb://333371", 1)
            .replacen("imdb://tt0096734", "imdb://tt1179933", 1),
    );
    for key in ["2/all?includeGuids=1&type=2", "5/all?includeGuids=1&type=1"] {
        recorded.answer(
            Method::Get,
            &at(&format!("/library/sections/{key}")),
            200,
            "{\"MediaContainer\": {\"size\": 0}}",
        );
    }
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
    let engines = Arc::new(EngineSet::new(
        vec![radarr.clone(), sonarr.clone()],
        None,
        slots(&[
            ("radarr", "radarr", Some("radarr")),
            ("sonarr", "sonarr", Some("sonarr")),
        ]),
    ));
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines.clone(), &policy);
    let server: Arc<dyn singularr::engines::MediaServer> = Arc::new(
        singularr::engines::plex::connect(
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
    engines
        .report(&t.pool, &journal, "plex", "server", Ok(ok))
        .await
        .unwrap();

    // What only the managers know, asked when a page is.
    for (base, kind) in [(RADARR, "radarr"), (SONARR, "sonarr")] {
        for (part, file) in [
            ("/calendar", format!("{kind}_calendar.json")),
            (
                "/history?page=1&pageSize=500&sortKey=date",
                format!("{kind}_history_all.json"),
            ),
            ("/wanted/missing", format!("{kind}_wanted_missing.json")),
            ("/wanted/cutoff", format!("{kind}_wanted_cutoff.json")),
        ] {
            recorded.answer(
                Method::Get,
                &format!("{base}/api/v3{part}"),
                200,
                &fixture(&file),
            );
        }
    }

    let env = [
        ("RADARR_API_KEY", "test-key"),
        ("SONARR_API_KEY", "test-key"),
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", "plex-token"),
        ("SINGULARR_SIGN_OUT_URL", "/oauth2/sign_out"),
        (
            "SINGULARR_REQUESTS_PUBLIC_URL",
            "https://requests.example.org",
        ),
    ];
    let app = routes::router(state_on(&t.pool, journal.clone(), &env, recorded.clone()));
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    async fn get(app: &axum::Router, path: &str) -> serde_json::Value {
        let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
        let (status, _, body) = call(app, "GET", path, &session, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        body
    }
    let within = |answer: &serde_json::Value, name: &str| {
        let beyond = keys_beyond(answer, &examples[name], name);
        assert!(
            beyond.is_empty(),
            "fields the sample does not know: {beyond:?}"
        );
    };

    // The workspace.
    let ws = get(&app, "/api/v1/workspace").await;
    within(&ws, "workspace");
    assert_eq!(ws["name"], "Singularr");
    assert_eq!(ws["mode"], "observe");
    assert_eq!(ws["user"]["role"], "owner");
    assert_eq!(ws["server"]["name"], "Home Server");
    assert_eq!(ws["signOut"], "/oauth2/sign_out");
    assert_eq!(ws["portal"]["url"], "https://requests.example.org");
    assert_eq!(ws["requestsBy"], "seerr", "the connected Seerr takes them");
    let libraries = ws["libraries"].as_array().unwrap();
    let kinds: Vec<&str> = libraries
        .iter()
        .map(|l| l["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec!["movie", "show", "music", "homevideo"],
        "{libraries:?}"
    );
    let movies = &libraries[0];
    assert_eq!(movies["manager"], "radarr");
    assert_eq!(movies["plexKey"], "1");
    assert_eq!(
        (movies["titles"].as_i64(), movies["have"].as_i64()),
        (Some(3), Some(2))
    );
    assert_eq!(libraries[1]["episodes"], 16);
    assert_eq!(libraries[2]["albums"], 2);
    assert!(libraries[3].get("titles").is_none(), "no count is made up");
    assert_eq!(ws["counts"]["queue"], 5, "no download seeds yet");
    assert_eq!(
        ws["counts"]["wanted"], 8,
        "every entry of the wanted lists counts"
    );
    let bell = ws["attention"].as_array().unwrap();
    assert!(
        bell.iter().any(|a| a["kind"] == "queue"
            && a["tone"] == "bad"
            && a["title"] == "10 Cloverfield Lane"),
        "{bell:?}"
    );
    assert_eq!(
        ws["counts"]["attention"].as_u64().unwrap() as usize,
        bell.len()
    );
    assert!(ws["profiles"].as_array().unwrap().len() >= 2);
    // How the interface writes dates and times: the settings in force, the defaults first.
    assert_eq!(
        (&ws["formats"]["date"], &ws["formats"]["time"]),
        (&serde_json::json!("D MMM YYYY"), &serde_json::json!("24h"))
    );
    assert!(ws["formats"]["timeZone"].is_string(), "{ws}");
    let formats = serde_json::json!({"values": {
        "general.timeZone": "Europe/Berlin",
        "general.dateFormat": "YYYY-MM-DD",
        "general.timeFormat": "12h"
    }});
    let (status, _, saved) = call(
        &app,
        "PATCH",
        "/api/v1/settings",
        &session,
        Some(&formats.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    sqlx::query("UPDATE request_portal_policy SET revision=revision+1, singularr_only=true")
        .execute(&t.pool)
        .await
        .unwrap();
    let after = get(&app, "/api/v1/workspace").await;
    within(&after, "workspace");
    assert_eq!(after["requestsBy"], "singularr");
    assert_eq!(
        after["formats"],
        serde_json::json!({"timeZone": "Europe/Berlin", "date": "YYYY-MM-DD", "time": "12h"})
    );

    // The library tables.
    let table = get(&app, "/api/v1/library/movies").await;
    assert_eq!(table["columns"], examples["library-movies"]["columns"]);
    let rows = table_rows(&table);
    assert_eq!(rows.len(), 3);
    let lane = rows.iter().find(|r| r["id"] == "movie-333371").unwrap();
    assert_eq!(lane["state"], "attention", "its download is stuck");
    let readings = lane["ratingSources"].as_array().unwrap();
    assert!(readings.iter().any(|r| r["source"] == "metacritic"
        && r["score"] == 76.0
        && r["scale"] == 100
        && r["via"] == "radarr"
        && r["observedAt"].is_string()));
    assert_eq!(lane["resolution"], 1080);
    assert_eq!(lane["source"], "BluRay");
    assert_eq!(lane["codec"], "HEVC");
    assert_eq!(lane["hdr"], "DV HDR10");
    assert_eq!(lane["audio"], "EAC3 Atmos 5.1");
    // What its file is, one name per fact: the manager's x265 is HEVC.
    assert_eq!(
        lane["media"],
        serde_json::json!([{"video": "HEVC", "bitDepth": 10, "range": "DV HDR10",
                            "audio": "EAC3 Atmos", "channels": "5.1", "files": 1}])
    );
    assert_eq!(
        table["words"]["H.264"],
        serde_json::json!(["h264", "x264", "avc"])
    );
    assert_eq!(lane["library"], "Movies");
    assert_eq!(lane["files"], 1);
    assert_eq!(lane["poster"], "/poster1.jpg");
    let later = rows.iter().find(|r| r["id"] == "movie-999001").unwrap();
    assert_eq!(later["state"], "unreleased");
    assert_eq!(later["files"], 0);
    // The table is cacheable: the tag sent back answers 304.
    let ask = |tag: Option<&str>| {
        let mut req = Request::builder()
            .uri("/api/v1/library/movies")
            .header("x-auth-request-email", "owner@example.com");
        if let Some(tag) = tag {
            req = req.header("if-none-match", tag);
        }
        app.clone().oneshot(req.body(Body::empty()).unwrap())
    };
    let res = ask(None).await.unwrap();
    let etag = res.headers()["etag"].to_str().unwrap().to_string();
    assert!(
        res.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("max-age")
    );
    assert_eq!(
        ask(Some(&etag)).await.unwrap().status(),
        StatusCode::NOT_MODIFIED
    );
    let table = get(&app, "/api/v1/library/shows").await;
    assert_eq!(table["columns"], examples["library-shows"]["columns"]);
    let rows = table_rows(&table);
    let show = rows.iter().find(|r| r["title"] == "1883").unwrap();
    assert_eq!(
        (show["have"].as_i64(), show["episodes"].as_i64()),
        (Some(2), Some(10))
    );
    assert_eq!(show["state"], "partial");
    assert!(
        show["ratingSources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["source"] != "tmdb"),
        "Sonarr does not name the source of its series rating"
    );
    assert_eq!(show["library"], "Shows");
    // Its two episode files are one set of names.
    assert_eq!(
        show["media"],
        serde_json::json!([{"video": "HEVC", "bitDepth": 10, "range": "SDR", "audio": "EAC3",
                            "channels": "5.1", "files": 2}])
    );

    // Activity: three addresses, merged here into the record the sample holds.
    let activity = serde_json::json!({
        "queue": get(&app, "/api/v1/activity/queue").await["queue"],
        "history": get(&app, "/api/v1/activity/history").await["history"],
        "wanted": get(&app, "/api/v1/activity/wanted").await["wanted"],
    });
    within(&activity, "activity");
    let queue = activity["queue"].as_array().unwrap();
    assert_eq!(queue.len(), 5);
    let episode = queue.iter().find(|q| q["kind"] == "show").unwrap();
    assert_eq!(episode["episode"]["season"], 1);
    assert_eq!(episode["episode"]["number"], 3);
    assert_eq!(episode["stage"], "downloading");
    assert_eq!(episode["manager"], "Sonarr");
    assert_eq!(episode["indexer"], "Indexer Two");
    assert_eq!(
        (
            &episode["speed"],
            &episode["eta"],
            &episode["seeds"],
            &episode["peers"]
        ),
        (
            &serde_json::json!(4000000),
            &serde_json::json!(250),
            &serde_json::json!(12),
            &serde_json::json!(3)
        )
    );
    let stuck = queue
        .iter()
        .find(|q| q["id"] == "q-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1")
        .unwrap();
    assert!(stuck["attention"]["reason"].is_string());
    assert!(
        stuck.get("speed").is_none(),
        "a complete download does not move"
    );
    assert_eq!(stuck["timeline"][0]["stage"], "downloading");
    let manual = queue
        .iter()
        .find(|q| q["release"].as_str().unwrap().starts_with("A.Manual"))
        .unwrap();
    assert_eq!(manual["stage"], "unassigned");
    assert_eq!(manual["kind"], "movie");
    let history = activity["history"].as_array().unwrap();
    let upgraded = history.iter().find(|h| h["event"] == "upgraded").unwrap();
    assert_eq!(upgraded["from"], "Bluray-1080p");
    assert_eq!(upgraded["kind"], "movie");
    assert!(
        !history.iter().any(|h| h["event"] == "removed"),
        "the upgrade's deletion is folded in"
    );
    assert!(
        history
            .iter()
            .any(|h| h["kind"] == "show" && h["episode"]["number"] == 2)
    );
    assert_eq!(history.len(), 5, "a rename is not shown");
    assert!(
        history
            .windows(2)
            .all(|w| w[0]["at"].as_str() >= w[1]["at"].as_str()),
        "newest first"
    );
    let wanted = activity["wanted"].as_array().unwrap();
    assert_eq!(wanted.len(), 3);
    let upgrade = wanted.iter().find(|w| w["why"] == "upgrade").unwrap();
    assert_eq!(upgrade["title"]["id"], "movie-673");
    assert_eq!(upgrade["have"], "WEBDL-2160p");
    assert!(
        wanted
            .iter()
            .any(|w| w["kind"] == "show" && w["episode"]["title"] == "Pilot")
    );

    // One part of Activity at a time: only that part is read and sent. A state of its own keeps
    // nothing of the managers yet, so a history or a wanted list would have to be asked for.
    let fresh = routes::router(state_on(&t.pool, journal.clone(), &env, recorded.clone()));
    let parts = |answer: &serde_json::Value| -> Vec<String> {
        let mut names: Vec<String> = answer.as_object().unwrap().keys().cloned().collect();
        names.sort();
        names
    };
    let asked_since = |mark: usize| -> Vec<String> { recorded.urls_seen()[mark..].to_vec() };
    let mark = recorded.urls_seen().len();
    let only_queue = get(&fresh, "/api/v1/activity/queue").await;
    assert_eq!(parts(&only_queue), vec!["queue"], "{only_queue}");
    assert_eq!(only_queue["queue"], activity["queue"]);
    let asked = asked_since(mark);
    assert!(
        !asked
            .iter()
            .any(|u| u.contains("/history") || u.contains("/wanted")),
        "the queue asks no manager for its history or its wanted lists: {asked:?}"
    );
    let mark = recorded.urls_seen().len();
    let only_history = get(&fresh, "/api/v1/activity/history").await;
    assert_eq!(parts(&only_history), vec!["history"]);
    assert_eq!(only_history["history"], activity["history"]);
    let asked = asked_since(mark);
    assert!(asked.iter().any(|u| u.contains("/history")), "{asked:?}");
    assert!(!asked.iter().any(|u| u.contains("/wanted")), "{asked:?}");
    let mark = recorded.urls_seen().len();
    let only_wanted = get(&fresh, "/api/v1/activity/wanted").await;
    assert_eq!(parts(&only_wanted), vec!["wanted"]);
    assert_eq!(only_wanted["wanted"], activity["wanted"]);
    let asked = asked_since(mark);
    assert!(
        asked.iter().any(|u| u.contains("/wanted/missing"))
            && asked.iter().any(|u| u.contains("/wanted/cutoff")),
        "{asked:?}"
    );
    assert!(!asked.iter().any(|u| u.contains("/history")), "{asked:?}");
    // The whole record at one address is gone: EasyPrivacy blocks an address ending in
    // /api/v1/activity, so no page may depend on one.
    let (status, _, _) = call(&fresh, "GET", "/api/v1/activity", &session, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Requests.
    let page = get(&app, "/api/v1/requests").await;
    within(&page, "requests");
    let list = page["requests"].as_array().unwrap();
    assert_eq!(list.len(), 8);
    let words = [
        "requested",
        "approved",
        "downloading",
        "importing",
        "attention",
        "partial",
        "available",
        "missing",
        "declined",
        "failed",
        "pending",
    ];
    assert!(
        list.iter()
            .all(|r| words.contains(&r["status"].as_str().unwrap())),
        "{list:?}"
    );
    assert!(
        list.iter()
            .any(|r| r["what"]["type"] == "seasons" && r["what"]["seasons"].is_array())
    );
    assert!(
        list.iter()
            .any(|r| r["what"] == serde_json::json!({"type": "movie"}))
    );
    assert!(!page["people"].as_array().unwrap().is_empty());

    // The calendar.
    let cal = get(&app, "/api/v1/calendar?from=2026-11-16&to=2026-12-13").await;
    within(&cal, "calendar");
    let items = cal["items"].as_array().unwrap();
    assert_eq!(items.len(), 5, "{items:?}");
    assert!(
        items.iter().any(|i| i["kind"] == "movie"
            && i["release"] == "theaters"
            && i["state"] == "unreleased")
    );
    assert!(
        items
            .iter()
            .any(|i| i["kind"] == "show" && i["state"] == "available")
    );
    let (status, _, _) = call(&app, "GET", "/api/v1/calendar?from=23-11", &session, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Home.
    let home = get(&app, "/api/v1/home").await;
    within(&home, "home");
    assert!(home.get("storage").is_none(), "free space is not known");
    let stats: Vec<&str> = home["stats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        stats,
        vec!["movies", "shows", "queue", "requests", "wanted", "playing"]
    );
    assert_eq!(home["queue"]["movies"], 4);
    assert_eq!(home["queue"]["shows"], 1);
    let playing = home["nowPlaying"].as_array().unwrap();
    assert_eq!(playing.len(), 2);
    assert_eq!(playing[0]["title"]["id"], "movie-333371");
    assert_eq!(playing[0]["stream"], "Transcode");
    assert_eq!(playing[1]["title"]["title"], "Breaking Bad");
    assert!(!home["added"]["movies"].as_array().unwrap().is_empty());
    assert!(!home["added"]["episodes"].as_array().unwrap().is_empty());
    let tile = |home: &serde_json::Value| {
        let tiles = home["stats"].as_array().unwrap();
        let of = tiles.iter().find(|s| s["id"] == "wanted").unwrap();
        (
            of["value"].as_i64(),
            of["detail"].as_str().unwrap().to_string(),
        )
    };
    assert_eq!(
        tile(&home),
        (Some(8), "7 missing, 1 can be upgraded".to_string())
    );

    // A library of Singularr's that searches looks for the movie itself: the connected manager's
    // list has it no second time. While the search is off, the manager alone looks for it.
    sqlx::raw_sql(
        r#"INSERT INTO defined_libraries(id,creation_key,definition) VALUES('films','films',
             '{"kind":"movie","choices":{"mode":"native","profile":"movies-hd","displayName":"Films",
               "visible":true},"destinations":[]}');
           INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
             VALUES('films','movie',673,true,'owner');
           INSERT INTO native_search_schedules(library_id,mode,live_source,daily_limit,repeat_hours,
             changed_by) VALUES('films','off','none',1,72,'owner');"#,
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let upgrades = |activity: &serde_json::Value| {
        let rows = activity["wanted"].as_array().unwrap();
        (rows.len(), rows.iter().any(|w| w["why"] == "upgrade"))
    };
    let all = get(&app, "/api/v1/activity/wanted").await;
    assert_eq!(upgrades(&all), (3, true));
    sqlx::query("UPDATE native_search_schedules SET mode='trial' WHERE library_id='films'")
        .execute(&t.pool)
        .await
        .unwrap();
    let all = get(&app, "/api/v1/activity/wanted").await;
    assert_eq!(upgrades(&all), (2, false), "{}", all["wanted"]);
    let fresh = routes::router(state_on(&t.pool, journal.clone(), &env, recorded.clone()));
    let home = get(&fresh, "/api/v1/home").await;
    assert_eq!(tile(&home), (Some(7), "7 missing".to_string()));
    let ws = get(&fresh, "/api/v1/workspace").await;
    assert_eq!(ws["counts"]["wanted"], 7);

    // Nothing but GET reached a manager or the server; the one POST is the qBittorrent sign-in.
    for (method, url) in recorded.seen.lock().unwrap().iter() {
        assert!(
            *method == Method::Get || url.contains("/api/v2/auth/login"),
            "{} {url}",
            method.as_str()
        );
    }
    t.drop_db().await;
}
