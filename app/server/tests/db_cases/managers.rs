//! The managers: their passes as jobs, recorded health, history reads and each action's access.
use super::*;

#[tokio::test]
async fn engine_state_follows_the_passes_and_journals_the_turns() {
    let Some(t) = TestDb::new("engines").await else {
        return;
    };
    let journal = Journal::new();
    let set = EngineSet::new(
        vec![],
        None,
        slots(&[
            ("radarr", "radarr", Some("radarr")),
            ("qbittorrent", "qbittorrent", None),
        ]),
    );
    let ok = || {
        Ok(PassOk {
            took: Duration::from_millis(42),
            version: Some("5.1".into()),
            counts: serde_json::json!({ "titles": 3 }),
        })
    };
    set.report(&t.pool, &journal, "radarr", "titles", ok())
        .await
        .unwrap();
    set.report(
        &t.pool,
        &journal,
        "radarr",
        "queue",
        Ok(PassOk::new(
            Duration::from_millis(7),
            serde_json::json!({ "queue": 1 }),
        )),
    )
    .await
    .unwrap();
    set.report(
        &t.pool,
        &journal,
        "radarr",
        "queue",
        Err("192.0.2.61 did not answer: timed out".into()),
    )
    .await
    .unwrap();
    set.report(
        &t.pool,
        &journal,
        "radarr",
        "queue",
        Err("192.0.2.61 did not answer: timed out".into()),
    )
    .await
    .unwrap();
    // The queue pass that failed recovers: the engine is up again.
    set.report(&t.pool, &journal, "radarr", "queue", ok())
        .await
        .unwrap();
    assert_eq!(
        kinds(&t.pool, 0).await,
        vec!["engine_up", "engine_down", "engine_up"]
    );

    let status = statuses(&t.pool, &set).await.unwrap();
    assert_eq!(status.len(), 2);
    let radarr = &status[0];
    assert!(radarr.ok && radarr.configured);
    assert_eq!(radarr.version.as_deref(), Some("5.1"));
    assert_eq!(radarr.latency_ms, Some(42));
    assert_eq!(
        radarr.counts,
        serde_json::json!({ "titles": 3, "queue": 1 }),
        "counts of the passes are merged"
    );
    assert_eq!((radarr.failures, radarr.last_error.clone()), (0, None));
    assert!(!status[1].ok, "an engine that was never asked is not up");

    // The round trips of the calls that succeeded, oldest first, and never more than 20.
    assert_eq!(radarr.latency_ms_history, vec![42, 7, 42]);
    for i in 0..25u64 {
        let pass = PassOk::new(Duration::from_millis(100 + i), serde_json::json!({}));
        set.report(&t.pool, &journal, "radarr", "queue", Ok(pass))
            .await
            .unwrap();
    }
    let status = statuses(&t.pool, &set).await.unwrap();
    assert_eq!(
        status[0].latency_ms_history,
        (105..125).collect::<Vec<i32>>()
    );
    assert_eq!(status[0].latency_ms, Some(124));
    assert!(status[1].latency_ms_history.is_empty());

    // A fresh process learns the last state from the table, so a restart is not a turn.
    let restarted = EngineSet::new(vec![], None, slots(&[("radarr", "radarr", Some("radarr"))]));
    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    restarted
        .report(&t.pool, &journal, "radarr", "titles", ok())
        .await
        .unwrap();
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), last);
    t.drop_db().await;
}

/// An integration is down while any pass of it fails, with that pass's error: a later pass that
/// succeeds hides nothing. One `engine_down`, and no `engine_up` until the failing pass recovers.
#[tokio::test]
async fn an_integration_is_down_while_any_pass_of_it_fails() {
    let Some(t) = TestDb::new("health_by_pass").await else {
        return;
    };
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[("RADARR_API_KEY", "a-key")]);
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let token = auth::create_key(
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
    let read = format!("Bearer {}", token.secret);
    let app = routes::router(st.clone());
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    const DOWN: &str = "192.0.2.61 answered 503 for /api/v3/movie";
    st.engines
        .report(&t.pool, &journal, "radarr", "titles", Err(DOWN.into()))
        .await
        .unwrap();
    let queue = || {
        Ok(PassOk::new(
            Duration::from_millis(9),
            serde_json::json!({ "queue": 2 }),
        ))
    };
    st.engines
        .report(&t.pool, &journal, "radarr", "queue", queue())
        .await
        .unwrap();

    // The line a person reads says why in short. The error, which names a host, a status and a
    // path, stays on the integration's record.
    let shown = listed_integration(&app, &read, "radarr").await;
    assert_eq!(
        (shown["state"].as_str(), shown["detail"].as_str()),
        (Some("down"), Some("Service error"))
    );
    let status = statuses(&t.pool, &st.engines).await.unwrap();
    let row = status.iter().find(|s| s.engine == "radarr").unwrap();
    assert!(!row.ok);
    assert_eq!((row.last_error.as_deref(), row.failures), (Some(DOWN), 1));
    assert_eq!(kinds(&t.pool, before).await, vec!["engine_down"]);

    // Another good queue pass changes nothing. The titles pass that recovers turns it up.
    st.engines
        .report(&t.pool, &journal, "radarr", "queue", queue())
        .await
        .unwrap();
    assert_eq!(kinds(&t.pool, before).await, vec!["engine_down"]);
    assert_eq!(
        listed_integration(&app, &read, "radarr").await["state"],
        "down"
    );
    st.engines
        .report(&t.pool, &journal, "radarr", "titles", queue())
        .await
        .unwrap();
    assert_eq!(
        kinds(&t.pool, before).await,
        vec!["engine_down", "engine_up"]
    );
    assert_eq!(
        listed_integration(&app, &read, "radarr").await["state"],
        "ok"
    );
    let status = statuses(&t.pool, &st.engines).await.unwrap();
    let row = status.iter().find(|s| s.engine == "radarr").unwrap();
    assert!(row.ok);
    assert_eq!((row.last_error.clone(), row.failures), (None, 0));
    t.drop_db().await;
}

/// The calls of one page of a grab history.
fn page_calls(recorded: &Recorded, page: u32) -> usize {
    let part = format!("/history?page={page}&pageSize=250");
    recorded
        .urls_seen()
        .iter()
        .filter(|u| u.contains(&part))
        .count()
}

