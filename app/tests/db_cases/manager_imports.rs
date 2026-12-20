//! The managers' acts: imports confirmed by their own file, season packs, acts the reads cannot see, a silent manager.
use super::*;

/// A manager's act asked again under its key after it took place is that act: a removal whose
/// download left the queue answers as it ended: no 404. Without a key, a search that failed
/// while Radarr was down answers no repeat in its bucket: the repeat is a new act. It is sent.
#[tokio::test]
async fn a_manager_s_act_is_named_by_its_key_and_a_failed_bucket_is_asked_again() {
    let Some(t) = TestDb::new("acts_named").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    refused_in_queue(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let keyed = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "rm-named"),
    ];
    let path = format!(
        "/api/v1/activity/queue/q-{}?blocklist=false",
        REFUSED_HASH.to_ascii_lowercase()
    );
    let acts_running = acts_runtime(&st);
    let (status, _, removed) = call(&app, "DELETE", &path, &keyed, None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue_page(&[]),
    );
    let id = removed["act_id"].as_i64().unwrap();
    assert_eq!(st.outbox().confirm(id, 1, 1).await.unwrap(), "Confirmed");
    let (status, _, again) = call(&app, "DELETE", &path, &keyed, None).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        (&again["act_id"], &again["state"]),
        (&json!(id), &json!("confirmed"))
    );
    // The downloads pass finds the download gone from its client and removes its row. The
    // removal under its key is that act still: no 404.
    reconcile(
        &t.pool,
        &journal,
        "qbittorrent",
        Vec::<singularr::engines::ClientDownload>::new(),
        &Claims::default(),
    )
    .await
    .unwrap();
    let (status, _, gone) = call(&app, "DELETE", &path, &keyed, None).await;
    assert_eq!(status, StatusCode::OK, "{gone}");
    assert_eq!(gone["act_id"], json!(id));
    // A search while Radarr refuses connections, then the same search once it is back.
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let search = "/api/v1/titles/movie-763215/search";
    let commands = || {
        acts_sent(&recorded)
            .iter()
            .filter(|(m, at, _)| *m == Method::Post && at == "/api/v3/command")
            .count()
    };
    recorded.fail_once(
        Method::Post,
        &format!("{RADARR}/api/v3/command"),
        "connection refused or unreachable",
    );
    let acts_running = acts_runtime(&st);
    let (status, _, down) = call(&app, "POST", search, &session, Some("{}")).await;
    assert_ne!(status, StatusCode::OK, "{down}");
    let failed = singularr::core::outbox::act(&t.pool, down["act"].as_i64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed.state, "failed", "{down}");
    let (status, _, back) = call(&app, "POST", search, &session, Some("{}")).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{back}");
    assert_ne!(back["act_id"], json!(failed.id));
    assert_eq!(commands(), 2, "the repeat was sent");
    // A title search under its key, then the same key again once it went out: that act,
    // nothing sent. The search before it is settled first: its open act would join this one.
    st.outbox()
        .found(back["act_id"].as_i64().unwrap(), json!({}))
        .await
        .unwrap()
        .expect("the search was sent");
    let searched = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "s-named"),
    ];
    let acts_running = acts_runtime(&st);
    let (status, _, first) = call(&app, "POST", search, &searched, Some("{}")).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, _, replay) = call(&app, "POST", search, &searched, Some("{}")).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["act_id"], first["act_id"]);
    assert_eq!(commands(), 3, "the replay sent nothing");
    t.drop_db().await;
}

