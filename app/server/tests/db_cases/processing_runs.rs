//! Processing runs: read, kept, linked to their titles and shown; the retries' principal.
use super::*;

/// The ids of the runs a filter asks for, newest first, and how many there are in all.
async fn runs_where(pool: &PgPool, filter: RunFilter, busy: &[&str]) -> (Vec<String>, i64) {
    let moment = Moment {
        busy_paths: busy.iter().map(|p| p.to_string()).collect(),
        stuck_before: chrono::Utc::now() - chrono::Duration::hours(6),
    };
    let (runs, total) = processing_store::list(pool, &filter, &moment, 50, 0)
        .await
        .unwrap();
    (runs.into_iter().map(|r| r.job_id).collect(), total)
}

#[tokio::test]
async fn processing_runs_are_read_kept_linked_and_shown() {
    let Some(t) = TestDb::new("processing").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let damsel = title_with_tmdb(&t.pool, 763215).await;
    let kingdom = title_with_tmdb(&t.pool, 1495).await;
    let avatar = title_with_tvdb(&t.pool, 385925).await;

    // The two services answer as they were recorded.
    let ledger = fixture("bridge_history.json");
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/health"),
        200,
        &fixture("bridge_health.json"),
    );
    recorded.answer(Method::Get, &format!("{BRIDGE}/history.json"), 200, &ledger);
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/status"),
        200,
        &fixture("tdarr_status.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &fixture("tdarr_nodes_idle.json"),
    );
    // The worker's own records, which it takes questions about with POST: its libraries, its
    // flows and its totals as they were saved. It has no record of a file it is asked for (an
    // empty body), until one is recorded further down.
    let records = format!("{TDARR}/api/v2/cruddb");
    for (collection, file) in [
        ("LibrarySettingsJSONDB", "tdarr_libraries.json"),
        ("FlowsJSONDB", "tdarr_flows.json"),
        ("StatisticsJSONDB", "tdarr_statistics.json"),
    ] {
        recorded.answer_body(Method::Post, &records, collection, 200, &fixture(file));
    }
    recorded.answer_body(Method::Post, &records, "FileJSONDB", 200, "");
    // Its queue, as it answered when nothing waited.
    recorded.answer_body(
        Method::Post,
        &format!("{TDARR}/api/v2/client/status-tables"),
        "table1",
        200,
        &fixture("tdarr_table_queue_empty.json"),
    );
    let st = state_on(
        &t.pool,
        journal.clone(),
        &[
            ("BRIDGE_URL", BRIDGE),
            ("TDARR_URL", TDARR),
            ("RADARR_API_KEY", "test-key"),
            ("SONARR_API_KEY", "test-key"),
            ("SINGULARR_TMDB_TOKEN", "test-token"),
        ],
        recorded.clone(),
    );
    let bridge = st.engines.processor("bridge").unwrap().clone();
    let worker = st.engines.processor("tdarr").unwrap().clone();

    // The first pass of a process reads the whole ledger: every job becomes a run, linked to
    // the title whose folder its file lies in. The clock of the passes is the test's.
    let mut reader = processing::Reader::new(bridge.clone());
    let start = std::time::Instant::now();
    let minute = Duration::from_secs(60);
    let first = reader.pass(&t.pool, start).await.unwrap();
    assert_eq!(
        first.report,
        processing::PassReport {
            read: processing::Read::Whole,
            listed: 12,
            older: 0,
            rest: processing::Rest::Nothing,
            followed: 0,
            added: 12,
            updated: 0,
            linked: 3,
            open: 2
        }
    );
    assert_eq!(first.detail, "12 runs");
    assert_eq!(
        first.ok.counts,
        serde_json::json!({"runs": 12, "runs_open": 2})
    );
    assert_eq!(first.ok.version, None);
    st.engines
        .report(&t.pool, &journal, "bridge", processing::PASS, Ok(first.ok))
        .await
        .unwrap();
    let run = |job: &'static str| {
        let pool = t.pool.clone();
        async move {
            processing_store::one(&pool, &format!("bridge:{job}"))
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{job} is stored"))
        }
    };
    let imported = run("20261122T121501Z-52c0381d").await;
    assert_eq!(
        (imported.title_id, imported.season, imported.episode),
        (Some(damsel), None, None)
    );
    assert_eq!(imported.state, "imported");
    assert_eq!(
        (
            imported.source_size,
            imported.result_size,
            imported.manager_file_id
        ),
        (Some(6_101_211_908), Some(4_618_100_950), Some(18475))
    );
    assert_eq!(imported.replaced.len(), 1);
    assert_eq!(imported.events.len(), 4);
    let episode = run("20261123T145500Z-57ec91da").await;
    assert_eq!(
        (episode.title_id, episode.season, episode.episode),
        (Some(avatar), Some(1), Some(1))
    );
    // A run whose file lies in no folder the catalog knows (its title moved since) is linked
    // by the TMDB id in its folder's name.
    let staged = run("20261115T001015Z-cb34e7ec").await;
    assert!(
        !staged
            .source_path
            .as_deref()
            .unwrap()
            .starts_with(KINGDOM_FOLDER)
    );
    assert_eq!(
        (staged.title_id, staged.state.as_str(), staged.finished_at),
        (Some(kingdom), "staged", None)
    );
    let queue = staged.queue_path.clone().unwrap();
    // A file in a folder no title has stays unlinked, with the episode its name reads as.
    let unlinked = run("20261123T134700Z-6b66bd7b").await;
    assert_eq!(
        (unlinked.title_id, unlinked.season, unlinked.episode),
        (None, Some(1), Some(7))
    );
    let raw = processing_store::raw(&t.pool, &imported.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(raw["promoted"]["arr_file_id"], 18475);
    assert_eq!(raw["source"]["sample"].as_str().map(str::len), Some(64));

    // An ordinary pass asks for the newest jobs alone, and one that finds nothing new writes
    // nothing.
    let read = |p: &processing::Passed| {
        (
            p.report.read,
            p.report.listed,
            p.report.added,
            p.report.updated,
        )
    };
    let again = reader.pass(&t.pool, start + minute).await.unwrap();
    assert_eq!(read(&again), (processing::Read::Newest, 12, 0, 0));
    assert_eq!(again.detail, "12 newest runs");
    assert_eq!(run("20261122T121501Z-52c0381d").await, imported);

    // The service changes an older job. It lists its jobs newest first by when they started,
    // so that job is not among the newest (five here, as if the ledger were long).
    let mut moved: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    {
        let job = &mut moved["jobs"][6];
        assert_eq!(job["id"], "20261115T001015Z-cb34e7ec");
        job["state"] = serde_json::json!("output_staged");
        job["updated"] = serde_json::json!("2026-11-23T16:10:00Z");
        job["staged_output"] = serde_json::json!("/media/processing/staging/movies/k.mkv");
        job["events"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "ts": "2026-11-23T16:10:00Z", "event": "output_staged", "state": "output_staged",
                "actor": "radarr-finalizer"
            }));
    }
    // The answer recorded last for an address is the one given, and the longest recorded part
    // of an address wins: the whole ledger, and what the short read is answered with.
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json"),
        200,
        &moved.to_string(),
    );
    let newest = |jobs: usize| {
        let mut slice = moved.clone();
        slice["jobs"].as_array_mut().unwrap().truncate(jobs);
        slice.to_string()
    };
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json?limit=60"),
        200,
        &newest(5),
    );
    // An ordinary pass does not see the change, and counts what the table holds.
    let unseen = reader.pass(&t.pool, start + 2 * minute).await.unwrap();
    assert_eq!(read(&unseen), (processing::Read::Newest, 5, 0, 0));
    assert_eq!(unseen.detail, "5 newest runs");
    assert_eq!(
        unseen.ok.counts,
        serde_json::json!({"runs": 12, "runs_open": 2})
    );
    assert_eq!(run("20261115T001015Z-cb34e7ec").await.state, "staged");
    // The whole read sees it. It is made again when the last one is as old as it stands.
    let late = start + processing::WHOLE_READ_EVERY;
    assert_eq!(
        reader.read_at(late - Duration::from_secs(1)),
        processing::Read::Newest
    );
    let changed = reader.pass(&t.pool, late).await.unwrap();
    assert_eq!(read(&changed), (processing::Read::Whole, 12, 0, 1));
    assert_eq!(changed.report.open, 2);
    let verifying = run("20261115T001015Z-cb34e7ec").await;
    assert_eq!(verifying.state, "verifying");
    assert_eq!(
        verifying.output_path.as_deref(),
        Some("/media/processing/staging/movies/k.mkv")
    );
    assert_eq!(verifying.events.len(), 2);
    assert_eq!(verifying.first_seen_at, staged.first_seen_at);
    // A job the service no longer lists stays: the table is the history.
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json?limit=60"),
        200,
        &newest(2),
    );
    let fewer = reader.pass(&t.pool, late + minute).await.unwrap();
    assert_eq!(read(&fewer), (processing::Read::Newest, 2, 0, 0));
    assert_eq!(processing_store::counts(&t.pool).await.unwrap().total, 12);
    // The ledger as it was recorded again, for everything below.
    for part in ["", "?limit=60"] {
        recorded.answer(
            Method::Get,
            &format!("{BRIDGE}/history.json{part}"),
            200,
            &ledger,
        );
    }
    let back = reader.pass(&t.pool, late + 2 * minute).await.unwrap();
    assert_eq!(read(&back), (processing::Read::Newest, 12, 0, 1));
    assert_eq!(run("20261115T001015Z-cb34e7ec").await.state, "staged");

    // The worker has no history to read: its pass says how it is, and reads its own records
    // for the pages: its libraries and flows with the whole read, its totals with every pass.
    assert!(worker.setup().is_none() && worker.totals().is_none());
    let before_nodes = chrono::Utc::now();
    let idle = processing::pass(&t.pool, &worker, processing::Read::Whole)
        .await
        .unwrap();
    let after_nodes = chrono::Utc::now();
    let observed: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(idle.ok.counts["nodes_observed_at"].clone()).unwrap();
    assert!((before_nodes..=after_nodes).contains(&observed));
    assert_eq!(read(&idle), (processing::Read::Whole, 0, 0, 0));
    assert_eq!(idle.detail, "1 node, 0 busy");
    assert_eq!(idle.unread, None);
    let setup = worker
        .setup()
        .expect("the whole read kept its configuration");
    assert_eq!((setup.libraries.len(), setup.flows.len()), (7, 4));
    assert_eq!(worker.totals().map(|t| t.files), Some(15));
    // Records it does not give leave the worker up: the pass says what it could not read,
    // keeps what it knew, and its whole read does not stand.
    recorded.answer_body(Method::Post, &records, "FlowsJSONDB", 503, "");
    let mut worker_reader = processing::Reader::new(worker.clone());
    let partial = worker_reader.pass(&t.pool, start).await.unwrap();
    assert!(
        partial
            .detail
            .starts_with("1 node, 0 busy; Libraries and flows not read: "),
        "{}",
        partial.detail
    );
    assert!(partial.unread.as_deref().is_some_and(|u| u.contains("503")));
    assert_eq!(worker.setup().map(|s| s.flows.len()), Some(4));
    assert_eq!(
        worker_reader.read_at(start + minute),
        processing::Read::Whole,
        "a whole read that left something unread is made again"
    );
    recorded.answer_body(
        Method::Post,
        &records,
        "FlowsJSONDB",
        200,
        &fixture("tdarr_flows.json"),
    );
    let whole = worker_reader.pass(&t.pool, start + minute).await.unwrap();
    assert_eq!(whole.unread, None);
    assert_eq!(
        worker_reader.read_at(start + 2 * minute),
        processing::Read::Newest
    );
    // An ordinary pass asks for the totals and the queue alone.
    let asked_before = recorded.calls_sent().len();
    worker_reader
        .pass(&t.pool, start + 2 * minute)
        .await
        .unwrap();
    let posts: Vec<String> = recorded.calls_sent()[asked_before..]
        .iter()
        .filter(|c| c.method == Method::Post)
        .map(|c| match &c.body {
            Sent::Json(text) => text.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert!(posts[0].contains("StatisticsJSONDB") && posts[0].contains("getAll"));
    assert!(posts[1].contains("table1"), "{posts:?}");
    assert_eq!(idle.ok.version.as_deref(), Some("3.09.00"));
    assert_eq!(
        idle.ok.counts,
        serde_json::json!({"nodes": 1, "workers_busy": 0, "nodes_observed_at": observed})
    );
    st.engines
        .report(&t.pool, &journal, "tdarr", processing::PASS, Ok(idle.ok))
        .await
        .unwrap();
    // A service that does not answer fails its pass and nothing is lost. A whole read that
    // failed is made again by the next pass.
    recorded.answer(Method::Get, &format!("{BRIDGE}/health"), 503, "");
    let due = late + processing::WHOLE_READ_EVERY;
    let failed = reader.pass(&t.pool, due).await.unwrap_err();
    assert!(failed.contains("503"), "{failed}");
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/health"),
        200,
        &fixture("bridge_health.json"),
    );
    let retried = reader.pass(&t.pool, due + minute).await.unwrap();
    assert_eq!(read(&retried), (processing::Read::Whole, 12, 0, 0));
    assert_eq!(
        reader.read_at(due + 2 * minute),
        processing::Read::Newest,
        "a whole read that succeeded stands"
    );
    // What each pass asked the ledger for: the whole of it first, after half an hour, and
    // again after the whole read that failed before it got that far.
    let limits: Vec<String> = recorded
        .urls_seen()
        .iter()
        .filter_map(|u| u.split_once("/history.json?limit="))
        .map(|(_, limit)| limit.to_string())
        .collect();
    assert_eq!(limits, ["2000", "60", "60", "2000", "60", "60", "2000"]);

    // What the table holds, in numbers.
    let counts = processing_store::counts(&t.pool).await.unwrap();
    assert_eq!(
        (
            counts.total,
            counts.staged,
            counts.verifying,
            counts.imported
        ),
        (12, 2, 0, 6)
    );
    assert_eq!(
        (
            counts.failed,
            counts.refused,
            counts.pruned,
            counts.superseded
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(counts.saved_bytes, 38_408_951_548);
    assert_eq!(counts.since, Some("2026-11-11T14:35:41Z".parse().unwrap()));
    let (integrations, modes, flows) = processing::flow_groups(&st.engines);
    let stats = processing_store::flow_stats(&t.pool, &integrations, &modes, &flows)
        .await
        .unwrap();
    // Per flow: its runs, the imported ones, the percent they saved, the median of their seconds.
    let numbers: Vec<String> = stats
        .iter()
        .map(|s| {
            format!(
                "{} {} {} {:?} {:?}",
                s.flow,
                s.runs,
                s.imported,
                s.saved_percent(),
                s.median_seconds
            )
        })
        .collect();
    // The modes that share a label count as one flow: `uhd-audio` with `audio`.
    assert_eq!(
        numbers,
        vec![
            "audio 2 1 Some(1.2) Some(831.0)",
            "downscale 1 1 Some(69.5) Some(1888.0)",
            "encode 1 1 Some(48.0) Some(1275.0)",
            "hevc 8 3 Some(26.5) Some(675.0)",
        ]
    );
    assert_eq!(
        stats[0].last_run,
        Some("2026-11-20T18:46:00Z".parse().unwrap())
    );

    // The lists the pages read.
    let open = processing_store::open(&t.pool).await.unwrap();
    let ids: Vec<&str> = open.iter().map(|r| r.job_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["20261111T214740Z-e90af04d", "20261115T001015Z-cb34e7ec"],
        "oldest first"
    );
    let recent = processing_store::recent_closed(&t.pool, 3).await.unwrap();
    let ids: Vec<&str> = recent.iter().map(|r| r.job_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "20261123T145500Z-57ec91da",
            "20261123T134700Z-6b66bd7b",
            "20261122T121501Z-52c0381d"
        ],
        "the last to close first"
    );
    let since = "2026-11-11T15:00:00Z".parse().unwrap();
    let broken = processing_store::closed_since(&t.pool, &["failed", "refused"], since, 10)
        .await
        .unwrap();
    assert_eq!(broken.len(), 1, "the refusal closed before that");
    assert_eq!(broken[0].state, "failed");
    let of_title = processing_store::of_title(&t.pool, kingdom, 50)
        .await
        .unwrap();
    assert_eq!(of_title.len(), 1);
    assert_eq!(
        processing_store::title_counts(&t.pool, kingdom)
            .await
            .unwrap(),
        (1, 1)
    );
    assert_eq!(
        processing_store::title_counts(&t.pool, damsel)
            .await
            .unwrap(),
        (1, 0)
    );
    let marks = processing_store::marks(&t.pool, avatar).await.unwrap();
    assert_eq!(marks.len(), 1);
    assert!(
        marks[0]
            .result_path
            .as_deref()
            .unwrap()
            .ends_with(AVATAR_FILE)
    );

    // Every filter of the runs list.
    let all = RunFilter::default();
    let (ids, total) = runs_where(&t.pool, all.clone(), &[]).await;
    assert_eq!((ids.len(), total), (12, 12));
    assert_eq!(ids[0], "20261123T145500Z-57ec91da", "newest first");
    let count = |state: StateFilter, busy: &'static [&'static str]| {
        let pool = t.pool.clone();
        async move {
            let filter = RunFilter {
                state: Some(state),
                ..RunFilter::default()
            };
            runs_where(&pool, filter, busy).await.1
        }
    };
    assert_eq!(count(StateFilter::Open, &[]).await, 2);
    assert_eq!(count(StateFilter::Closed, &[]).await, 10);
    assert_eq!(count(StateFilter::Is("imported".to_string()), &[]).await, 6);
    assert_eq!(
        count(StateFilter::Is("verifying".to_string()), &[]).await,
        0
    );
    assert_eq!(count(StateFilter::Stuck, &[]).await, 2);
    assert_eq!(count(StateFilter::Waiting, &[]).await, 2);
    assert_eq!(count(StateFilter::Working, &[]).await, 0);
    // With a worker on one staged run's queue path, that run is working and not stuck.
    let busy = [queue.as_str()];
    let on = |state: StateFilter| RunFilter {
        state: Some(state),
        ..RunFilter::default()
    };
    assert_eq!(
        runs_where(&t.pool, on(StateFilter::Working), &busy).await.0,
        vec!["20261115T001015Z-cb34e7ec"]
    );
    assert_eq!(
        runs_where(&t.pool, on(StateFilter::Waiting), &busy).await.0,
        vec!["20261111T214740Z-e90af04d"]
    );
    assert_eq!(
        runs_where(&t.pool, on(StateFilter::Stuck), &busy).await.0,
        vec!["20261111T214740Z-e90af04d"]
    );
    assert_eq!(runs_where(&t.pool, on(StateFilter::Open), &busy).await.1, 2);
    let by = |filter: RunFilter| {
        let pool = t.pool.clone();
        async move { runs_where(&pool, filter, &[]).await.1 }
    };
    let flows_of = |modes: &[&str]| RunFilter {
        flows: Some(modes.iter().map(|m| m.to_string()).collect()),
        ..RunFilter::default()
    };
    assert_eq!(by(flows_of(&["audio", "uhd-audio"])).await, 2);
    assert_eq!(by(flows_of(&["uhd-audio"])).await, 1);
    assert_eq!(by(flows_of(&["shrink"])).await, 0);
    let of = |integration: &str| RunFilter {
        integration: Some(integration.to_string()),
        ..RunFilter::default()
    };
    assert_eq!((by(of("bridge")).await, by(of("tdarr")).await), (12, 0));
    let linked_to = |titles: Vec<i64>| RunFilter {
        titles: Some(titles),
        ..RunFilter::default()
    };
    assert_eq!(by(linked_to(vec![damsel])).await, 1);
    assert_eq!(by(linked_to(vec![damsel, avatar, kingdom])).await, 3);
    assert_eq!(by(linked_to(Vec::new())).await, 0);
    // Words match file names, never the folders above them.
    let named = |words: &[&str]| RunFilter {
        words: words.iter().map(|w| w.to_string()).collect(),
        ..RunFilter::default()
    };
    assert_eq!(by(named(&["windmills"])).await, 1);
    assert_eq!(by(named(&["kitsune"])).await, 2);
    assert_eq!(by(named(&["KITSUNE", "aang"])).await, 1);
    assert_eq!(
        by(named(&["10bit"])).await,
        3,
        "the name of what the worker made"
    );
    assert_eq!(
        by(named(&["shows"])).await,
        0,
        "a folder is not a file name"
    );
    assert_eq!(by(named(&["100%"])).await, 0);
    // Paging: a page of five, and the rest.
    let moment = Moment {
        busy_paths: Vec::new(),
        stuck_before: chrono::Utc::now(),
    };
    let (page, total) = processing_store::list(&t.pool, &all, &moment, 5, 10)
        .await
        .unwrap();
    assert_eq!((page.len(), total), (2, 12));
    assert_eq!(
        page[1].job_id, "20261111T143541Z-3a4c6489",
        "the oldest is last"
    );

    // The page: the services as they answer now, the runs in numbers, the flows, the open runs
    // and the ones that closed last.
    use serde_json::json;
    // The worker has a record of the movie whose run waits: it is in its queue. Of the other
    // open run's file it has none.
    recorded.answer_body(
        Method::Post,
        &records,
        "Kingdom of Heaven (2005) {imdb-tt0320661}",
        200,
        &json!({
            "_id": queue, "DB": "DRItYe5ns", "TranscodeDecisionMaker": "Queued",
            "HealthCheck": "Queued", "holdUntil": 0
        })
        .to_string(),
    );
    let app = routes::router(st.clone());
    let page = get_ok(&app, "/api/v1/processing").await;
    let keys =
        |v: &serde_json::Value| -> Vec<String> { v.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(
        keys(&page),
        ["counts", "flows", "open", "recent", "services", "workers"]
    );
    let services = page["services"].as_array().unwrap();
    assert_eq!(services.len(), 2);
    assert!(services.iter().all(|s| s["lastSync"].is_string()));
    assert_eq!(
        services[0],
        json!({
            "id": "bridge", "type": "bridge", "name": "Bridge", "role": "bridge", "state": "ok",
            "detail": "Ledger on, tag watcher running", "version": null,
            "lastSync": services[0]["lastSync"],
            "facts": {
                "tagWatcher": true, "stripWorker": true, "ledger": true, "identity": "enforce"
            }
        })
    );
    // The worker, with its own records as its pass read them: what it did in numbers, its
    // libraries (the folders it watches and the flow of each), and its flows with their steps.
    assert_eq!(
        services[1],
        json!({
            "id": "tdarr", "type": "tdarr", "name": "Tdarr", "role": "worker", "state": "ok",
            "detail": "1 node, 0 busy", "version": "3.09.00",
            "lastSync": services[1]["lastSync"],
            "nodes": [{
                "id": "TNUn37R", "name": "Tdarr-Node-5090", "paused": false, "busy": 0,
                "limits": {"transcodeGpu": 4, "transcodeCpu": 0, "healthGpu": 0, "healthCpu": 2},
                "queue": {"transcodeGpu": 0, "transcodeCpu": 0, "healthGpu": 0, "healthCpu": 0}
            }],
            "totals": {
                "files": 15, "transcodes": 8575, "healthChecks": 36734,
                "savedBytes": 17_581_694_338_397_i64,
                "tables": {
                    "queue": 0, "done": 15, "failed": 0,
                    "healthQueue": 0, "healthy": 15, "healthFailed": 0
                }
            },
            "libraries": services[1]["libraries"],
            "flows": services[1]["flows"],
            "queue": {"total": 0, "files": [], "readAt": services[1]["queue"]["readAt"]}
        })
    );
    let worker_libraries = services[1]["libraries"].as_array().unwrap();
    assert_eq!(worker_libraries.len(), 7);
    assert_eq!(
        worker_libraries[4],
        json!({
            "id": "BridgeMovHEVC_1080", "name": "Movies - Bridge HEVC 1080p",
            "folder": "/media/processing/queue/movies/hevc_1080p",
            "flow": {"id": "bridge_movie_hevc_1080_v1", "name": "Bridge Movie HEVC 1080p (SHH)"},
            "priority": 15, "held": false, "watching": true, "transcodes": 108,
            "savedBytes": 224_777_461_416_i64
        })
    );
    let worker_flows = services[1]["flows"].as_array().unwrap();
    assert_eq!(worker_flows.len(), 4);
    assert_eq!(keys(&worker_flows[1]), ["about", "id", "name", "steps"]);
    assert_eq!(
        (&worker_flows[1]["id"], &worker_flows[1]["steps"]),
        (
            &json!("bridge_movie_hevc_1080_v1"),
            &json!([
                "Input",
                "Check File Size (Skip tiny samples)",
                "HEVC + Audio Gate",
                "Verify",
                "Radarr Finalizer (SHH)",
                "Set Original File"
            ])
        )
    );
    // The bridge has no such records.
    for own in ["totals", "libraries", "flows", "queue"] {
        assert!(services[0].get(own).is_none(), "{own}");
    }
    assert_eq!(page["workers"], json!([]));
    assert_eq!(
        page["counts"],
        json!({
            "open": 2, "working": 0, "waiting": 2, "verifying": 0, "stuck": 2, "imported": 6,
            "failed": 1, "refused": 1, "pruned": 1, "superseded": 1, "total": 12,
            "savedBytes": 38_408_951_548_i64, "since": "2026-11-11T14:35:41Z"
        })
    );
    // One flow per label, in the order a person chooses from, each with its numbers.
    let flows = page["flows"].as_array().unwrap();
    let ids: Vec<&str> = flows.iter().map(|f| f["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        vec![
            "hevc",
            "av1",
            "encode",
            "audio",
            "downscale",
            "shrink",
            "dual-encode",
            "dual-audio",
            "strip"
        ]
    );
    assert_eq!(
        flows[0],
        json!({
            "id": "hevc", "label": "Convert to HEVC", "about": "Re-encodes the video to HEVC",
            "service": "bridge", "tag": "bridge-hevc", "modes": ["hevc"],
            "needs": {"notCodec": ["HEVC", "AV1"]}, "runs": 8, "imported": 3,
            "lastRun": "2026-11-23T14:55:00Z", "savedPercent": 26.5, "medianSeconds": 675
        })
    );
    assert_eq!(
        flows[3],
        json!({
            "id": "audio", "label": "Rebuild audio", "about": "Rebuilds the audio tracks",
            "service": "bridge", "tag": "bridge-audio", "modes": ["audio", "uhd-audio"],
            "runs": 2, "imported": 1, "lastRun": "2026-11-20T18:46:00Z",
            "savedPercent": 1.2, "medianSeconds": 831
        }),
        "the modes that share a label are one flow, and a flow without needs has no `needs`"
    );
    assert_eq!(flows[2]["modes"], json!(["encode", "uhd"]));
    assert_eq!(flows[4]["needs"], json!({"minResolution": 2160}));
    assert_eq!(flows[1]["needs"], json!({"notCodec": ["AV1"]}));
    assert_eq!(
        (
            &flows[1]["runs"],
            &flows[1]["lastRun"],
            &flows[1]["savedPercent"],
            &flows[1]["medianSeconds"]
        ),
        (&json!(0), &json!(null), &json!(null), &json!(null)),
        "a flow no run has used is offered all the same"
    );

    // The open runs, oldest first. Both started days ago and no worker is on them: stuck.
    let open = page["open"].as_array().unwrap();
    assert_eq!(open.len(), 2);
    let waiting = &open[0];
    assert_eq!(waiting["id"], "bridge:20261111T214740Z-e90af04d");
    assert_eq!(
        (&waiting["state"], &waiting["stuck"], &waiting["title"]),
        (&json!("staged"), &json!(true), &json!(null))
    );
    assert_eq!(
        waiting["episode"],
        json!(null),
        "a run no title holds names no episode"
    );
    assert_eq!(
        waiting["trigger"],
        json!({"kind": "backlog", "label": "Backlog", "raw": "backlog drain"})
    );
    // Where it is in the worker's own records: the library whose folder its file waits in,
    // that library's flow, and where the file stands there now. The worker has no record of
    // this one, which is why it is stuck.
    assert!(waiting["inWorker"]["checkedAt"].is_string(), "{waiting}");
    assert_eq!(
        waiting["inWorker"],
        json!({
            "service": "tdarr",
            "library": {"id": "BridgeShowHEVC_1080", "name": "TV - Bridge HEVC 1080p"},
            "flow": {"id": "bridge_tv_hevc_1080_v1", "name": "Bridge TV HEVC 1080p (SHH)"},
            "state": "absent", "words": null,
            "checkedAt": waiting["inWorker"]["checkedAt"]
        })
    );
    assert_eq!(waiting["stuckWhy"], "Not in worker queue");
    let staged = &open[1];
    assert_eq!(
        staged["title"],
        json!({
            "id": "movie-1495", "kind": "movie", "title": "Kingdom of Heaven", "year": 2005,
            "poster": "/poster-1495.jpg"
        })
    );
    assert_eq!(
        (&staged["flow"], &staged["flowLabel"], &staged["stuck"]),
        (&json!("audio"), &json!("Rebuild audio"), &json!(true))
    );
    assert_eq!(
        staged["trigger"],
        json!({"kind": "tag", "label": "Tag bridge-audio", "raw": "tag:bridge-audio"})
    );
    for absent in [
        "output", "result", "saved", "finished", "took", "worker", "detail", "episode",
    ] {
        assert!(staged[absent].is_null(), "{absent}: {staged}");
    }
    assert_eq!(staged["source"]["file"], KINGDOM_FILE);
    assert_eq!(staged["source"]["size"], 9_295_592_609_i64);
    // The worker has this one in its queue, in its own word.
    assert_eq!(
        (
            &staged["inWorker"]["library"],
            &staged["inWorker"]["flow"],
            &staged["inWorker"]["state"],
            &staged["inWorker"]["words"]
        ),
        (
            &json!({"id": "DRItYe5ns", "name": "Movies - Bridge 1080p Audio"}),
            &json!({
                "id": "bridge_pipeline_movie_1080_master_v1", "name": "Bridge Movie 1080p Master"
            }),
            &json!("queued"),
            &json!("Queued")
        )
    );
    assert_eq!(staged["stuckWhy"], "In worker queue");

    // The runs that closed last, the last to close first. An imported run in full.
    let recent = page["recent"].as_array().unwrap();
    let states: Vec<&str> = recent
        .iter()
        .map(|r| r["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
        vec![
            "imported",
            "imported",
            "imported",
            "imported",
            "imported",
            "imported",
            "pruned",
            "superseded",
            "failed",
            "refused"
        ]
    );
    let source = "Avatar - The Last Airbender (2024) - S01E01 - Aang [WEBDL-1080p][EAC3 Atmos 5.1][x264]-Kitsune.mkv";
    let made = "Avatar - The Last Airbender (2024) - - S01E01 [NF WEB-DL-1080p][Opus 5.1][HEVC HUSH]-[Kitsune].mkv";
    let staging =
        "/media/processing/staging/shows/hevc_1080p/Avatar - The Last Airbender (2024) -/Season 01";
    assert_eq!(
        recent[0],
        json!({
            "id": "bridge:20261123T145500Z-57ec91da", "service": "bridge", "trial": false,
            "flow": "hevc", "flowLabel": "Convert to HEVC",
            "trigger": {"kind": "rule", "label": "Import rule", "raw": "bridge_rules"},
            "state": "imported",
            "at": "2026-11-23T14:55:00Z", "updated": "2026-11-23T15:06:15Z",
            "finished": "2026-11-23T15:06:15Z", "took": 675,
            "title": {
                "id": "show-82452", "kind": "show", "title": "Avatar: The Last Airbender",
                "year": 2024, "poster": "/poster-82452.jpg"
            },
            "episode": {"season": 1, "number": 1},
            "source": {
                "file": source, "path": format!("{AVATAR_FOLDER}/Season 01/{source}"),
                "size": 2_562_033_987_i64
            },
            "output": {
                "file": made, "path": format!("{staging}/{made}"), "size": 2_021_176_200_i64
            },
            "result": {
                "file": AVATAR_FILE, "path": format!("{AVATAR_FOLDER}/Season 01/{AVATAR_FILE}"),
                "size": 2_021_176_200_i64
            },
            "saved": 540_857_787,
            "replaced": [{
                "file": source, "path": format!("{AVATAR_FOLDER}/Season 01/{source}"),
                "size": 2_562_033_987_i64, "stillThere": false
            }],
            "detail": null,
            "stuck": false,
            "worker": null,
            "events": [
                {"at": "2026-11-23T14:55:00Z", "event": "staged", "actor": "bridgeq", "note": null},
                {"at": "2026-11-23T15:06:13Z", "event": "output_staged",
                 "actor": "sonarr-finalizer", "note": null},
                {"at": "2026-11-23T15:06:13Z", "event": "identity_ok", "actor": "bridge-api",
                 "note": "content identity, 1 file(s)"},
                {"at": "2026-11-23T15:06:15Z", "event": "promoted", "actor": "bridge-api",
                 "note": null},
                {"at": "2026-11-23T15:06:15Z", "event": "removed", "actor": "bridge-api",
                 "note": "import confirmed"}
            ],
            "inWorker": {
                "service": "tdarr",
                "library": {"id": "BridgeShowHEVC_1080", "name": "TV - Bridge HEVC 1080p"},
                "flow": {"id": "bridge_tv_hevc_1080_v1", "name": "Bridge TV HEVC 1080p (SHH)"},
                "state": null, "words": null, "checkedAt": null
            },
            "stuckWhy": null
        })
    );
    let failed = &recent[8];
    assert_eq!(
        failed["detail"],
        "import not confirmed; the output stays in staging"
    );
    assert_eq!(
        (&failed["took"], &failed["saved"], &failed["result"]),
        (&json!(821), &json!(null), &json!(null))
    );
    assert!(failed["output"]["size"].is_i64() && failed["title"].is_null());

    // The runs list: filters, paging, and what a query may not say.
    let total = |query: &'static str| {
        let app = app.clone();
        async move {
            get_ok(&app, &format!("/api/v1/processing/runs{query}")).await["total"]
                .as_i64()
                .unwrap()
        }
    };
    let list = get_ok(&app, "/api/v1/processing/runs").await;
    assert_eq!(keys(&list), ["limit", "offset", "runs", "total"]);
    assert_eq!(
        (&list["total"], &list["limit"], &list["offset"]),
        (&json!(12), &json!(50), &json!(0))
    );
    let runs = list["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 12);
    assert_eq!(
        runs[0], recent[0],
        "a run reads the same wherever it is listed"
    );
    assert!(
        runs.windows(2)
            .all(|w| w[0]["at"].as_str() >= w[1]["at"].as_str()),
        "newest first"
    );
    let rest = get_ok(&app, "/api/v1/processing/runs?limit=5&offset=10").await;
    assert_eq!(
        (
            rest["runs"].as_array().unwrap().len(),
            &rest["total"],
            &rest["limit"],
            &rest["offset"]
        ),
        (2, &json!(12), &json!(5), &json!(10))
    );
    assert_eq!(
        get_ok(&app, "/api/v1/processing/runs?limit=9999").await["limit"],
        500
    );
    // Filters left empty are filters left out.
    assert_eq!(
        total("?state=&flow=&service=&title=&q=&limit=&offset=").await,
        12
    );
    assert_eq!(total("?state=open").await, 2);
    assert_eq!(total("?state=closed").await, 10);
    assert_eq!(total("?state=imported").await, 6);
    assert_eq!(total("?state=staged").await, 2);
    assert_eq!(total("?state=working").await, 0);
    assert_eq!(total("?state=verifying").await, 0);
    assert_eq!(total("?state=stuck").await, 2);
    assert_eq!(total("?state=refused").await, 1);
    // A flow's id asks for every mode of it; a mode asks for itself.
    assert_eq!(total("?flow=audio").await, 2);
    assert_eq!(total("?flow=uhd-audio").await, 1);
    assert_eq!(total("?flow=hevc").await, 8);
    assert_eq!(total("?flow=encode&service=bridge").await, 1);
    assert_eq!(total("?flow=audio&state=open").await, 1);
    assert_eq!(total("?flow=shrink").await, 0);
    assert_eq!(total("?service=bridge").await, 12);
    assert_eq!(total("?service=tdarr").await, 0);
    assert_eq!(total("?title=movie-763215").await, 1);
    assert_eq!(total("?title=show-82452").await, 1);
    assert_eq!(
        total("?title=movie-82452").await,
        0,
        "a show is not a movie"
    );
    assert_eq!(total("?title=movie-999").await, 0);
    assert_eq!(total("?q=windmills").await, 1);
    assert_eq!(total("?q=kitsune%20AANG").await, 1);
    assert_eq!(total("?q=shows").await, 0);
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    for bad in [
        "?state=promoted",
        "?title=the-matrix",
        "?title=show-x",
        "?limit=many",
        "?offset=1.5",
    ] {
        let path = format!("/api/v1/processing/runs{bad}");
        let (status, content_type, body) = call(&app, "GET", &path, &session, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{bad}"
        );
    }

    // One run, with the job exactly as the service gave it.
    let one = get_ok(
        &app,
        "/api/v1/processing/runs/bridge:20261122T121501Z-52c0381d",
    )
    .await;
    assert_eq!(one["title"]["id"], "movie-763215");
    assert_eq!(one["result"]["file"], DAMSEL_FILE);
    assert_eq!(one["saved"], 1_483_110_958_i64);
    assert!(one["episode"].is_null());
    let ledger_json: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    assert_eq!(one["raw"], ledger_json["jobs"][2]);
    // No worker holds a record of this run's file, so there are no reports of it. A service's run
    // has no controller part.
    assert_eq!(one["reports"], json!(null));
    assert_eq!(one["controller"], json!(null));
    let mut without_raw = one.clone();
    without_raw.as_object_mut().unwrap().remove("raw");
    without_raw.as_object_mut().unwrap().remove("reports");
    without_raw.as_object_mut().unwrap().remove("controller");
    assert_eq!(
        keys(&without_raw),
        keys(&recent[0]),
        "a run and nothing else"
    );
    // Read by its id, a run says what its worker flow is for and its steps; in a list it
    // names the flow. Everything else reads the same.
    let listed_run = runs.iter().find(|r| r["id"] == one["id"]).unwrap();
    assert_eq!(
        listed_run["inWorker"]["flow"],
        json!({"id": "bridge_movie_hevc_1080_v1", "name": "Bridge Movie HEVC 1080p (SHH)"})
    );
    let flow = &one["inWorker"]["flow"];
    assert_eq!(keys(flow), ["about", "id", "name", "steps"]);
    assert_eq!(flow["steps"], worker_flows[1]["steps"]);
    assert!(
        flow["about"]
            .as_str()
            .unwrap()
            .starts_with("Codec conversion and nothing else.")
    );
    let mut as_listed = without_raw.clone();
    as_listed["inWorker"]["flow"] = listed_run["inWorker"]["flow"].clone();
    assert_eq!(&as_listed, listed_run);
    assert_eq!(
        one["inWorker"]["state"],
        json!(null),
        "a closed run is not asked about"
    );
    let encoded = get_ok(
        &app,
        "/api/v1/processing/runs/bridge%3A20261122T121501Z-52c0381d",
    )
    .await;
    assert_eq!(encoded["id"], one["id"]);
    let (status, content_type, body) = call(
        &app,
        "GET",
        "/api/v1/processing/runs/bridge:nothing",
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(body["code"], "singularr.not_found");
    let (status, _, _) = call(&app, "GET", "/api/v1/processing", &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The title record: the title's own runs, and each of its files with what processing did
    // or does to it.
    let tmdb = |path: &str| format!("https://api.themoviedb.org/3{path}");
    for id in [603, 763215, 1495] {
        recorded.answer(
            Method::Get,
            &tmdb(&format!("/movie/{id}?append_to_response=")),
            200,
            &fixture("tmdb_movie_603.json").replacen("\"id\": 603", &format!("\"id\": {id}"), 1),
        );
    }
    recorded.answer(
        Method::Get,
        &tmdb("/tv/82452?append_to_response="),
        200,
        &fixture("tmdb_tv_1396.json").replacen("\"id\": 1396", "\"id\": 82452", 1),
    );
    recorded.answer(
        Method::Get,
        &tmdb("/tv/82452/season/1"),
        200,
        &fixture("tmdb_tv_1396_season_1.json"),
    );
    // A run in a title's record is the run as the lists give it, without its title.
    let untitled = |run: &serde_json::Value| {
        let mut run = run.clone();
        run.as_object_mut().unwrap().remove("title");
        run
    };
    // An open run says when its worker was asked, which is not the same for two answers.
    let unchecked = |run: &serde_json::Value| {
        let mut run = run.clone();
        if let Some(in_worker) = run["inWorker"].as_object_mut() {
            in_worker.remove("checkedAt");
        }
        run
    };
    let files = |record: &serde_json::Value| -> Vec<serde_json::Value> {
        record["library"]["editions"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|e| e["files"].as_array().unwrap().clone())
            .collect()
    };
    // A movie whose file an imported run made: the file is processed, by that run.
    let made_by_a_run = get_ok(&app, "/api/v1/metadata/titles/movie/763215").await;
    assert_eq!(
        made_by_a_run["processing"],
        json!({"runs": [untitled(listed_run)], "open": 0, "total": 1})
    );
    let held = files(&made_by_a_run);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0]["fileName"], DAMSEL_FILE);
    assert_eq!(
        held[0]["processing"],
        json!({"state": "processed", "run": "bridge:20261122T121501Z-52c0381d"})
    );
    // A movie whose file an open run was staged from: the file is being processed.
    let in_a_queue = get_ok(&app, "/api/v1/metadata/titles/movie/1495").await;
    assert_eq!(
        (
            &in_a_queue["processing"]["open"],
            &in_a_queue["processing"]["total"]
        ),
        (&json!(1), &json!(1))
    );
    let of_title = in_a_queue["processing"]["runs"].as_array().unwrap();
    assert_eq!(of_title.len(), 1);
    assert_eq!(unchecked(&of_title[0]), unchecked(&untitled(staged)));
    assert_eq!(of_title[0]["stuckWhy"], "In worker queue");
    let held = files(&in_a_queue);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0]["fileName"], KINGDOM_FILE);
    assert_eq!(
        held[0]["processing"],
        json!({"state": "processing", "run": "bridge:20261115T001015Z-cb34e7ec"})
    );
    // A show: its runs name their episodes, and a season's episode carries the mark on its
    // file.
    let show = get_ok(&app, "/api/v1/metadata/titles/show/82452").await;
    assert_eq!(
        show["processing"],
        json!({"runs": [untitled(&recent[0])], "open": 0, "total": 1})
    );
    assert_eq!(
        show["processing"]["runs"][0]["episode"],
        json!({"season": 1, "number": 1})
    );
    let season = get_ok(&app, "/api/v1/metadata/shows/82452/seasons/1").await;
    let first = &season["episodes"][0];
    assert_eq!(
        (&first["state"], &first["file"]["fileName"]),
        (&json!("available"), &json!(AVATAR_FILE))
    );
    assert_eq!(
        first["file"]["processing"],
        json!({"state": "processed", "run": "bridge:20261123T145500Z-57ec91da"})
    );
    let (copy_id, manager): (i64, String) = sqlx::query_as(
        "SELECT id, engine FROM copies WHERE engine = 'sonarr' AND engine_file_id = 34462",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(first["file"]["copyId"], copy_id);
    assert_eq!(first["file"]["manager"], manager);
    assert!(season["episodes"][1]["file"].is_null());
    // What the episode's file is, as on a movie's file.
    assert!(first["file"]["media"]["languages"].is_array(), "{first}");
    // A title nothing was run on: the block is there, and it is empty.
    let untouched = get_ok(&app, "/api/v1/metadata/titles/movie/603").await;
    assert!(untouched["library"].is_null());
    assert_eq!(
        untouched["processing"],
        json!({"runs": [], "open": 0, "total": 0})
    );

    // The pages that list integrations and health know the two services: the integrations,
    // the workspace record, and a check each on the system page.
    let listed = get_ok(&app, "/api/v1/integrations").await;
    let panel = |id: &str| {
        listed["integrations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} is listed"))
    };
    let bridge_panel = panel("bridge");
    assert_eq!(
        (
            &bridge_panel["type"],
            &bridge_panel["group"],
            &bridge_panel["state"],
            &bridge_panel["configured"]
        ),
        (
            &json!("bridge"),
            &json!("processing"),
            &json!("ok"),
            &json!(true)
        )
    );
    assert_eq!(bridge_panel["detail"], "12 runs, 2 open");
    assert!(!bridge_panel["reads"].as_array().unwrap().is_empty());
    // What Singularr could change in the bridge, and that it may not: its access is `read`.
    assert_eq!(bridge_panel["writes"], json!(["Send a file to a flow"]));
    assert_eq!(
        (&bridge_panel["access"], &bridge_panel["accessSource"]),
        (&json!("read"), &json!("default"))
    );
    let worker_panel = panel("tdarr");
    assert_eq!(
        (&worker_panel["group"], &worker_panel["detail"]),
        (&json!("processing"), &json!("1 node, 0 busy"))
    );
    let bridge_page = get_ok(&app, "/api/v1/integrations/bridge").await;
    let fields: Vec<&str> = bridge_page["settings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        fields,
        vec![
            "integrations.bridge.name",
            "integrations.bridge.address",
            "integrations.bridge.apiKey",
            "integrations.bridge.syncEvery",
            "integrations.bridge.access"
        ]
    );
    let system = get_ok(&app, "/api/v1/system").await;
    let check = |id: &str| {
        system["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .cloned()
    };
    assert_eq!(
        check("processing-bridge"),
        Some(json!({
            "id": "processing-bridge", "label": "Processing service",
            "state": "ok", "detail": "Bridge: 12 runs, 2 open"
        }))
    );
    assert_eq!(
        check("processing-tdarr"),
        Some(json!({
            "id": "processing-tdarr", "label": "Processing service",
            "state": "ok", "detail": "Tdarr: 1 node, 0 busy"
        }))
    );
    let together = check("integrations").unwrap();
    assert!(
        !together["detail"].as_str().unwrap().contains("Bridge"),
        "a processing service is said by its own check: {together}"
    );
    let ws = get_ok(&app, "/api/v1/workspace").await;
    let mut in_workspace: Vec<(&str, &str)> = ws["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["role"] == "processing")
        .map(|i| (i["id"].as_str().unwrap(), i["state"].as_str().unwrap()))
        .collect();
    in_workspace.sort_unstable();
    assert_eq!(in_workspace, vec![("bridge", "ok"), ("tdarr", "ok")]);
    // The two staged runs started days ago and no worker is on them: both are in the bell,
    // the newer first, each named by its title or, with no title, by its file.
    let bell: Vec<&serde_json::Value> = ws["attention"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["kind"] == "processing")
        .collect();
    assert_eq!(bell.len(), 2, "{ws}");
    assert_eq!(
        (
            &bell[0]["id"],
            &bell[0]["title"],
            &bell[0]["tone"],
            &bell[0]["since"]
        ),
        (
            &json!("bridge:20261115T001015Z-cb34e7ec"),
            &json!("Kingdom of Heaven"),
            &json!("warn"),
            &staged["at"]
        )
    );
    // Each says why it is stuck, in the sentence the worker's own records give.
    let why = bell[0]["detail"].as_str().unwrap();
    assert!(
        why.starts_with("Stuck ") && why.ends_with(" d, in worker queue"),
        "{why}"
    );
    assert_eq!(
        (&bell[1]["id"], &bell[1]["title"]),
        (
            &json!("bridge:20261111T214740Z-e90af04d"),
            &json!("Shoresy (2022) - S01E03 - Know Your Role [HDTV-1080p][EAC3 5.1][h264].mkv")
        )
    );
    let why = bell[1]["detail"].as_str().unwrap();
    assert!(
        why.starts_with("Stuck ") && why.ends_with(" d, not in worker queue"),
        "{why}"
    );
    // Home lists the same runs, with the reason in its own field.
    for manager in [RADARR, SONARR] {
        recorded.answer(
            Method::Get,
            &format!("{manager}/api/v3/calendar"),
            200,
            "[]",
        );
    }
    let home = get_ok(&app, "/api/v1/home").await;
    let on_home: Vec<&serde_json::Value> = home["attention"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["kind"] == "processing")
        .collect();
    assert_eq!(on_home.len(), 2, "{home}");
    assert_eq!(
        (&on_home[0]["id"], &on_home[0]["title"]),
        (&bell[0]["id"], &bell[0]["title"])
    );
    assert!(
        on_home[0]["reason"]
            .as_str()
            .unwrap()
            .ends_with("in worker queue"),
        "{home}"
    );

    // A worker on the staged run's queue path: the run is working, and it is not stuck.
    let mut busy_nodes: serde_json::Value =
        serde_json::from_str(&fixture("tdarr_nodes_idle.json")).unwrap();
    busy_nodes["TNUn37R"]["workers"] = json!({
        "w1": {
            "file": queue, "percentage": 43.2, "fps": 58, "ETA": "0:12:00",
            "status": "Processing", "workerType": "transcodegpu",
            "startTime": 1_795_446_060_000_i64
        }
    });
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &busy_nodes.to_string(),
    );
    // What the services say is kept a few seconds, so a state of its own asks them again.
    let env = [
        ("BRIDGE_URL", BRIDGE),
        ("TDARR_URL", TDARR),
        ("RADARR_API_KEY", "test-key"),
        ("SONARR_API_KEY", "test-key"),
        ("SINGULARR_TMDB_TOKEN", "test-token"),
    ];
    let busy = routes::router(state_on(&t.pool, journal.clone(), &env, recorded.clone()));
    let page = get_ok(&busy, "/api/v1/processing").await;
    assert_eq!(
        page["workers"],
        json!([{
            "service": "tdarr", "node": "Tdarr-Node-5090", "file": queue, "percent": 43.2,
            "fps": 58.0, "eta": "0:12:00", "status": "Processing", "kind": "transcodegpu",
            "startedAt": "2026-11-23T15:01:00Z", "run": "bridge:20261115T001015Z-cb34e7ec"
        }])
    );
    assert_eq!(page["services"][1]["detail"], "1 node, 1 busy");
    assert_eq!(page["services"][1]["nodes"][0]["busy"], 1);
    assert_eq!(
        (
            &page["counts"]["open"],
            &page["counts"]["working"],
            &page["counts"]["waiting"],
            &page["counts"]["stuck"]
        ),
        (&json!(2), &json!(1), &json!(1), &json!(1))
    );
    let working = &page["open"][1];
    assert_eq!(
        (&working["state"], &working["stuck"]),
        (&json!("working"), &json!(false))
    );
    // The worker says so in its own word, and a run that is worked on has no reason to be
    // stuck. This worker's libraries were not read yet (a new process), so no library is named.
    assert_eq!(
        (
            &working["inWorker"]["service"],
            &working["inWorker"]["library"],
            &working["inWorker"]["state"],
            &working["inWorker"]["words"],
            &working["stuckWhy"]
        ),
        (
            &json!("tdarr"),
            &json!(null),
            &json!("working"),
            &json!("Processing"),
            &json!(null)
        )
    );
    assert_eq!(page["open"][0]["inWorker"]["state"], "absent");
    assert!(page["services"][1].get("libraries").is_none());
    let mut on_it = page["workers"][0].clone();
    on_it.as_object_mut().unwrap().remove("run");
    assert_eq!(
        working["worker"], on_it,
        "the worker's entry, without `run`"
    );
    assert_eq!(page["open"][0]["state"], "staged");
    let count = |query: &'static str| {
        let app = busy.clone();
        async move {
            get_ok(&app, &format!("/api/v1/processing/runs{query}")).await["total"]
                .as_i64()
                .unwrap()
        }
    };
    assert_eq!(count("?state=working").await, 1);
    assert_eq!(count("?state=staged").await, 1);
    assert_eq!(count("?state=stuck").await, 1);
    assert_eq!(count("?state=open").await, 2);
    let listed = get_ok(&busy, "/api/v1/processing/runs?state=working").await;
    assert_eq!(listed["runs"][0]["worker"], on_it);
    let one = get_ok(
        &busy,
        "/api/v1/processing/runs/bridge:20261115T001015Z-cb34e7ec",
    )
    .await;
    assert_eq!((&one["state"], &one["worker"]), (&json!("working"), &on_it));
    // The title's record says the same of its run.
    let record = get_ok(&busy, "/api/v1/metadata/titles/movie/1495").await;
    let mut worked_on = untitled(&one);
    worked_on.as_object_mut().unwrap().remove("raw");
    worked_on.as_object_mut().unwrap().remove("reports");
    worked_on.as_object_mut().unwrap().remove("controller");
    assert_eq!(
        (
            &record["processing"]["open"],
            &record["processing"]["total"]
        ),
        (&json!(1), &json!(1))
    );
    assert_eq!(
        unchecked(&record["processing"]["runs"][0]),
        unchecked(&worked_on)
    );
    assert_eq!(
        files(&record)[0]["processing"]["state"],
        "processing",
        "a file a worker is on is being processed"
    );

    // A service that does not answer is bad with why; the runs are answered all the same.
    recorded.answer(Method::Get, &format!("{TDARR}/api/v2/status"), 503, "");
    let down = routes::router(state_on(&t.pool, journal.clone(), &env, recorded.clone()));
    let page = get_ok(&down, "/api/v1/processing").await;
    let worker_service = &page["services"][1];
    assert_eq!(
        (&worker_service["id"], &worker_service["state"]),
        (&json!("tdarr"), &json!("bad"))
    );
    assert!(
        worker_service["detail"].as_str().unwrap().contains("503"),
        "{worker_service}"
    );
    assert!(worker_service.get("nodes").is_none());
    assert_eq!(
        worker_service["version"], "3.09.00",
        "as its last pass read it"
    );
    assert_eq!(page["services"][0]["state"], "ok");
    assert_eq!(page["workers"], json!([]));
    assert_eq!(page["counts"]["total"], 12);
    assert_eq!(page["open"].as_array().unwrap().len(), 2);
    // With the sync switched off no service is asked: the page says what the last pass left.
    let asked = recorded.urls_seen().len();
    let mut quiet_env = env.to_vec();
    quiet_env.push(("SINGULARR_SYNC_ENABLED", "false"));
    let quiet = routes::router(state_on(
        &t.pool,
        journal.clone(),
        &quiet_env,
        recorded.clone(),
    ));
    let page = get_ok(&quiet, "/api/v1/processing").await;
    assert_eq!(recorded.urls_seen().len(), asked, "nothing was asked");
    assert_eq!(
        (
            &page["services"][0]["state"],
            &page["services"][0]["detail"]
        ),
        (&json!("ok"), &json!("12 runs, 2 open"))
    );
    assert!(page["services"][0].get("facts").is_none());
    assert_eq!(page["counts"]["stuck"], 2);

    // An installation without a processing integration says nothing of processing on a title.
    let plain = routes::router(state_on(
        &t.pool,
        journal.clone(),
        &[
            ("RADARR_API_KEY", "test-key"),
            ("SONARR_API_KEY", "test-key"),
            ("SINGULARR_TMDB_TOKEN", "test-token"),
        ],
        recorded.clone(),
    ));
    let record = get_ok(&plain, "/api/v1/metadata/titles/movie/763215").await;
    assert!(
        record.get("processing").is_some_and(|p| p.is_null()),
        "{record}"
    );
    let held = files(&record);
    assert!(
        held[0].get("processing").is_some_and(|p| p.is_null()),
        "{held:?}"
    );

    // A run that is stored unlinked is linked by the next whole read once the catalog has its
    // title. The show is inserted here as a title alone, with no folder: the TVDB id in the
    // name of the run's folder is what links it.
    sqlx::query(
        "INSERT INTO titles (ext_key, kind, tvdb_id, title, sort_title, year)
         VALUES ('test:the-expanse', 'show', 280619, 'The Expanse', 'expanse', 2015)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let expanse = title_with_tvdb(&t.pool, 280619).await;
    let mut restarted = processing::Reader::new(bridge.clone());
    let relinked = restarted
        .pass(&t.pool, std::time::Instant::now())
        .await
        .unwrap();
    assert_eq!(read(&relinked), (processing::Read::Whole, 12, 0, 1));
    assert_eq!(relinked.report.linked, 4);
    let linked = run("20261123T134700Z-6b66bd7b").await;
    assert_eq!(
        (linked.title_id, linked.season, linked.episode),
        (Some(expanse), Some(1), Some(7))
    );

    // A run that failed lately is in the bell too, with what its service said. The recorded
    // failure is weeks old, so the table is told it closed an hour ago.
    sqlx::query(
        "UPDATE processing_runs SET finished_at = now() - interval '1 hour'
         WHERE id = 'bridge:20261111T150853Z-4cec4841'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let ws = get_ok(&app, "/api/v1/workspace").await;
    let failed_lately = ws["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "processing" && a["tone"] == "bad")
        .cloned()
        .unwrap_or_else(|| panic!("{ws}"));
    assert_eq!(failed_lately["id"], "bridge:20261111T150853Z-4cec4841");
    assert_eq!(
        failed_lately["detail"],
        "Failed: import not confirmed; the output stays in staging"
    );
    assert_eq!(
        failed_lately["title"],
        "Darkness - Those Who Kill (2019) - S04E04 - Episode 4 [WEBDL-1080p][EAC3 5.1][h264]-Kitsune.mkv"
    );

    // Nothing but GET reached a service or a manager, but for the questions the worker takes
    // with POST: its record store, in a mode that reads, its queue table, and its plugin list.
    let mut questions = 0;
    for call in recorded.calls_sent() {
        if call.method == Method::Get {
            continue;
        }
        let Sent::Json(text) = &call.body else {
            panic!("{:?}", call.body)
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        if call.url == format!("{TDARR}/api/v2/client/status-tables") {
            assert_eq!(body["data"]["opts"], json!({"table": "table1"}), "{body}");
            continue;
        }
        if call.url == format!("{TDARR}/api/v2/search-flow-plugins") {
            continue;
        }
        assert_eq!(
            (call.method, call.url.as_str()),
            (Method::Post, records.as_str())
        );
        assert!(
            matches!(body["data"]["mode"].as_str(), Some("getAll" | "getById")),
            "{body}"
        );
        questions += 1;
    }
    assert!(questions > 0);

    // What Singularr's own flow converted and put in the library counts like a manager's import.
    sqlx::query(
        "INSERT INTO processing_runs (id, integration, job_id, flow, flow_key, flow_name, flow_version,
                                      class, trigger_text, state, created_at, finished_at, source_size,
                                      output_size, controller, raw)
         VALUES ('own:placed', 'own', 'placed', 'own-hevc', 'own-hevc', 'Own HEVC', 1, 'rule', 'rule', 'placed',
                 '2026-11-22T10:00:00Z', '2026-11-22T10:10:00Z', 1000, 700, true, '{}'),
                ('own:failed', 'own', 'failed', 'own-hevc', 'own-hevc', 'Own HEVC', 1, 'rule', 'rule', 'failed',
                 '2026-11-22T11:00:00Z', '2026-11-22T11:10:00Z', 1000, 400, true, '{}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let page = get_ok(&quiet, "/api/v1/processing").await;
    assert_eq!(
        (&page["counts"]["imported"], &page["counts"]["savedBytes"]),
        (&json!(7), &json!(38_408_951_848_i64))
    );
    let own = singularr::processing::store::flow_stats(&t.pool, &[], &[], &[])
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.integration == "own")
        .unwrap();
    assert_eq!(
        (own.runs, own.imported, own.saved_percent()),
        (2, 1, Some(30.0))
    );
    t.drop_db().await;
}

#[tokio::test]
async fn both_kinds_of_retry_store_the_new_principal() {
    let Some(t) = TestDb::new("retry_principal").await else {
        return;
    };
    let mut conn = t.pool.acquire().await.unwrap();
    for (id, handback) in [("queue", false), ("handback", true)] {
        sqlx::query("INSERT INTO processing_runs (id,integration,job_id,flow,trigger_text,state,created_at,raw,requested_by,controller,flow_key,flow_version,class)
            VALUES ($1,'worker',$1,'flow','manual','failed',now(),'{}','user:original',true,'flow',1,'hand')")
            .bind(id).execute(&mut *conn).await.unwrap();
        let retry = if handback {
            singularr::processing::store::hand_back_again(&mut conn, id, "key:7:retry").await
        } else {
            singularr::processing::store::requeue_run(&mut conn, id, "key:7:retry").await
        }
        .unwrap()
        .unwrap();
        assert_eq!(retry.requested_by.as_deref(), Some("key:7:retry"));
        assert_eq!(
            singularr::processing::store::one(&t.pool, id)
                .await
                .unwrap()
                .unwrap()
                .requested_by,
            retry.requested_by
        );
    }
    drop(conn);
    t.drop_db().await;
}