/// A service that does one of Singularr's jobs is asked regularly whether it answers, so its state
/// is never a guess: online with its version, or down.
#[tokio::test]
async fn a_service_beside_singularr_is_checked_regularly() {
    let Some(t) = TestDb::new("service_check").await else {
        return;
    };
    let recorded = Recorded::new();
    let status = "http://subtitles.test:6767/api/system/status";
    recorded.answer(
        Method::Get,
        status,
        200,
        r#"{"data": {"bazarr_version": "1.6"}}"#,
    );
    let env = [
        ("RADARR_URL", ""),
        ("SONARR_URL", ""),
        ("QBIT_USER", ""),
        ("BAZARR_URL", "http://subtitles.test:6767"),
        ("BAZARR_API_KEY", "k"),
        ("SINGULARR_SYNC_JITTER_SECS", "0"),
    ];
    let out = super::takeover::reaching(&env, recorded.clone());
    let st = state_with_instance(&t.pool, Journal::new(), &env, &out, None);
    let schedules = runtime_jobs::schedules(&st.config, &st.settings, Some(&st.engines));
    let check = schedules.iter().find(|s| s.key == "bazarr:check").unwrap();
    assert_eq!(
        (
            check.integration.as_deref(),
            runtime_jobs::listed(&check.key)
        ),
        (Some("bazarr"), Some("check"))
    );
    assert!(
        st.engines
            .passes(true)
            .contains(&("bazarr".into(), "check"))
    );

    let app = routes::router(st.clone());
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let token = auth::create_key(
        &t.pool,
        &st.journal,
        &owner,
        &NewApiKey {
            name: "reader".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    let read = format!("Bearer {}", token.secret);
    assert_eq!(
        listed_integration(&app, &read, "bazarr").await["detail"],
        "Not contacted"
    );
    let (jobs, sync) = start_sync_jobs(&st).await;
    let run = async || {
        runtime::run_and_wait(&t.pool, "bazarr:check", serde_json::json!({}))
            .await
            .unwrap()
            .unwrap()
    };
    let ended = run().await;
    assert!(ended.ok(), "{ended:?}");
    let shown = listed_integration(&app, &read, "bazarr").await;
    assert_eq!(
        (&shown["state"], &shown["version"]),
        (&serde_json::json!("ok"), &serde_json::json!("1.6")),
        "{shown}"
    );
    recorded.answer(Method::Get, status, 503, "");
    assert!(!run().await.ok());
    let shown = listed_integration(&app, &read, "bazarr").await;
    assert_eq!(shown["state"], "down", "{shown}");
    jobs.stop().await;
    sync.stop();
    t.drop_db().await;
}

/// The passes of the managers and the download clients are jobs of the runtime (B9b). Each run
/// writes its pass row, the claims and its markers. It ends its job in the same commit. The
/// downloads job judges each download by the claims of its id. A download nobody claims is an
/// orphan once every arr was heard. `GET /api/v1/jobs` lists the passes with the ids and the
/// intervals of their loops. A pass runs now from the Jobs page and from its integration.
/// `forget_other_passes` knows every pass the runtime runs.
#[tokio::test]
async fn the_manager_and_download_passes_run_as_jobs() {
    let Some(t) = TestDb::new("sync_jobs").await else {
        return;
    };
    let recorded = Recorded::new();
    let mut movie_files: serde_json::Value =
        serde_json::from_str(&fixture("radarr_moviefile.json")).unwrap();
    movie_files[0]["indexerFlags"] = serde_json::json!(33);
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &movie_files.to_string(),
    );
    let mut episodes: serde_json::Value =
        serde_json::from_str(&fixture("sonarr_episodefile.json")).unwrap();
    episodes[0]["indexerFlags"] = serde_json::json!(9);
    episodes[1]["indexerFlags"] = serde_json::json!(513);
    record_sonarr(&recorded, &episodes.to_string());
    recorded.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/history"),
        200,
        r#"{"page": 1, "pageSize": 250, "totalRecords": 0, "records": []}"#,
    );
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
        &fixture("qbit_torrents.json"),
    );
    let journal = Journal::new();
    let st = state_on(
        &t.pool,
        journal.clone(),
        &[
            ("RADARR_API_KEY", "test-key"),
            ("SONARR_API_KEY", "test-key"),
            ("QBIT_URL", QBIT),
            ("QBIT_PASS", "p"),
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
        ],
        recorded.clone(),
    );

    // Every pass the runtime runs is one `forget_other_passes` keeps. Every pass it keeps of a
    // manager or a download client has a schedule.
    let schedules = runtime_jobs::schedules(&st.config, &st.settings, Some(&st.engines));
    let run: Vec<(String, &str)> = schedules
        .iter()
        .filter_map(|s| Some((s.integration.clone()?, runtime_jobs::listed(&s.key)?)))
        .collect();
    let passes = st.engines.passes(true);
    for pass in &run {
        assert!(passes.contains(pass), "{pass:?} is not in {passes:?}");
    }
    for pass in passes
        .iter()
        .filter(|(_, p)| ["titles", "queue", "history", "downloads"].contains(p))
    {
        assert!(run.contains(pass), "{pass:?} has no schedule");
    }
    assert_eq!(run.len(), 7);

    let (jobs, sync) = start_sync_jobs(&st).await;
    for key in [
        "radarr:titles",
        "sonarr:titles",
        "radarr:queue",
        "sonarr:queue",
        "radarr:history",
        "sonarr:history",
        // After every arr was heard: the orphans are settled.
        "qbittorrent:downloads",
    ] {
        let ended = runtime::run_and_wait(&t.pool, key, serde_json::json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(ended.ok(), "{key}: {ended:?}");
    }

    let copy_id: i64 =
        sqlx::query_scalar("SELECT id FROM copies WHERE engine = 'radarr' AND engine_file_id = $1")
            .bind(movie_files[0]["id"].as_i64().unwrap())
            .fetch_one(&t.pool)
            .await
            .unwrap();
    let row = singularr::catalog::store::copy(&t.pool, copy_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.file_facts().indexer_flags,
        Some(vec!["Freeleech".into(), "Internal".into()])
    );
    let book = singularr::lifecycle::formats::book(&t.pool, "radarr")
        .await
        .unwrap();
    assert_eq!(
        book.files[&movie_files[0]["id"].as_i64().unwrap()].indexer_flags,
        row.indexer_flags
    );
    // The same flag names have a different bitmask on a series. A
    // partially recognized report must survive persistence as unknown.
    for (episode, expected) in [
        (
            &episodes[0],
            Some(vec!["Freeleech".to_owned(), "Internal".to_owned()]),
        ),
        (&episodes[1], None),
    ] {
        let id: i64 = sqlx::query_scalar(
            "SELECT id FROM copies WHERE engine = 'sonarr' AND engine_file_id = $1",
        )
        .bind(episode["id"].as_i64().unwrap())
        .fetch_one(&t.pool)
        .await
        .unwrap();
        let held = singularr::catalog::store::copy(&t.pool, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(held.file_facts().indexer_flags, expected);
    }
    // The claims: Radarr's queue and history, Sonarr's queue.
    let claimed: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT manager, source, count(*) FROM download_claims GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert!(
        claimed.contains(&("radarr".into(), "queue".into(), 3))
            && claimed.contains(&("radarr".into(), "history".into(), 2)),
        "{claimed:?}"
    );
    // Sonarr's history holds no record: no marker says where a read stopped.
    assert_eq!(
        (
            claims::loaded_id(&t.pool, "radarr")
                .await
                .unwrap()
                .is_some(),
            claims::loaded_id(&t.pool, "sonarr").await.unwrap()
        ),
        (true, None)
    );
    for (arr, name) in [
        ("radarr", claims::HISTORY_LOADED),
        ("radarr", claims::FILES_FULL_AT),
        ("sonarr", claims::FILES_FULL_AT),
    ] {
        assert!(
            claims::marked_at(&t.pool, arr, name)
                .await
                .unwrap()
                .is_some(),
            "{arr} {name}"
        );
    }
    // Radarr's titles pass kept the custom formats of its two files, with the time it asked.
    let formats: Vec<(String, i64)> =
        sqlx::query_as("SELECT manager, count(*) FROM manager_file_formats GROUP BY 1 ORDER BY 1")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(formats, vec![("radarr".to_string(), 2)]);
    assert!(
        claims::marked_at(&t.pool, "radarr", "formats.refreshed_at")
            .await
            .unwrap()
            .is_some()
    );
    // Each pass wrote its row. Every one went well.
    let rows = pass_rows(&t.pool).await;
    assert_eq!(rows.len(), 7, "{rows:?}");
    assert!(rows.iter().all(|(_, _, ok)| *ok), "{rows:?}");
    // A torrent of Radarr's queue is Radarr's. The one nobody claims is an orphan: every arr was
    // heard.
    let owners: Vec<(String, Option<String>, bool)> =
        sqlx::query_as("SELECT hash, owner, orphan FROM downloads ORDER BY hash")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(
        (owners.len(), owners[0].1.as_deref(), owners[3].2),
        (4, Some("radarr"), true),
        "{owners:?}"
    );
    let settled: Option<String> = sqlx::query_scalar(
        "SELECT counts->>'ownership_settled' FROM engine_state WHERE engine = 'qbittorrent'",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(settled.as_deref(), Some("true"));
    // Each run is a check of its integration.
    let checks = singularr::core::checks::recent().of("radarr");
    for via in ["titles", "queue", "history"] {
        assert!(checks.iter().any(|c| c.via == via && c.ok), "{via}");
    }

    let app = routes::router(st.clone());
    let owner: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, panel) = call(&app, "GET", "/api/v1/jobs", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{panel}");
    let listed: Vec<(String, u64, String, String)> = panel["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| j["integration"].is_string())
        .map(|j| {
            (
                j["id"].as_str().unwrap().to_string(),
                j["every"].as_u64().unwrap(),
                j["integration"].as_str().unwrap().to_string(),
                j["lastResult"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let ok =
        |id: &str, every: u64, of: &str| (id.to_string(), every, of.to_string(), "ok".to_string());
    assert_eq!(
        listed,
        vec![
            ok("qbittorrent:downloads", 30, "qbittorrent"),
            ok("radarr:history", 900, "radarr"),
            ok("radarr:queue", 60, "radarr"),
            ok("radarr:titles", 900, "radarr"),
            ok("sonarr:history", 900, "sonarr"),
            ok("sonarr:queue", 60, "sonarr"),
            ok("sonarr:titles", 900, "sonarr"),
        ]
    );
    let queue = panel["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == "radarr:queue")
        .unwrap();
    assert!(
        queue["label"].as_str().unwrap().ends_with("download queue"),
        "{queue}"
    );
    assert_eq!(queue["lastDetail"], "3 in queue", "{queue}");
    // The integration's panel names its jobs as it did with the loops.
    let (status, _, panels) = call(&app, "GET", "/api/v1/integrations", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{panels}");
    let radarr = panels["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "radarr")
        .unwrap();
    assert_eq!(
        radarr["jobs"],
        serde_json::json!(["radarr:history", "radarr:queue", "radarr:titles"]),
        "{radarr}"
    );
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/jobs/qbittorrent:downloads/run",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (status, _, started) = call(
        &app,
        "POST",
        "/api/v1/integrations/radarr/sync",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(
        started["jobs"],
        serde_json::json!(["radarr:titles", "radarr:queue", "radarr:history"])
    );
    // An existing install may have a recent full-scan marker and only pre-upgrade file facts.
    // Restore the original explicit zero reports for the legacy refresh.
    recorded.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/episodefile?seriesId=1"),
        200,
        &fixture("sonarr_episodefile.json"),
    );
    sqlx::query(
        "UPDATE copies SET indexer_flags = NULL, facts_hash = 'legacy' WHERE engine = 'sonarr'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query(include_str!(
        "../../migrations/0056_refresh_indexer_evidence.sql"
    ))
    .execute(&t.pool)
    .await
    .unwrap();
    assert!(
        claims::marked_at(&t.pool, "sonarr", claims::FILES_FULL_AT)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        claims::loaded_id(&t.pool, "radarr")
            .await
            .unwrap()
            .is_some()
    );
    let run = runtime::run_and_wait(&t.pool, "sonarr:titles", serde_json::json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(run.ok(), "{run:?}");
    let reports: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM copies WHERE engine = 'sonarr' AND indexer_flags = ARRAY[]::text[]",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert!(
        reports > 0,
        "the next ordinary sync recovered the reported zero from Sonarr"
    );

    jobs.stop().await;
    sync.stop();

    // The rows the runtime wrote are the rows of the passes it runs.
    assert_eq!(
        st.engines.forget_other_passes(&t.pool, true).await.unwrap(),
        0
    );
    t.drop_db().await;
}

/// A history read takes pages newest first until a page holds a record the last read that ended
/// well saw (by the arr's record ids). A start reads the first page alone when nothing came since.
/// A re-grab of an old torrent at the top of a burst of 300 grabs reads on to those records. A read
/// cut short (here a page that fails, as a lost lease would) keeps its pages and moves no marker:
/// the next read goes on to the same records. Record ids that go backwards void the marker: the
/// read goes to its most pages. A start whose last full file pass is recent makes no full file
/// pass. Radarr's format book outlives a start.
#[tokio::test]
async fn a_history_read_stops_at_the_records_it_has() {
    let Some(t) = TestDb::new("sync_markers").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    // Each record: its id and the download id it grabbed.
    let hash = |n: i64| format!("{:040X}", n);
    let records = |from: i64, to: i64| -> Vec<(i64, String)> {
        (to..=from).rev().map(|id| (id, hash(id))).collect()
    };
    let answer = |pages: Vec<Vec<(i64, String)>>, total: i64| {
        for (n, page) in pages.into_iter().enumerate() {
            let records: Vec<serde_json::Value> = page
                .into_iter()
                .map(|(id, download)| serde_json::json!({ "id": id, "downloadId": download }))
                .collect();
            recorded.answer(
                Method::Get,
                &format!("{RADARR}/api/v3/history?page={}&pageSize=250", n + 1),
                200,
                &serde_json::json!({
                    "page": n + 1, "pageSize": 250, "totalRecords": total, "records": records
                })
                .to_string(),
            );
        }
    };
    answer(
        vec![records(1000, 751), records(750, 501), records(500, 401)],
        600,
    );
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("RADARR_API_KEY", "test-key"),
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
            ("SINGULARR_SYNC_HISTORY_MAX_PAGES", "3"),
        ],
        recorded.clone(),
    );
    let run = |key: &'static str| {
        let pool = t.pool.clone();
        async move {
            let ended = runtime::run_and_wait(&pool, key, serde_json::json!({}))
                .await
                .unwrap()
                .unwrap();
            assert!(ended.ok(), "{key}: {ended:?}");
        }
    };
    let count = || async { claims::history_count(&t.pool, "radarr").await.unwrap() };
    let loaded = || async { claims::loaded_id(&t.pool, "radarr").await.unwrap() };
    let calls = |n| page_calls(&recorded, n);
    let moviefile_calls = || {
        recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("/moviefile"))
            .count()
    };
    let complete = || async {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT counts->>'grab_history_complete' FROM engine_state WHERE engine = 'radarr'",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap()
    };

    // The first start reads the whole history. Its titles pass asks about the files' formats.
    let (jobs, sync) = start_sync_jobs(&st).await;
    run("radarr:history").await;
    run("radarr:titles").await;
    assert_eq!((calls(2), calls(3)), (1, 1));
    assert_eq!((count().await, loaded().await), (600, Some(1000)));
    assert_eq!(moviefile_calls(), 1);
    let full_at = claims::marked_at(&t.pool, "radarr", claims::FILES_FULL_AT)
        .await
        .unwrap();
    assert!(full_at.is_some());
    jobs.stop().await;
    sync.stop();

    // A start with nothing new: the first page of the history, no full file pass, no file asked
    // about again.
    let (jobs, sync) = start_sync_jobs(&st).await;
    run("radarr:history").await;
    run("radarr:titles").await;
    assert!(calls(1) >= 2);
    assert_eq!((calls(2), calls(3)), (1, 1));
    assert_eq!(moviefile_calls(), 1);
    assert_eq!(
        claims::marked_at(&t.pool, "radarr", claims::FILES_FULL_AT)
            .await
            .unwrap(),
        full_at
    );

    // A burst of 300 grabs whose newest re-grabs an old torrent: the read goes on to page 2.
    let mut burst = records(1300, 1051);
    burst[0].1 = hash(990);
    let mut second = records(1050, 1001);
    second.extend(records(1000, 801));
    answer(vec![burst.clone(), second], 900);
    let two = calls(2);
    run("radarr:history").await;
    assert_eq!(calls(2), two + 1);
    assert_eq!((count().await, loaded().await), (899, Some(1300)));

    // A read cut short at its second page: the first page stays, the marker stays. The next read
    // goes past the page the cut read stored, to the records the last good read saw.
    answer(vec![records(1550, 1301), burst], 1150);
    recorded.answer_once(
        Method::Get,
        "/api/v3/history?page=2&pageSize=250",
        400,
        "{}",
        &[],
    );
    let (one, two) = (calls(1), calls(2));
    let cut = runtime::run_and_wait(&t.pool, "radarr:history", serde_json::json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(!cut.ok(), "{cut:?}");
    assert_eq!((count().await, loaded().await), (1149, Some(1300)));
    run("radarr:history").await;
    assert_eq!((calls(1), calls(2)), (one + 2, two + 2));
    assert_eq!((count().await, loaded().await), (1149, Some(1550)));

    // The arr's database was rebuilt: its newest record is older than the marker's. The read goes
    // to its most pages (3 here). The marker takes the new newest record.
    answer(
        vec![records(750, 501), records(500, 251), records(250, 1)],
        5000,
    );
    let three = calls(3);
    run("radarr:history").await;
    assert_eq!(calls(3), three + 1);
    assert_eq!(loaded().await, Some(750));
    assert_eq!(complete().await.as_deref(), Some("false"));
    jobs.stop().await;
    sync.stop();
    t.drop_db().await;
}

/// One integration as `GET /api/v1/integrations` lists it.
async fn listed_integration(
    app: &axum::Router,
    authorization: &str,
    id: &str,
) -> serde_json::Value {
    let (status, _, listed) = call(
        app,
        "GET",
        "/api/v1/integrations",
        &[("authorization", authorization)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    listed["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no integration {id} in {listed}"))
}

/// Access per action: on one manager grab is allowed and remove refused. Each action that changes
/// is one journal event. A value saved before actions had rows reads as before: every action of
/// the type acts, now as one row per action.
#[tokio::test]
async fn each_action_of_a_manager_has_its_own_access() {
    use singularr::core::outbound::{Class, OutboundError};
    let Some(t) = TestDb::new("access_per_action").await else {
        return;
    };
    let journal = Journal::new();
    sqlx::query(
        "INSERT INTO integration_access (integration, action, access, saved_by)
         VALUES ('sonarr', '*', 'act', 'user:owner@example.com')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let mut allow = Allowlist::with_metadata_providers();
    for (id, base, kind) in [
        ("radarr", RADARR, ArrKind::Radarr),
        ("sonarr", SONARR, ArrKind::Sonarr),
    ] {
        allow
            .allow_integration(id, base, singularr::engines::arr::calls(kind))
            .unwrap();
    }
    let out = Outbound::with_transport(allow, Recorded::new());
    let st = state_over(
        &t.pool,
        journal.clone(),
        &[("RADARR_API_KEY", "a-key"), ("SONARR_API_KEY", "a-key")],
        &out,
    );
    st.engines.access.load(&t.pool).await.unwrap();
    let sonarr = st.engines.access.of("sonarr");
    assert_eq!(
        sonarr.acting,
        [
            "search",
            "grab",
            "import",
            "remove",
            "import-file",
            "pause-search"
        ]
    );
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT action, access FROM integration_access WHERE integration = 'sonarr' ORDER BY action",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 6, "{rows:?}");
    assert!(
        rows.iter()
            .all(|(action, access)| action != "*" && access == "act")
    );

    // Radarr through the route: grab acts, remove stays read.
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let (status, _, body) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/radarr",
        &session,
        Some(r#"{"actions": {"grab": "act", "remove": "read"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        kinds(&t.pool, before).await,
        vec!["integration_access_changed"],
        "remove was read already"
    );
    let release = format!("{RADARR}/api/v3/release");
    let grab = out
        .check(
            Method::Post,
            &release,
            &Sent::Json(r#"{"guid": "g", "indexerId": 1}"#.into()),
        )
        .unwrap();
    assert_eq!(grab.class, Class::Act("grab"));
    let remove = format!("{RADARR}/api/v3/queue/5?removeFromClient=true&blocklist=false");
    assert!(matches!(
        out.check(Method::Delete, &remove, &Sent::None),
        Err(OutboundError::NotAllowed { .. })
    ));
    let actions = body["actions"].as_array().unwrap().clone();
    let of = |id: &str| {
        actions
            .iter()
            .find(|a| a["id"] == id)
            .map(|a| a["access"].clone())
    };
    assert_eq!(
        (of("grab"), of("remove")),
        (Some("act".into()), Some("read".into()))
    );

    // The word of the whole integration: one event for each of the six that change.
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/radarr",
        &session,
        Some(r#"{"access": "act"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(kinds(&t.pool, before).await.len(), 6);
    assert!(out.check(Method::Delete, &remove, &Sent::None).is_ok());
    // An action the type does not have is refused.
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/radarr",
        &session,
        Some(r#"{"actions": {"scan": "act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    t.drop_db().await;
}

/// Consent: an `act` of the environment covers every action of its type. That includes an
/// action a later version adds. A start names each action it covers that the last start did not
/// record. The first start records the actions and names none. An access the owner saved covers
/// the actions it names alone. It is never named.
#[tokio::test]
async fn an_act_of_the_environment_names_the_actions_new_since_the_last_start() {
    let Some(t) = TestDb::new("access_declared").await else {
        return;
    };
    let out = outbound(Recorded::new());
    let st = state_over(
        &t.pool,
        Journal::new(),
        &[
            ("RADARR_API_KEY", "a-key"),
            ("RADARR_ACCESS", "act"),
            ("SONARR_API_KEY", "a-key"),
        ],
        &out,
    );
    let book = &st.engines.access;
    assert!(book.note_declared(&t.pool).await.unwrap().is_empty());
    assert!(
        book.note_declared(&t.pool).await.unwrap().is_empty(),
        "nothing is new"
    );
    let recorded: Vec<(String, String)> = sqlx::query_as(
        "SELECT integration, action FROM integration_actions ORDER BY integration, action",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    // Eleven for Radarr, six for Sonarr, two for qBittorrent and two for Seerr.
    for action in ["delete-file", "mark-failed", "manage-folders"] {
        assert!(recorded.contains(&("radarr".to_owned(), action.to_owned())));
        assert!(!book.allows("radarr", action));
    }
    // Covered like the others. Only the owner's own press uses it (the takeover guide).
    assert!(recorded.contains(&("radarr".to_owned(), "pause-search".to_owned())));
    assert!(book.allows("radarr", "pause-search"));
    assert!(recorded.contains(&("radarr".to_owned(), "import-edit".to_owned())));
    assert!(!book.allows("radarr", "import-edit"));
    assert!(recorded.contains(&("seerr".to_owned(), "request".to_owned())));
    assert!(recorded.contains(&("seerr".to_owned(), "pause-requests".to_owned())));
    assert_eq!(recorded.len(), 21, "{recorded:?}");

    // The last start knew three of Radarr's four actions and two of Sonarr's.
    sqlx::query(
        "DELETE FROM integration_actions
         WHERE (integration, action) IN (('radarr', 'remove'), ('sonarr', 'import'), ('sonarr', 'remove'))",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        book.note_declared(&t.pool).await.unwrap(),
        vec![
            "RADARR_ACCESS=act gives Radarr write access to an action the last start did not declare: Remove a download (`remove`)"
                .to_string()
        ],
        "Sonarr's access is nobody's act"
    );
    assert!(book.note_declared(&t.pool).await.unwrap().is_empty());
    t.drop_db().await;
}

/// What Singularr may do with an integration is that integration's own permission: `read` by
/// default, changed by the owner, fixed by the environment, enforced where every call leaves.
#[tokio::test]
async fn what_singularr_may_do_with_an_integration_is_its_own_permission() {
    let Some(t) = TestDb::new("access").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = outbound(recorded.clone());
    let services = [("BRIDGE_URL", BRIDGE), ("TDARR_URL", TDARR)];
    let st = state_over(&t.pool, journal.clone(), &services, &out);
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let stage = format!("{BRIDGE}/stage");
    let may_stage = |out: &Outbound| out.allowlist().check(Method::Post, &stage).is_ok();
    let integration = |ws: &serde_json::Value, id: &str| {
        ws["integrations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} is in the workspace record"))
    };
    // Each action with its own access.
    let send = json!([{"id": "send", "label": "Send a file to a flow", "access": "read"}]);
    let pause = json!({"id": "pause-search", "label": "Turn its own searching off and on", "access": "read"});
    let mut sonarr_actions = json!([
        {"id": "search", "label": "Search for releases", "access": "read"},
        {"id": "grab", "label": "Grab a release", "access": "read"},
        {"id": "import", "label": "Import a refused download", "access": "read"},
        {"id": "remove", "label": "Remove a download", "access": "read"},
        {"id": "import-file", "label": "Import a processed file", "access": "read"}
    ]);
    // Import rules need their own permission in addition to the regular edit.
    let mut manager = sonarr_actions.clone();
    manager.as_array_mut().unwrap().push(
        json!({"id": "edit", "label": "Change a movie's profile and folder", "access": "read"}),
    );
    manager.as_array_mut().unwrap().push(
        json!({"id":"import-edit", "label":"Edit movies from import rules (also requires movie editing)", "access":"read"}),
    );
    manager.as_array_mut().unwrap().extend([
        json!({"id":"delete-file","label":"Recycle a movie file from import rules","access":"read"}),
        json!({"id":"mark-failed","label":"Mark a movie grab as failed from import rules","access":"read"}),
        json!({"id":"manage-folders","label":"Add root folders and assign folders to missing movies","access":"read"}),
        pause.clone(),
    ]);
    sonarr_actions.as_array_mut().unwrap().push(pause);

    // All integrations, including the request site, start read-only.
    let ws = get_ok(&app, "/api/v1/workspace").await;
    assert_eq!(
        (&ws["mode"], &ws["acting"]),
        (&json!("observe"), &json!([]))
    );
    let bridge = integration(&ws, "bridge");
    assert_eq!(
        (
            &bridge["access"],
            &bridge["accessSource"],
            &bridge["actions"]
        ),
        (&json!("read"), &json!("default"), &send)
    );
    let worker = integration(&ws, "tdarr");
    assert_eq!(
        (
            &worker["access"],
            &worker["accessSource"],
            &worker["actions"]
        ),
        (
            &json!("read"),
            &json!("default"),
            &json!([
                {"id": "limits", "label": "Change worker limits", "access": "read"},
                {"id": "pause", "label": "Pause and resume nodes", "access": "read"},
                {"id": "cancel", "label": "Cancel a worker's file", "access": "read"},
                {"id": "requeue", "label": "Requeue a file", "access": "read"},
                {"id": "scan", "label": "Scan a library", "access": "read"},
                {"id": "watch", "label": "Switch folder watching", "access": "read"},
                {"id": "flow", "label": "Assign a flow to a library", "access": "read"},
                {"id": "flow-write", "label": "Write Singularr's flows", "access": "read"},
                {"id": "library-write", "label": "Write Singularr's libraries", "access": "read"},
                {"id": "flow-remove", "label": "Remove Singularr's flows", "access": "read"},
                {"id": "library-remove", "label": "Remove Singularr's libraries", "access": "read"},
                {"id": "enqueue", "label": "Queue files in Singularr's libraries", "access": "read"},
                {"id": "record-remove", "label": "Clear file records in Singularr's libraries", "access": "read"}
            ])
        )
    );
    let radarr = integration(&ws, "radarr");
    assert_eq!(
        (&radarr["access"], &radarr["actions"]),
        (&json!("read"), &manager)
    );
    assert!(
        !may_stage(&out),
        "the act is refused while the access is read"
    );
    let listed = get_ok(&app, "/api/v1/integrations").await;
    for panel in listed["integrations"].as_array().unwrap() {
        assert_eq!(panel["access"], "read", "{panel}");
        assert_eq!(panel["accessSource"], "default", "{panel}");
        assert_eq!(
            panel["actions"],
            if panel["id"] == "bridge" {
                send.clone()
            } else if panel["id"] == "tdarr" {
                worker["actions"].clone()
            } else if panel["id"] == "radarr" {
                manager.clone()
            } else if panel["id"] == "sonarr" {
                sonarr_actions.clone()
            } else if panel["id"] == "seerr" {
                json!([{"id":"request","label":"Submit a movie or whole seasons for the requester","access":"read"},
                    {"id":"pause-requests","label":"Turn asking there off and on","access":"read"}])
            } else if panel["id"] == "qbittorrent" {
                json!([
                    {"id": "grab", "label": "Add a release", "access": "read"},
                    {"id": "remove-download", "label": "Remove a finished or failed download with its files", "access": "read"}
                ])
            } else {
                json!([])
            },
            "{panel}"
        );
    }
    let field = |record: &serde_json::Value, key: &str| {
        record["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == key)
            .cloned()
    };
    let one = get_ok(&app, "/api/v1/integrations/bridge").await;
    assert_eq!(
        (&one["access"], &one["accessSource"]),
        (&json!("read"), &json!("default"))
    );
    let access = field(&one, "integrations.bridge.access").expect("the bridge has an access field");
    assert_eq!(
        (
            &access["value"],
            &access["default"],
            &access["source"],
            &access["editable"],
            &access["restart"],
            &access["part"],
            &access["type"]
        ),
        (
            &json!("read"),
            &json!("read"),
            &json!("default"),
            &json!(true),
            &json!(false),
            &json!("access"),
            &json!("select")
        )
    );
    assert_eq!(
        access["options"],
        json!([{"value": "read", "label": "Read-only"}, {"value": "act", "label": "Write access"}])
    );
    // Request sites and managers both list action permissions.
    let one = get_ok(&app, "/api/v1/integrations/seerr").await;
    assert!(field(&one, "integrations.seerr.access").is_some());
    let one = get_ok(&app, "/api/v1/integrations/radarr").await;
    assert!(field(&one, "integrations.radarr.access").is_some());

    // A key granted every area but `settings` does not change it.
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let admin = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "admin".into(),
            grants: all_but(&[Area::Settings]),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", admin.secret);
    let act = r#"{"access": "act"}"#;
    let (status, _, refused) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &[("authorization", bearer.as_str())],
        Some(act),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "singularr.forbidden");
    let (status, _, _) = call(&app, "PATCH", "/api/v1/integrations/bridge", &[], Some(act)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // What cannot be asked for: an integration that is not there, a type without an action
    // (a metadata provider), a word that is neither, a field that is not
    // `access`.
    for (path, body, expected) in [
        ("/api/v1/integrations/nothing", act, StatusCode::NOT_FOUND),
        ("/api/v1/integrations/tmdb", act, StatusCode::BAD_REQUEST),
        (
            "/api/v1/integrations/bridge",
            r#"{"access": "write"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/integrations/bridge",
            r#"{"access": "act", "name": "Bridge"}"#,
            StatusCode::BAD_REQUEST,
        ),
        ("/api/v1/integrations/bridge", "{}", StatusCode::BAD_REQUEST),
    ] {
        let (status, content_type, problem) = call(&app, "PATCH", path, &session, Some(body)).await;
        assert_eq!(status, expected, "{path} {body}: {problem}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{path}"
        );
    }
    let (status, _, limited) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/seerr",
        &session,
        Some(act),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{limited}");
    assert!(!st.engines.access.allows("seerr", "request"));
    assert!(!may_stage(&out) && st.engines.access.acting().is_empty());
    let events = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            kinds(&pool, 0)
                .await
                .into_iter()
                .filter(|k| k == "integration_access_changed")
                .count()
        }
    };
    assert_eq!(events(&t.pool).await, 0, "nothing was changed so far");

    // The owner allows acting on the bridge: it is in force at once, without a restart.
    let (status, _, allowed) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(act),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{allowed}");
    assert_eq!(
        (&allowed["id"], &allowed["access"], &allowed["accessSource"]),
        (&json!("bridge"), &json!("act"), &json!("saved"))
    );
    assert_eq!(
        allowed["actions"],
        json!([{"id": "send", "label": "Send a file to a flow", "access": "act"}])
    );
    assert_eq!(allowed["writes"], json!(["Send a file to a flow"]));
    let access = field(&allowed, "integrations.bridge.access").unwrap();
    assert_eq!(
        (&access["value"], &access["source"], &access["editable"]),
        (&json!("act"), &json!("saved"), &json!(true))
    );
    assert!(may_stage(&out), "the act passes with the next call");
    // Acting never turns a host into a free one, and one integration's access is its own.
    for (method, url) in [
        (Method::Post, format!("{BRIDGE}/strip-subs")),
        (Method::Delete, stage.clone()),
        (Method::Post, format!("{TDARR}/stage")),
        (Method::Post, format!("{RADARR}/api/v3/command")),
    ] {
        assert!(
            out.allowlist().check(method, &url).is_err(),
            "{} {url}",
            method.as_str()
        );
    }
    let ws = get_ok(&app, "/api/v1/workspace").await;
    assert_eq!(
        (&ws["mode"], &ws["acting"]),
        (&json!("act"), &json!([{"id": "bridge", "name": "Bridge"}]))
    );
    assert_eq!(integration(&ws, "bridge")["access"], "act");
    assert_eq!(integration(&ws, "tdarr")["access"], "read");
    assert_eq!(get_ok(&app, "/api/v1/system").await["mode"], "act");
    // The journal has the change, in the owner's name, about the integration.
    let page = get_ok(&app, "/api/v1/journal?kind=integration.access").await;
    let changes = page["events"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{page}");
    assert_eq!(
        (
            &changes[0]["kind"],
            &changes[0]["code"],
            &changes[0]["summary"]
        ),
        (
            &json!("integration.access"),
            &json!("integration_access_changed"),
            &json!("Send a file to a flow: access changed to write")
        )
    );
    assert_eq!(
        changes[0]["actor"],
        json!({"kind": "user", "id": "owner@example.com", "name": "owner@example.com"})
    );
    assert_eq!(
        changes[0]["subject"],
        json!({"type": "integration", "id": "bridge", "label": "Bridge"})
    );
    assert_eq!(
        changes[0]["body"],
        json!({
            "integration": "bridge",
            "name": "Bridge",
            "action": "send",
            "label": "Send a file to a flow",
            "from": "read",
            "to": "act"
        })
    );
    // Asked for what is in force already, nothing is written.
    let (status, _, same) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(act),
    )
    .await;
    assert_eq!((status, &same["access"]), (StatusCode::OK, &json!("act")));
    assert_eq!(events(&t.pool).await, 1);

    // Taken back, the act is refused again with the next call.
    let (status, _, back) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(r#"{"access": "read"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{back}");
    assert_eq!(
        (&back["access"], &back["accessSource"]),
        (&json!("read"), &json!("saved"))
    );
    assert!(!may_stage(&out));
    let ws = get_ok(&app, "/api/v1/workspace").await;
    assert_eq!(
        (&ws["mode"], &ws["acting"]),
        (&json!("observe"), &json!([]))
    );
    let page = get_ok(&app, "/api/v1/journal?kind=integration.access").await;
    assert_eq!(page["events"].as_array().unwrap().len(), 2);
    assert_eq!(
        page["events"][0]["summary"],
        "Send a file to a flow: access changed to read-only"
    );

    // What was saved is in force again after a restart, once it is read from the database.
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(act),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let restarted = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &services, &restarted);
    assert!(!may_stage(&restarted), "nothing saved is known yet");
    assert_eq!(st.engines.access.load(&t.pool).await.unwrap(), 1);
    assert!(may_stage(&restarted));
    let saved = st.engines.access.of("bridge");
    assert_eq!(
        (saved.access.as_str(), saved.source, saved.editable()),
        ("act", "saved", true)
    );
    assert_eq!(st.engines.access.mode(), "act");

    // The environment fixes it: it wins over what was saved, and the owner cannot change it
    // here. The refusal names the variable.
    let pinned = outbound(recorded.clone());
    let st = state_over(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE), ("BRIDGE_ACCESS", "read")],
        &pinned,
    );
    st.engines.access.load(&t.pool).await.unwrap();
    assert!(!may_stage(&pinned), "the saved `act` does not win");
    let app = routes::router(st.clone());
    let one = get_ok(&app, "/api/v1/integrations/bridge").await;
    assert_eq!(
        (&one["access"], &one["accessSource"]),
        (&json!("read"), &json!("environment"))
    );
    let access = field(&one, "integrations.bridge.access").unwrap();
    assert_eq!(
        (&access["source"], &access["env"], &access["editable"]),
        (
            &json!("environment"),
            &json!("BRIDGE_ACCESS"),
            &json!(false)
        )
    );
    let (status, content_type, fixed) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(act),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{fixed}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(fixed["code"], "singularr.conflict");
    assert_eq!(
        fixed["detail"],
        "Access to Bridge is set by BRIDGE_ACCESS in the environment."
    );
    assert!(!may_stage(&pinned));
    assert_eq!(get_ok(&app, "/api/v1/workspace").await["mode"], "observe");
    // It can fix acting too, with nothing saved for it.
    let pinned = outbound(recorded.clone());
    let st = state_over(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE), ("BRIDGE_ACCESS", "act")],
        &pinned,
    );
    assert!(may_stage(&pinned));
    let app = routes::router(st.clone());
    let ws = get_ok(&app, "/api/v1/workspace").await;
    assert_eq!(ws["mode"], "act");
    assert_eq!(integration(&ws, "bridge")["accessSource"], "environment");
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(r#"{"access": "read"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(may_stage(&pinned));
    assert_eq!(events(&t.pool).await, 3, "a refused change is no event");

    // A permission does not outlive the listing it was given to: an integration the
    // configuration no longer lists loses what was saved for it.
    let without = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("TDARR_URL", TDARR),
    ]))
    .unwrap();
    let report = singularr::api::state::prune_unconfigured(&t.pool, &journal, &without)
        .await
        .unwrap();
    assert_eq!(report.access, 1, "{report:?}");
    let again = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &services, &again);
    assert_eq!(st.engines.access.load(&t.pool).await.unwrap(), 0);
    assert_eq!(st.engines.access.of("bridge").source, "default");
    assert!(!may_stage(&again));
    // No call left for a service in all of this.
    assert!(recorded.seen.lock().unwrap().is_empty());
    t.drop_db().await;
}

/// Existing grants must not give a newly installed connector permission
/// to submit requests, change import policy, recycle or fail a grab.
#[tokio::test]
async fn requests_and_import_actions_need_individual_grants() {
    use singularr::core::outbound::{Access, Grant};
    use singularr::engines::access::{AccessBook, Action, Fixed, Listed};
    let Some(t) = TestDb::new("explicit_actions").await else {
        return;
    };
    const NAMED: [&str; 4] = ["request", "import-edit", "delete-file", "mark-failed"];
    const ACTIONS: &[Action] = &[
        Action {
            id: "edit",
            label: "Existing edit",
        },
        Action {
            id: "request",
            label: "Request",
        },
        Action {
            id: "import-edit",
            label: "Edit on import",
        },
        Action {
            id: "delete-file",
            label: "Recycle",
        },
        Action {
            id: "mark-failed",
            label: "Mark failed",
        },
    ];
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration(
            "radarr",
            RADARR,
            singularr::engines::arr::calls(ArrKind::Radarr),
        )
        .unwrap();
    let switch = allow.switch("radarr").unwrap();
    let make = |fixed: Option<Grant>| {
        AccessBook::new(
            vec![Listed {
                id: "radarr".into(),
                name: "Cinema".into(),
                actions: ACTIONS,
                fixed: fixed.map(|grant| Fixed {
                    grant,
                    env: Some("RADARR_ACCESS".into()),
                    file: None,
                }),
            }],
            &allow,
        )
    };
    switch.set(Access::Act);
    assert!(switch.allows("edit"));
    for a in NAMED {
        assert!(!switch.allows(a), "{a}");
        assert_eq!(Grant::Act.of(a), Access::Read);
    }
    let fixed = make(Some(Grant::Act));
    assert_eq!(fixed.of("radarr").acting, ["edit"]);
    sqlx::query("INSERT INTO integration_actions (integration,action) VALUES ('radarr','edit')")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(fixed.note_declared(&t.pool).await.unwrap().is_empty());
    for a in NAMED {
        let explicit = make(Some(Grant::Actions(vec![a.to_string()])));
        assert_eq!(explicit.of("radarr").acting, [a]);
        assert!(switch.allows(a));
        assert!(!switch.allows("edit"));
    }
    let journal = Journal::new();
    let actor = "user:owner@example.com";
    // A site that only submits requests has nothing eligible for a blanket grant.
    let site = AccessBook::new(
        vec![Listed {
            id: "radarr".into(),
            name: "Site".into(),
            actions: &ACTIONS[1..2],
            fixed: None,
        }],
        &allow,
    );
    let change = site
        .set(&t.pool, &journal, actor, "radarr", Access::Act)
        .await
        .unwrap();
    assert!(!change.changed);
    assert_eq!((change.from, change.to), (Access::Read, Access::Read));
    assert!(!switch.allows("request"));
    // With only named actions a wildcard must be consumed even when it
    // expands to no rows. A later ordinary action must stay disabled.
    for load_first in [true, false] {
        sqlx::query("INSERT INTO integration_access (integration,action,access,saved_by) VALUES ('radarr','*','act',$1)")
            .bind(actor).execute(&t.pool).await.unwrap();
        if load_first {
            site.load(&t.pool).await.unwrap();
        } else {
            site.set(&t.pool, &journal, actor, "radarr", Access::Read)
                .await
                .unwrap();
        }
        let star: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM integration_access WHERE integration='radarr' AND action='*')",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap();
        assert!(!star);
        let mixed = make(None);
        mixed.load(&t.pool).await.unwrap();
        assert!(mixed.of("radarr").acting.is_empty());
        assert!(!switch.allows("edit"));
    }
    for load_first in [true, false] {
        sqlx::query("DELETE FROM integration_access WHERE integration='radarr'")
            .execute(&t.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO integration_access (integration,action,access,saved_by) VALUES ('radarr','*','act',$1)")
            .bind(actor).execute(&t.pool).await.unwrap();
        let book = make(None);
        if load_first {
            book.load(&t.pool).await.unwrap();
        }
        book.set(&t.pool, &journal, actor, "radarr", Access::Act)
            .await
            .unwrap();
        assert_eq!(book.of("radarr").acting, ["edit"]);
        for a in NAMED {
            assert!(!switch.allows(a));
            book.set_actions(
                &t.pool,
                &journal,
                actor,
                "radarr",
                &[(a.to_owned(), Access::Act)],
            )
            .await
            .unwrap();
            book.set(&t.pool, &journal, actor, "radarr", Access::Act)
                .await
                .unwrap();
            assert!(switch.allows(a));
            let again = make(None);
            again.load(&t.pool).await.unwrap();
            assert_eq!(again.of("radarr").acting, ["edit", a]);
            assert!(switch.allows(a));
            again
                .set(&t.pool, &journal, actor, "radarr", Access::Read)
                .await
                .unwrap();
            assert_eq!(switch.get(), Access::Read);
            book.set(&t.pool, &journal, actor, "radarr", Access::Act)
                .await
                .unwrap();
            assert_eq!(book.of("radarr").acting, ["edit"]);
        }
    }
    t.drop_db().await;
}

#[tokio::test]
async fn a_settings_key_cannot_enable_request_or_import_actions() {
    let Some(t) = TestDb::new("named_owner").await else {
        return;
    };
    let state = state_on(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
        Recorded::new(),
    );
    let (settings, _) = granted(&state, "settings", vec![Grant::whole(Area::Settings)]).await;
    let key = &[("authorization", settings.as_str())];
    let app = routes::router(state.clone());
    for action in [
        "request",
        "import-edit",
        "delete-file",
        "mark-failed",
        "manage-folders",
    ] {
        let body = serde_json::json!({"actions":{(action):"act","edit":"act"}}).to_string();
        let (status, _, problem) = call(
            &app,
            "PATCH",
            "/api/v1/integrations/radarr",
            key,
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert!(!state.engines.access.allows("radarr", "edit"));
    }
    let (status, _, result) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/radarr",
        key,
        Some(r#"{"actions":{"edit":"act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(state.engines.access.allows("radarr", "edit"));
    assert!(!state.engines.access.allows("radarr", "import-edit"));
    let owner = &[("x-auth-request-email", "owner@example.com")];
    for (value, acting) in [("act", true), ("read", false)] {
        let body = serde_json::json!({"actions":{"import-edit":value,"delete-file":value,"mark-failed":value,"manage-folders":value}}).to_string();
        let (status, _, result) = call(
            &app,
            "PATCH",
            "/api/v1/integrations/radarr",
            owner,
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        for action in [
            "import-edit",
            "delete-file",
            "mark-failed",
            "manage-folders",
        ] {
            assert_eq!(state.engines.access.allows("radarr", action), acting);
            assert!(!state.engines.access.allows("sonarr", action));
        }
        assert!(state.engines.access.allows("radarr", "edit"));
        assert!(!state.engines.access.allows("sonarr", "import-edit"));
    }
    t.drop_db().await;
}

#[tokio::test]
async fn only_the_owner_can_grant_the_site_permission_to_request() {
    use singularr::core::outbound::Body;
    let Some(t) = TestDb::new("request_access").await else {
        return;
    };
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration("seerr", SEERR, singularr::engines::seerr::calls())
        .unwrap();
    let transport = Recorded::new();
    let out = Outbound::with_transport(allow, transport.clone());
    let state = state_over(
        &t.pool,
        Journal::new(),
        &[("SEERR_API_KEY", "test-key")],
        &out,
    );
    let (settings, _) = granted(&state, "settings", vec![Grant::whole(Area::Settings)]).await;
    let key = &[("authorization", settings.as_str())];
    let owner = &[("x-auth-request-email", "owner@example.com")];
    let app = routes::router(state.clone());
    let body = Body::Json(
        serde_json::json!({"mediaType":"movie","mediaId":42,"userId":11,"is4k":false}).to_string(),
    );
    let url = format!("{SEERR}/api/v1/request");
    let passes = || {
        out.allowlist()
            .check_call(Method::Post, &url, &body)
            .is_ok()
    };
    let specific = r#"{"actions":{"request":"act"}}"#;
    assert!(!passes());
    for (actor, patch, status, enabled) in [
        (owner, r#"{"access":"act"}"#, StatusCode::OK, false),
        (key, specific, StatusCode::FORBIDDEN, false),
        (owner, specific, StatusCode::OK, true),
        (key, r#"{"access":"read"}"#, StatusCode::OK, false),
        (key, r#"{"access":"act"}"#, StatusCode::OK, false),
    ] {
        let (actual, _, result) = call(
            &app,
            "PATCH",
            "/api/v1/integrations/seerr",
            actor,
            Some(patch),
        )
        .await;
        assert_eq!(actual, status, "{result}");
        assert_eq!(state.engines.access.allows("seerr", "request"), enabled);
        assert_eq!(passes(), enabled);
    }
    assert!(transport.seen.lock().unwrap().is_empty());
    t.drop_db().await;
}

#[tokio::test]
async fn successful_manager_sync_withholds_an_echoed_key_from_status() {
    let Some(t) = TestDb::new("status_echo").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(&recorded, RADARR, "[]", "[]");
    recorded.answer_once(
        Method::Get,
        "/system/status",
        200,
        r#"{"appName":"Radarr","version":"5.test-key.0"}"#,
        &[],
    );
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &outbound(recorded),
    )));
    let set = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let inputs = deps(
        &t.pool,
        &journal,
        set.clone(),
        &Arc::new(ActivePolicy::builtin()),
    );
    let (pass, _) = titles_pass(&inputs, &engine, true).await.unwrap();
    assert!(pass.version.is_none());
    set.report(&t.pool, &journal, "radarr", "titles", Ok(pass))
        .await
        .unwrap();
    let state = statuses(&t.pool, &set).await.unwrap();
    assert!(state[0].ok && state[0].version.is_none());
    t.drop_db().await;
}

#[tokio::test]
async fn manager_folders_reject_keys_and_stale_confirmations() {
    let Some(t) = TestDb::new("manager_folders").await else {
        return;
    };
    let recorded = Recorded::new();
    let state = state_on(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
        recorded.clone(),
    );
    let (settings, _) = granted(&state, "settings", vec![Grant::whole(Area::Settings)]).await;
    let key = &[("authorization", settings.as_str())];
    let owner = &[("x-auth-request-email", "owner@example.com")];
    let app = routes::router(state);
    let browse = "/api/v1/manager-folders/radarr/browse";
    let save = "/api/v1/manager-folders/radarr/save";
    assert_eq!(
        call(&app, "POST", browse, key, Some("{}")).await.0,
        StatusCode::FORBIDDEN
    );
    recorded.answer(Method::Get, "/rootfolder", 200, "[]");
    let (status, _, view) = call(&app, "POST", browse, owner, Some("{}")).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["canRegister"], false);
    let body = serde_json::json!({"revision":view["revision"],"path":"/movies","confirm":true})
        .to_string();
    assert_eq!(
        call(&app, "POST", save, owner, Some(&body)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "PATCH",
            "/api/v1/integrations/radarr",
            owner,
            Some(r#"{"actions":{"manage-folders":"act"}}"#)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "POST", save, key, Some(&body)).await.0,
        StatusCode::FORBIDDEN
    );
    recorded.answer(
        Method::Get,
        "/rootfolder",
        200,
        r#"[{"path":"/other","accessible":true}]"#,
    );
    assert_eq!(
        call(&app, "POST", save, owner, Some(&body)).await.0,
        StatusCode::CONFLICT
    );
    assert!(
        recorded
            .sent
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.method == Method::Get)
    );
    t.drop_db().await;
}