/// An import is confirmed by a file of its own alone: one of its names, added since its send. A
/// file the import did not bring and a command that completed confirm nothing. A second Import
/// anyway while the first is open is that act: one ManualImport. A command the manager no longer
/// knows leaves the answer to the file. A command that failed is the manager's no when no file
/// is there. An import without a clear answer is journaled once its own file confirms it. At the
/// last read a command that completed without the file fails the import. One still running
/// leaves it unconfirmed: a second Import anyway is that act.
#[tokio::test]
async fn an_import_is_confirmed_by_its_own_file_alone() {
    let Some(t) = TestDb::new("acts_import").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    refused_in_queue(&t, &journal, &recorded).await;
    let radarr = |path: &str| format!("{RADARR}/api/v3{path}");
    recorded.answer(
        Method::Get,
        &radarr("/manualimport"),
        200,
        &fixture("radarr_manualimport.json"),
    );
    recorded.answer_body(
        Method::Post,
        &radarr("/command"),
        "ManualImport",
        201,
        r#"{"id": 900, "status": "queued"}"#,
    );
    let app = routes::router(st.clone());
    let outbox = st.outbox();
    let path = format!(
        "/api/v1/activity/queue/q-{}/import",
        REFUSED_HASH.to_ascii_lowercase()
    );
    let keyed = |key: &'static str| {
        [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key),
        ]
    };
    let imports = || {
        acts_sent(&recorded)
            .iter()
            .filter(|(m, at, body)| {
                *m == Method::Post
                    && at == "/api/v3/command"
                    && body.as_ref().is_some_and(|b| b["name"] == "ManualImport")
            })
            .count()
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
    let forced = || bodies_of(&t.pool, "download_import_forced");
    // The movie's files as Radarr lists them, each added now: where it came from in the download.
    let added = chrono::Utc::now().to_rfc3339();
    let file = |id: i64, relative: &str, original: &str| {
        json!({
            "id": id, "movieId": 4806, "relativePath": relative,
            "path": format!("/media/movies/The Devil Wears Prada (2006)/{relative}"),
            "size": 7_911_378_658_i64, "dateAdded": added, "originalFilePath": original,
            "quality": {
                "quality": {"id": 7, "name": "Bluray-1080p"},
                "revision": {"version": 1, "real": 0, "isRepack": false}
            },
            "languages": [{"id": 1, "name": "English"}],
            "customFormats": [], "customFormatScore": 0
        })
    };
    let download = "The.Devil.Wears.Prada.2006.Open.Matte.BRRip.1080p.x264.DD5.1.gerald99";
    let other = file(
        30001,
        "The Devil Wears Prada (2006) [Remux-1080p].mkv",
        "The.Devil.Wears.Prada.2006.REMUX-FraMeSToR/the.devil.wears.prada.2006.remux.mkv",
    );
    let own = |id: i64| {
        file(
            id,
            "The Devil Wears Prada (2006) [Bluray-1080p].mkv",
            &format!("{download}/The Devil Wears Prada.mkv"),
        )
    };
    let files = |listed: &[&serde_json::Value]| {
        recorded.answer(
            Method::Get,
            &radarr("/moviefile?movieId=4806"),
            200,
            &json!(listed).to_string(),
        );
    };
    // A second Import anyway from another tab while the first is open: that act.
    // Each independent import starts with an empty destination.
    files(&[]);
    let acts_running = acts_runtime(&st);
    let (status, _, first) = call(&app, "POST", &path, &keyed("i-1"), None).await;
    let (second_status, _, second) = call(&app, "POST", &path, &keyed("i-2"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(second_status, StatusCode::OK, "{second}");
    assert_eq!(
        (&first["act"], &first["command"], &first["state"]),
        (&json!("import"), &json!(900), &json!("sent"))
    );
    assert_eq!(second["act_id"], first["act_id"]);
    assert_eq!(imports(), 1, "one ManualImport");
    assert_eq!(forced().await.len(), 1);
    // The command completed and a file the import did not bring is listed: nothing confirms it.
    recorded.answer(
        Method::Get,
        &radarr("/command/900"),
        200,
        r#"{"id": 900, "name": "ManualImport", "status": "completed"}"#,
    );
    files(&[&other]);
    let import = first["act_id"].as_i64().unwrap();
    assert_eq!(
        outbox.confirm(import, 1, 1).await.unwrap(),
        "Not seen yet: read 1 of 6"
    );
    // Its own file: confirmed. The import was journaled once, at its answer.
    files(&[&other, &own(30002)]);
    assert_eq!(outbox.confirm(import, 1, 2).await.unwrap(), "Confirmed");
    assert_eq!(
        act_of(import).await.result.unwrap()["confirmed"]["file"],
        "The Devil Wears Prada (2006) [Bluray-1080p].mkv"
    );
    assert_eq!(forced().await.len(), 1);
    // An import whose command the manager no longer knows: its file decides.
    files(&[]);
    let acts_running = acts_runtime(&st);
    let (status, _, gone) = call(&app, "POST", &path, &keyed("i-3"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{gone}");
    assert_ne!(gone["act_id"], first["act_id"]);
    recorded.answer(Method::Get, &radarr("/command/900"), 404, "");
    files(&[&other]);
    let behind = gone["act_id"].as_i64().unwrap();
    assert_eq!(
        outbox.confirm(behind, 1, 1).await.unwrap(),
        "Not seen yet: read 1 of 6"
    );
    files(&[&other, &own(30003)]);
    assert_eq!(outbox.confirm(behind, 1, 2).await.unwrap(), "Confirmed");
    // The command of the next import failed. No file is there: the manager's no, in its words.
    recorded.answer_body(
        Method::Post,
        &radarr("/command"),
        "ManualImport",
        201,
        r#"{"id": 901, "status": "queued"}"#,
    );
    files(&[]);
    let acts_running = acts_runtime(&st);
    let (status, _, refused) = call(&app, "POST", &path, &keyed("i-4"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{refused}");
    let words = "Import failed, path does not exist or is not accessible by Radarr";
    recorded.answer(
        Method::Get,
        &radarr("/command/901"),
        200,
        &json!({"id": 901, "name": "ManualImport", "status": "failed", "message": words})
            .to_string(),
    );
    files(&[&other]);
    let no = refused["act_id"].as_i64().unwrap();
    assert_eq!(
        outbox.confirm(no, 1, 1).await.unwrap(),
        format!("Failed: {words}")
    );
    let failed = act_of(no).await;
    assert_eq!(
        (failed.error_class.as_deref(), failed.attempts),
        (Some("refused"), 1)
    );
    // An import without a clear answer: nothing is journaled until its own file confirms it.
    recorded.fail_once(
        Method::Post,
        &radarr("/command"),
        "connection reset by peer",
    );
    files(&[]);
    let acts_running = acts_runtime(&st);
    let (status, _, lost) = call(&app, "POST", &path, &keyed("i-5"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    let unclear = lost["act"].as_i64().unwrap();
    let journaled = forced().await.len();
    assert_eq!(
        outbox.confirm(unclear, 1, 1).await.unwrap(),
        "Not seen yet: read 1 of 6"
    );
    assert_eq!(
        forced().await.len(),
        journaled,
        "another file journals nothing"
    );
    files(&[&other, &own(30004)]);
    assert_eq!(outbox.confirm(unclear, 1, 2).await.unwrap(), "Confirmed");
    assert_eq!(forced().await.len(), journaled + 1);
    assert_eq!(imports(), 4);
    // The command completed and its file never came: at the last read the import failed.
    let last_read = |id: i64| {
        let outbox = outbox.clone();
        async move {
            let mut last = String::new();
            for read in 1..=singularr::core::outbox::READS {
                last = outbox.confirm(id, 1, read).await.unwrap();
            }
            last
        }
    };
    files(&[&other]);
    recorded.answer_body(
        Method::Post,
        &radarr("/command"),
        "ManualImport",
        201,
        r#"{"id": 902, "status": "queued"}"#,
    );
    recorded.answer(
        Method::Get,
        &radarr("/command/902"),
        200,
        r#"{"id": 902, "name": "ManualImport", "status": "completed"}"#,
    );
    files(&[]);
    let acts_running = acts_runtime(&st);
    let (status, _, done) = call(&app, "POST", &path, &keyed("i-6"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(
        last_read(done["act_id"].as_i64().unwrap()).await,
        "Failed: Not imported"
    );
    // The command still runs at the last read: unconfirmed, the download held.
    recorded.answer_body(
        Method::Post,
        &radarr("/command"),
        "ManualImport",
        201,
        r#"{"id": 903, "status": "queued"}"#,
    );
    recorded.answer(
        Method::Get,
        &radarr("/command/903"),
        200,
        r#"{"id": 903, "name": "ManualImport", "status": "started"}"#,
    );
    files(&[]);
    let acts_running = acts_runtime(&st);
    let (status, _, running) = call(&app, "POST", &path, &keyed("i-7"), None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{running}");
    let running_id = running["act_id"].as_i64().unwrap();
    assert_eq!(last_read(running_id).await, "Unconfirmed: not seen");
    let unseen = act_of(running_id).await;
    assert_eq!(
        (unseen.state.as_str(), unseen.error_class.as_deref()),
        ("unknown", Some("unseen"))
    );
    let (status, _, second) = call(&app, "POST", &path, &keyed("i-8"), None).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{second}");
    assert_eq!(second["act"], json!(running_id));
    assert_eq!(imports(), 6, "nothing more was sent");
    // The downloads pass finds the download gone from its client and removes its row. The first
    // import under its key is that act still: no 404, nothing sent.
    reconcile(
        &t.pool,
        &journal,
        "qbittorrent",
        Vec::<singularr::engines::ClientDownload>::new(),
        &Claims::default(),
    )
    .await
    .unwrap();
    let (status, _, replay) = call(&app, "POST", &path, &keyed("i-1"), None).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["act_id"], first["act_id"]);
    assert_eq!(imports(), 6, "nothing more was sent");
    t.drop_db().await;
}

/// A Sonarr season pack is one download with an entry in the queue for each episode. Its grab is
/// confirmed by the first entry that lists it. Its import is confirmed by a file of one of its
/// episodes added since the send: a new file of another episode confirms nothing. Its removal is
/// one call, confirmed once the queue lists none of its entries.
#[tokio::test]
async fn a_season_pack_s_queue_entries_answer_for_one_download() {
    let Some(t) = TestDb::new("acts_pack").await else {
        return;
    };
    use serde_json::json;
    use singularr::acquire::acts;
    const PACK: &str = "Avatar.The.Last.Airbender.2024.S01.1080p.NF.WEB-DL.DDP5.1.H.264-FLUX";
    const PACK_HASH: &str = "AB12CD34EF56AB12CD34EF56AB12CD34EF56AB12";
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    let outbox = st.outbox();
    let app = routes::router(st.clone());
    let sonarr = |path: &str| format!("{SONARR}/api/v3{path}");
    let entry = |id: i64, episode: i64| {
        json!({
            "id": id, "seriesId": 7, "episodeId": episode, "seasonNumber": 1, "title": PACK,
            "status": "completed", "trackedDownloadStatus": "warning",
            "trackedDownloadState": "importPending", "statusMessages": [],
            "downloadId": PACK_HASH, "protocol": "torrent", "indexer": "Indexer Two",
            "downloadClient": "qBittorrent"
        })
    };
    let queue = |records: &[serde_json::Value]| {
        recorded.answer(
            Method::Get,
            &sonarr("/queue"),
            200,
            &json!({"page": 1, "pageSize": 500, "totalRecords": records.len(),
                    "records": records})
            .to_string(),
        );
    };
    queue(&[entry(7001, 16846), entry(7002, 16847), entry(7003, 16848)]);
    recorded.answer(Method::Post, &sonarr("/release"), 200, r#"{"guid": "g"}"#);
    recorded.answer(Method::Delete, &sonarr("/queue/"), 200, "");
    recorded.answer(
        Method::Get,
        &sonarr("/episode"),
        200,
        &json!([
            {"id": 16846, "seriesId": 7, "seasonNumber": 1, "episodeNumber": 1, "hasFile": true,
             "monitored": true},
            {"id": 16847, "seriesId": 7, "seasonNumber": 1, "episodeNumber": 2, "hasFile": false,
             "monitored": true},
            {"id": 16848, "seriesId": 7, "seasonNumber": 1, "episodeNumber": 3, "hasFile": false,
             "monitored": true}
        ])
        .to_string(),
    );
    // The pack in the download client, its three entries claimed by Sonarr.
    let torrent = singularr::engines::ClientDownload {
        id: PACK_HASH.to_ascii_lowercase(),
        download_id: PACK_HASH.to_string(),
        protocol: singularr::engines::Protocol::Torrent,
        name: PACK.to_string(),
        category: Some("sonarr".to_string()),
        status: singularr::engines::DownloadStatus::Seeding,
        state: "uploading".to_string(),
        progress: 1.0,
        size_bytes: 14_042_331_136,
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
        "sonarr".to_string(),
        [7001, 7002, 7003]
            .into_iter()
            .map(|queue_id| singularr::engines::QueueItem {
                queue_id,
                engine_title_id: Some(7),
                title: PACK.to_string(),
                download_id: Some(PACK_HASH.to_string()),
                status: Some("completed".to_string()),
                tracked_state: Some("importPending".to_string()),
                tracked_status: Some("warning".to_string()),
                messages: Vec::new(),
                indexer: Some("Indexer Two".to_string()),
            })
            .collect(),
    );
    reconcile(&t.pool, &journal, "qbittorrent", vec![torrent], &claims)
        .await
        .unwrap();
    let act_of = |id: i64| {
        let pool = t.pool.clone();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
        }
    };
    // The grab of the pack: the first of its entries confirms it.
    let avatar = title_with_tvdb(&t.pool, 385925).await;
    let release = singularr::engines::FoundRelease {
        indexer_flags: None,
        info_hash: None,
        guid: "https://indexer.example.org/guid/5e4a0c7d1b2f".to_string(),
        indexer_id: 18,
        indexer: Some("Indexer Two".to_string()),
        name: PACK.to_string(),
        protocol: Some("torrent".to_string()),
        quality: Some("WEBDL-1080p".to_string()),
        size: Some(14_042_331_136),
        age_days: Some(1),
        published: None,
        seeders: Some(41),
        leechers: Some(3),
        grabs: None,
        languages: vec!["English".to_string()],
        group: Some("FLUX".to_string()),
        edition: None,
        season: Some(1),
        episodes: Vec::new(),
        full_season: true,
        formats: Vec::new(),
        score: Some(0),
        approved: true,
        rejections: Vec::new(),
        temporarily_rejected: false,
    };
    let mut new = acts::grab(
        "sonarr",
        "Sonarr",
        acts::title_json(
            avatar,
            "show",
            Some(82452),
            "Avatar: The Last Airbender",
            Some(2024),
        ),
        7,
        &release,
        "user:owner@example.com",
        false,
    );
    new.key = "api:user:owner@example.com:pack".to_string();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let grab = outbox.enqueue(&mut tx, new).await.unwrap().into_act();
    tx.commit().await.unwrap();
    assert_eq!(outbox.send(grab.id).await.unwrap(), "Sent");
    assert_eq!(outbox.confirm(grab.id, 1, 1).await.unwrap(), "Confirmed");
    assert_eq!(
        act_of(grab.id).await.result.unwrap()["confirmed"],
        json!({"queue": 7001, "download": PACK_HASH})
    );
    // Import anyway and remove: each asks for the pack by its first entry.
    let file = |path: &str, episode: i64| {
        json!({
            "path": path, "size": 2_340_388_522_i64, "series": {"id": 7}, "seasonNumber": 1,
            "episodes": [{"id": episode}],
            "quality": {
                "quality": {"id": 3, "name": "WEBDL-1080p", "source": "web", "resolution": 1080},
                "revision": {"version": 1, "real": 0, "isRepack": false}
            },
            "languages": [{"id": 1, "name": "English"}], "releaseGroup": "FLUX",
            "downloadId": PACK_HASH, "indexerFlags": 0, "releaseType": "seasonPack",
            "rejections": [{"reason": "Not an upgrade for existing episode file(s)",
                            "type": "permanent"}]
        })
    };
    recorded.answer(
        Method::Get,
        &sonarr("/manualimport"),
        200,
        &json!([
            file(
                &format!("/downloads/{PACK}/Avatar.The.Last.Airbender.2024.S01E01.1080p.NF.WEB-DL.DDP5.1.H.264-FLUX.mkv"),
                16846
            ),
            file(
                &format!("/downloads/{PACK}/Avatar.The.Last.Airbender.2024.S01E02.1080p.NF.WEB-DL.DDP5.1.H.264-FLUX.mkv"),
                16847
            ),
        ])
        .to_string(),
    );
    recorded.answer_body(
        Method::Post,
        &sonarr("/command"),
        "ManualImport",
        201,
        r#"{"id": 950, "status": "queued"}"#,
    );
    let row = format!("q-{}", PACK_HASH.to_ascii_lowercase());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let acts_running = acts_runtime(&st);
    let (imported_status, _, imported) = call(
        &app,
        "POST",
        &format!("/api/v1/activity/queue/{row}/import"),
        &session,
        None,
    )
    .await;
    let (removed_status, _, removed) = call(
        &app,
        "DELETE",
        &format!("/api/v1/activity/queue/{row}?blocklist=false"),
        &session,
        None,
    )
    .await;
    acts_running.stop().await;
    assert_eq!(imported_status, StatusCode::OK, "{imported}");
    assert_eq!(removed_status, StatusCode::OK, "{removed}");
    let sent = acts_sent(&recorded);
    let manual: Vec<&serde_json::Value> = sent
        .iter()
        .filter(|(m, at, _)| *m == Method::Post && at == "/api/v3/command")
        .filter_map(|(_, _, body)| body.as_ref())
        .filter(|b| b["name"] == "ManualImport")
        .collect();
    assert_eq!(manual.len(), 1, "{sent:?}");
    assert_eq!(
        (
            &manual[0]["importMode"],
            &manual[0]["files"][0]["episodeIds"],
            &manual[0]["files"][1]["episodeIds"]
        ),
        (&json!("copy"), &json!([16846]), &json!([16847]))
    );
    let removals: Vec<&str> = sent
        .iter()
        .filter(|(m, _, _)| *m == Method::Delete)
        .map(|(_, at, _)| at.as_str())
        .collect();
    assert_eq!(
        removals,
        ["/api/v3/queue/7001?removeFromClient=true&blocklist=false"]
    );
    // The import: a new file of episode 5 is not the pack's. Episode 2's is.
    let added = chrono::Utc::now().to_rfc3339();
    let episode_file = |id: i64, relative: &str, at: &str| {
        json!({
            "id": id, "seriesId": 7, "seasonNumber": 1, "relativePath": relative,
            "path": format!("{AVATAR_FOLDER}/{relative}"), "size": 2_340_388_522_i64,
            "dateAdded": at,
            "quality": {
                "quality": {"id": 3, "name": "WEBDL-1080p"},
                "revision": {"version": 1, "real": 0, "isRepack": false}
            },
            "languages": [{"id": 1, "name": "English"}],
            "customFormats": [], "customFormatScore": 0
        })
    };
    let held = episode_file(
        34462,
        &format!("Season 01/{AVATAR_FILE}"),
        "2024-03-01T00:00:00Z",
    );
    let fifth = episode_file(
        34470,
        "Season 01/Avatar - The Last Airbender (2024) - S01E05 - Spirited Away [WEBDL-1080p][Opus 5.1][HEVC]-Kitsune.mkv",
        &added,
    );
    let second = episode_file(
        34471,
        "Season 01/Avatar - The Last Airbender (2024) - S01E02 - Warriors [WEBDL-1080p][Opus 5.1][HEVC]-Kitsune.mkv",
        &added,
    );
    recorded.answer(
        Method::Get,
        &sonarr("/command/950"),
        200,
        r#"{"id": 950, "name": "ManualImport", "status": "started"}"#,
    );
    let files = |listed: &[&serde_json::Value]| {
        recorded.answer(
            Method::Get,
            &sonarr("/episodefile?seriesId=7"),
            200,
            &json!(listed).to_string(),
        );
    };
    files(&[&held, &fifth]);
    let import = imported["act_id"].as_i64().unwrap();
    assert_eq!(
        outbox.confirm(import, 1, 1).await.unwrap(),
        "Not seen yet: read 1 of 6"
    );
    files(&[&held, &fifth, &second]);
    assert_eq!(outbox.confirm(import, 1, 2).await.unwrap(), "Confirmed");
    assert_eq!(
        act_of(import).await.result.unwrap()["confirmed"]["file"],
        second["relativePath"]
    );
    // The removal: two entries of the pack still listed, then none.
    queue(&[entry(7002, 16847), entry(7003, 16848)]);
    let removal = removed["act_id"].as_i64().unwrap();
    assert_eq!(
        outbox.confirm(removal, 1, 1).await.unwrap(),
        "Not seen yet: read 1 of 6"
    );
    queue(&[]);
    assert_eq!(outbox.confirm(removal, 1, 2).await.unwrap(), "Confirmed");
    assert_eq!(bodies_of(&t.pool, "download_queue_removed").await.len(), 1);
    t.drop_db().await;
}

/// A read that cannot tell decides nothing. A grab the manager took, whose reads all fail, is
/// unconfirmed at its last read, its release held: the bell offers Mark not sent. A second grab
/// of the release is that act with nothing sent. A removal and a search whose reads fail
/// are unconfirmed too, never sent again.
#[tokio::test]
async fn an_act_its_reads_cannot_see_is_unconfirmed_and_never_sent_again() {
    let Some(t) = TestDb::new("acts_unseen").await else {
        return;
    };
    use serde_json::json;
    use singularr::acquire::acts;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    refused_in_queue(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let outbox = st.outbox();
    let keyed = |key: &'static str| {
        [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key),
        ]
    };
    let path = "/api/v1/titles/movie-763215/grab";
    let grab = json!({"guid": GRAB_GUID, "indexerId": 17}).to_string();
    let removal = format!(
        "/api/v1/activity/queue/q-{}?blocklist=false",
        REFUSED_HASH.to_ascii_lowercase()
    );
    let acts_running = acts_runtime(&st);
    let (status, _, grabbed) = call(&app, "POST", path, &keyed("u-1"), Some(&grab)).await;
    assert_eq!(status, StatusCode::OK, "{grabbed}");
    let (status, _, removed) = call(&app, "DELETE", &removal, &keyed("u-2"), None).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    acts_running.stop().await;
    let scope = singularr::engines::ManagerAct::SearchMovies { movies: vec![501] };
    let mut new = acts::search(
        "radarr",
        "Radarr",
        &scope,
        acts::Searched::default(),
        "user:owner@example.com",
    );
    new.key = "api:user:owner@example.com:u-3".to_string();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let searched = outbox.enqueue(&mut tx, new).await.unwrap().into_act();
    tx.commit().await.unwrap();
    assert_eq!(outbox.send(searched.id).await.unwrap(), "Sent");
    // Radarr answers no read: its queue, its history and its commands fail.
    for part in ["/api/v3/queue", "/api/v3/history", "/api/v3/command"] {
        recorded.fail(
            Method::Get,
            &format!("{RADARR}{part}"),
            "connection refused",
        );
    }
    deliver_acts(&st).await;
    let grab_id = grabbed["act_id"].as_i64().unwrap();
    for (id, what) in [
        (grab_id, "grab"),
        (removed["act_id"].as_i64().unwrap(), "removal"),
        (searched.id, "search"),
    ] {
        let act = singularr::core::outbox::act(&t.pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                act.state.as_str(),
                act.error_class.as_deref(),
                act.attempts,
                act.open_key.is_some()
            ),
            ("unknown", Some("unseen"), 1, true),
            "{what}"
        );
    }
    let sent = || {
        let calls = acts_sent(&recorded);
        let count = |method: Method, at: &str| {
            calls
                .iter()
                .filter(|(m, path, _)| *m == method && path.starts_with(at))
                .count()
        };
        (
            count(Method::Post, "/api/v3/release"),
            count(Method::Delete, "/api/v3/queue/"),
            count(Method::Post, "/api/v3/command"),
        )
    };
    let only = format!(
        "/api/v1/activity/queue?ids=q-{}",
        REFUSED_HASH.to_ascii_lowercase()
    );
    assert_eq!(
        get_ok(&app, &only).await["queue"][0]["removal"],
        "unconfirmed"
    );
    assert_eq!(sent(), (1, 1, 1), "each sent once");
    // The bell offers Mark not sent.
    let item = act_item(&app, grab_id).await;
    assert_eq!(
        (&item["tone"], &item["detail"]),
        (
            &json!("warn"),
            &json!(format!("Unconfirmed: Grab of {GRAB_NAME}"))
        )
    );
    // A second grab of the release is that act: nothing is sent.
    let (status, _, again) = call(&app, "POST", path, &keyed("u-4"), Some(&grab)).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{again}");
    assert_eq!(
        (&again["code"], &again["act"]),
        (&json!("singularr.unconfirmed"), &json!(grab_id))
    );
    assert_eq!(sent(), (1, 1, 1), "nothing more was sent");
    t.drop_db().await;
}

/// A grab on purpose (`again`) is a request of its own. Without a key, in the 5 min bucket of a
/// grab that went through, it is a new act and it is sent. A second one in the bucket is that
/// act. One key sent with and without `again` names two requests: 422.
#[tokio::test]
async fn a_grab_on_purpose_is_a_request_of_its_own() {
    let Some(t) = TestDb::new("acts_grab_again").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    let app = routes::router(st.clone());
    let outbox = st.outbox();
    let path = "/api/v1/titles/movie-763215/grab";
    let grab = json!({"guid": GRAB_GUID, "indexerId": 17}).to_string();
    let again = json!({"guid": GRAB_GUID, "indexerId": 17, "again": true}).to_string();
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let grabs = || {
        acts_sent(&recorded)
            .iter()
            .filter(|(m, at, _)| *m == Method::Post && at == "/api/v3/release")
            .count()
    };
    // A grab without a key, confirmed by the queue.
    let acts_running = acts_runtime(&st);
    let (status, _, first) = call(&app, "POST", path, &session, Some(&grab)).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let first_id = first["act_id"].as_i64().unwrap();
    let listed = queue_record(77, 500, GRAB_NAME, "ABC123");
    let mut elsewhere = listed.clone();
    elsewhere["indexer"] = json!("Another indexer");
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue_page(&[elsewhere, queue_record(79, 501, GRAB_NAME, "WRONGTITLE")]),
    );
    assert_ne!(outbox.confirm(first_id, 1, 1).await.unwrap(), "Confirmed");
    let similar = queue_record(78, 500, GRAB_NAME, "OTHERHASH");
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue_page(&[listed.clone(), similar]),
    );
    assert_ne!(outbox.confirm(first_id, 1, 2).await.unwrap(), "Confirmed");
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue_page(&[listed]),
    );
    assert_eq!(outbox.confirm(first_id, 1, 3).await.unwrap(), "Confirmed");
    // On purpose, without a key, in the same bucket: an act of its own, sent.
    let acts_running = acts_runtime(&st);
    let (status, _, on_purpose) = call(&app, "POST", path, &session, Some(&again)).await;
    assert_eq!(status, StatusCode::OK, "{on_purpose}");
    assert_ne!(on_purpose["act_id"], first["act_id"]);
    assert_eq!(
        (&on_purpose["earlier"], &on_purpose["state"]),
        (&json!(false), &json!("sent"))
    );
    assert_eq!(grabs(), 2);
    // The same request again in the bucket is that act.
    let (status, _, same) = call(&app, "POST", path, &session, Some(&again)).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{same}");
    assert_eq!(same["act_id"], on_purpose["act_id"]);
    assert_eq!(grabs(), 2, "nothing more was sent");
    // One key with `again`, then without it: two requests.
    let on_purpose_id = on_purpose["act_id"].as_i64().unwrap();
    let seen = chrono::Utc::now().to_rfc3339();
    let history = |id, movie, hash: &str, guid: Option<&str>, indexer: &str| {
        json!({"id":id, "movieId":movie, "sourceTitle":GRAB_NAME, "date":seen, "eventType":"grabbed",
               "downloadId":hash, "data":{"indexer":indexer,"guid":guid}})
    };
    let source = "Torrenting (Prowlarr)";
    let weak = |id, hash: &str| history(id, 500, hash, None, source);
    let cases = [
        (
            "two history downloads",
            vec![weak(1, "A"), weak(2, "B")],
            vec![],
            false,
        ),
        (
            "queue and history disagree",
            vec![weak(3, "B")],
            vec![queue_record(77, 500, GRAB_NAME, "A")],
            false,
        ),
        (
            "known foreign identities",
            vec![
                history(4, 500, "A", Some("other-guid"), source),
                history(5, 501, "A", Some(GRAB_GUID), source),
                history(6, 500, "A", Some(GRAB_GUID), "Elsewhere"),
            ],
            vec![],
            false,
        ),
        (
            "one download across history",
            vec![weak(7, "A"), weak(8, "a")],
            vec![],
            true,
        ),
    ];
    for (i, (case, records, queue, expected)) in cases.into_iter().enumerate() {
        recorded.answer(
            Method::Get,
            &format!("{RADARR}/api/v3/queue"),
            200,
            &queue_page(&queue),
        );
        recorded.answer(Method::Get, &format!("{RADARR}/api/v3/history?page=1&pageSize=100&sortKey=date&sortDirection=descending&eventType=1"), 200,
            &json!({"page":1,"pageSize":100,"totalRecords":records.len(),"records":records}).to_string());
        let outcome = outbox
            .confirm(on_purpose_id, 1, (i + 1) as u32)
            .await
            .unwrap();
        assert_eq!(outcome == "Confirmed", expected, "{case}: {outcome}");
    }
    let keyed: [(&str, &str); 2] = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "k-1"),
    ];
    let acts_running = acts_runtime(&st);
    let (status, _, keyed_again) = call(&app, "POST", path, &keyed, Some(&again)).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{keyed_again}");
    assert_eq!(grabs(), 3);
    let (status, _, mismatch) = call(&app, "POST", path, &keyed, Some(&grab)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{mismatch}");
    assert_eq!(mismatch["code"], "singularr.idempotency_mismatch");
    assert_eq!(grabs(), 3);
    t.drop_db().await;
}

/// A manager that does not answer holds one worker of the acts queue: the other manager's act
/// goes out at once. Its own second act waits for its first.
#[tokio::test]
async fn a_silent_manager_holds_one_worker_and_the_other_s_acts_go_out() {
    let Some(t) = TestDb::new("acts_fair").await else {
        return;
    };
    use singularr::acquire::acts;
    use singularr::engines::ManagerAct;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let (open, gate) = tokio::sync::watch::channel(false);
    let entered = Arc::new(tokio::sync::Notify::new());
    let silent = Arc::new(Silent {
        entered: entered.clone(),
        inner: recorded.clone(),
        part: RADARR.to_string(),
        open: gate,
    });
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound_over(silent)).await;
    let outbox = st.outbox();
    let ask = |manager: &str, call: ManagerAct, key: &str| {
        let mut act = acts::search(
            manager,
            manager,
            &call,
            acts::Searched::default(),
            "user:owner@example.com",
        );
        act.key = format!("api:user:owner@example.com:{key}");
        act
    };
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let mut ids = Vec::new();
    for new in [
        ask(
            "radarr",
            ManagerAct::SearchMovies { movies: vec![500] },
            "r-1",
        ),
        ask(
            "radarr",
            ManagerAct::SearchMovies { movies: vec![501] },
            "r-2",
        ),
    ] {
        ids.push(outbox.enqueue(&mut tx, new).await.unwrap().into_act().id);
    }
    tx.commit().await.unwrap();
    let state = |id: i64| {
        let pool = t.pool.clone();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .state
        }
    };
    let acts_running = acts_runtime(&st);
    // Start the healthy manager's clock only once the other transport is actually blocked.
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("the first manager reached its closed transport");
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let healthy_act = ask("sonarr", ManagerAct::SearchSeries { series: 7 }, "s-1");
    ids.push(
        outbox
            .enqueue(&mut tx, healthy_act)
            .await
            .unwrap()
            .into_act()
            .id,
    );
    tx.commit().await.unwrap();
    let began = Instant::now();
    let healthy =
        singularr::core::outbox::rested(&t.pool, ids[2], Duration::ZERO, Duration::from_secs(10))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(healthy.state, "sent");
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "the healthy manager's act went out at once: {:?}",
        began.elapsed()
    );
    assert_eq!(
        (state(ids[0]).await, state(ids[1]).await),
        ("sending".to_string(), "pending".to_string()),
        "the silent manager holds one worker, its second act waits"
    );
    open.send(true).unwrap();
    acts_rest(&t.pool).await;
    acts_running.stop().await;
    assert_eq!(
        (state(ids[0]).await, state(ids[1]).await),
        ("sent".to_string(), "sent".to_string())
    );
    t.drop_db().await;
}
