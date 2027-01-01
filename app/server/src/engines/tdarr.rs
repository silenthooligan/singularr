//! Worker protocol re-exports and transport checks against the host.
pub use singularr_connector_processing::tdarr::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::ProcessorConfig;
    use crate::core::config::ProcessorKind;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, OutboundError};
    use crate::core::outbound::{Body, Method, OutRequest, Outbound};
    use chrono::DateTime;
    use serde_json::{Value, json};
    use singularr_sdk::kinds::*;
    use std::sync::Arc;

    const BASE: &str = "http://10.0.0.60:8265";

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// The way out to the worker, with the calls beyond GET the adapter declares.
    fn out(recorded: Arc<Recorded>) -> Outbound {
        let mut allow = Allowlist::default();
        allow.allow_integration("tdarr", BASE, calls()).unwrap();
        Outbound::with_transport(allow, recorded)
    }

    fn tdarr(recorded: Arc<Recorded>) -> Tdarr {
        with_sender(recorded).0
    }

    fn with_sender(recorded: Arc<Recorded>) -> (Tdarr, Outbound) {
        let config = ProcessorConfig {
            id: "tdarr".to_string(),
            kind: ProcessorKind::Tdarr,
            url: Some(BASE.to_string()),
            api_key: Some("test-key".to_string()),
        };
        let sender = out(recorded);
        let endpoint = crate::engines::processors::endpoint(&config, &sender).unwrap();
        (Tdarr::new(&config.id, endpoint), sender)
    }

    /// The path of the file whose record was saved.
    const KNOWN_FILE: &str = "/media/processing/queue/shows/hevc_1080p/Avatar - The Last Airbender (2024) {tvdb-385925}/Season 01/Avatar - The Last Airbender (2024) - S01E01 - Aang [WEBDL-1080p][EAC3 Atmos 5.1][x264]-Kitsune.mkv";

    /// The worker's records as they were saved, each answered to the question that asks for
    /// it: a collection in whole, or one file by its path. Any other file has no record,
    /// which Tdarr answers with an empty body.
    fn records() -> Arc<Recorded> {
        let recorded = Recorded::new();
        let at = format!("{BASE}{RECORDS_PATH}");
        for (collection, file) in [
            (LIBRARIES, "tdarr_libraries.json"),
            (FLOWS, "tdarr_flows.json"),
            (STATISTICS, "tdarr_statistics.json"),
        ] {
            recorded.answer_body(Method::Post, &at, collection, 200, &fixture(file));
        }
        recorded.answer_body(Method::Post, &at, FILES, 200, "");
        recorded.answer_body(
            Method::Post,
            &at,
            "S01E01 - Aang [WEBDL-1080p][EAC3 Atmos 5.1][x264]-Kitsune.mkv",
            200,
            &fixture("tdarr_file.json"),
        );
        recorded
    }

    /// Where the file waited that a worker was on when its answers were saved.
    const WAITING_FILE: &str = "/media/processing/queue/movies/audio_4k/Tron (1982) {tmdb-97}/Tron (1982) {imdb-tt0084827} [Remux-2160p Proper][DV HDR10][TrueHD Atmos 7.1][HEVC]-TRiToN.mkv";

    #[tokio::test]
    async fn its_version_nodes_and_workers_are_read_with_get_alone() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            &format!("{BASE}{STATUS_PATH}"),
            200,
            &fixture("tdarr_status.json"),
        );
        recorded.answer(
            Method::Get,
            &format!("{BASE}{NODES_PATH}"),
            200,
            &fixture("tdarr_nodes_idle.json"),
        );
        let t = tdarr(recorded.clone());
        let s = t.status().await.unwrap();
        assert_eq!(s.version.as_deref(), Some("3.09.00"));
        assert_eq!(s.detail, "1 node, 0 busy");
        assert!(s.facts.is_none());
        let nodes = s.nodes.unwrap();
        assert_eq!(nodes.len(), 1);
        let node = &nodes[0];
        assert_eq!(
            (node.id.as_str(), node.name.as_str(), node.paused, node.busy),
            ("TNUn37R", "Tdarr-Node-5090", false, 0)
        );
        assert_eq!(
            node.limits,
            WorkerCounts {
                transcode_gpu: 4,
                transcode_cpu: 0,
                health_gpu: 0,
                health_cpu: 2
            }
        );
        assert_eq!(node.queue, WorkerCounts::default());
        assert!(t.workers().await.unwrap().is_empty());
        // Its history and its flows are not read.
        assert!(t.runs(2000).await.unwrap().is_empty());
        assert!(t.flows().is_empty());
        assert_eq!(t.flow_label("anything"), "anything");
        let words = t.trigger("a plugin");
        assert_eq!((words.kind, words.label.as_str()), ("other", "a plugin"));
        assert_eq!((t.kind(), t.role()), ("tdarr", "worker"));
        assert_eq!(recorded.methods_seen(), vec![Method::Get; 3]);
        // The key travels in a header, never in the address.
        assert!(recorded.urls_seen().iter().all(|u| !u.contains("test-key")));
    }

    #[test]
    fn a_busy_worker_is_read_for_what_it_reports() {
        // The nodes as they answered while a worker ran a flow on a file.
        let answer: Value = serde_json::from_str(&fixture("tdarr_nodes_busy_live.json")).unwrap();
        let all = workers(&answer);
        assert_eq!(all.len(), 1);
        let busy = &all[0];
        assert_eq!(busy.node.as_deref(), Some("Tdarr-Node-5090"));
        // The worker's own id and its node's: what cancelling what it is on names.
        assert_eq!(
            (busy.id.as_deref(), busy.node_id.as_deref()),
            (Some("yearly-yak"), Some("TNUn37R"))
        );
        // While a flow runs, its file is its own copy in the cache folder, under the file's
        // own name: not the path the file waits at.
        let file = busy.file.as_deref().unwrap();
        assert!(
            file.starts_with("/media/transcode/") && file.ends_with("[HEVC]-TRiToN.mkv"),
            "{file}"
        );
        assert_ne!(file, WAITING_FILE);
        assert_eq!((busy.percent, busy.fps), (Some(0.0), Some(1982.0)));
        assert_eq!(busy.eta.as_deref(), Some("0:00:01"));
        assert_eq!(busy.status.as_deref(), Some("Movie Finalizer (Audio)"));
        assert_eq!(busy.kind.as_deref(), Some("transcodegpu"));
        assert_eq!(
            busy.started_at,
            DateTime::from_timestamp_millis(1_795_471_912_770)
        );
        assert_eq!(busy.raw["job"]["jobId"], "d99SYzi");
        // The footprint its job names is the one its record of the waiting file carries.
        assert_eq!(busy.footprint.as_deref(), Some("QEdffjm"));
        let waiting: Value =
            serde_json::from_str(&fixture("tdarr_file_working_live.json")).unwrap();
        assert_eq!(waiting["_id"].as_str(), Some(WAITING_FILE));
        let record = file_record(&waiting).unwrap();
        assert_eq!(record.footprint, busy.footprint);
        assert_eq!(
            (
                record.state,
                record.words.as_deref(),
                record.library.as_deref()
            ),
            (Some("done"), Some("Transcode success"), Some("Locrm0i_h"))
        );
        let read = nodes(&answer);
        assert_eq!(read[0].busy, 1);
        assert_eq!(detail(&read), "1 node, 1 busy");

        // What a worker does not report is absent, and its entry is kept as it came: one
        // that says nothing of itself, and ones whose job names no footprint.
        let mut odd = answer.clone();
        odd["TNUn37R"]["workers"] = json!({
            "a": {"idle": true},
            "b": {"file": "/cache/b.mkv", "job": {"jobId": "x"}},
            "c": {"file": "/cache/c.mkv", "job": "transcode"},
            "d": {"file": "/cache/d.mkv", "job": {"footprintId": "  "}}
        });
        let all = workers(&odd);
        assert_eq!(all.len(), 4);
        assert!(all.iter().all(|w| w.footprint.is_none()));
        let bare = all.iter().find(|w| w.file.is_none()).unwrap();
        assert_eq!(
            (
                &bare.percent,
                &bare.fps,
                &bare.eta,
                &bare.status,
                &bare.kind,
                &bare.started_at
            ),
            (&None, &None, &None, &None, &None, &None)
        );
        assert_eq!(bare.raw, json!({"idle": true}));
        assert_eq!(detail(&nodes(&odd)), "1 node, 4 busy");
        // A record that carries no footprint has none.
        let unmarked = file_record(&json!({"_id": "/queue/a.mkv"})).unwrap();
        assert_eq!(unmarked.footprint, None);
    }

    #[test]
    fn nodes_and_times_are_read_leniently() {
        assert!(nodes(&json!([])).is_empty());
        assert!(workers(&json!("down")).is_empty());
        assert_eq!(detail(&[]), "No nodes");
        let two = nodes(&json!({
            "b": {"nodeName": "Second", "nodePaused": true, "workers": {"w": {}},
                  "workerLimits": {"transcodecpu": "3", "transcodegpu": -1}},
            "a": {"_id": "a1", "workers": []},
            "note": "not a node"
        }));
        assert_eq!(two.len(), 2);
        assert_eq!(
            (two[0].id.as_str(), two[0].name.as_str(), two[0].busy),
            ("b", "Second", 1)
        );
        assert_eq!(
            (two[0].limits.transcode_cpu, two[0].limits.transcode_gpu),
            (3, 0)
        );
        assert_eq!((two[1].id.as_str(), two[1].name.as_str()), ("a1", "a1"));
        assert_eq!(detail(&two), "2 nodes, 1 busy, 1 paused");
    }

    #[tokio::test]
    async fn its_libraries_and_flows_are_read_with_post_and_kept() {
        let recorded = records();
        let t = tdarr(recorded.clone());
        assert!(t.setup().is_none(), "nothing is known before it is read");
        t.read_setup().await.unwrap();
        let setup = t.setup().unwrap();

        // The libraries, in the worker's order of priority: the folder each watches, the flow
        // it runs, what it did so far. Sizes are bytes.
        let ids: Vec<&str> = setup.libraries.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "jGVfjOD1m",
                "DRItYe5ns",
                "d448URBcV",
                "JellMoV01",
                "BridgeMovHEVC_1080",
                "BridgeMovHEVC_4K",
                "BridgeShowHEVC_1080"
            ]
        );
        assert_eq!(
            setup.libraries[0],
            WorkerLibrary {
                id: "jGVfjOD1m".to_string(),
                name: "Movies - Bridge 4K Downscale".to_string(),
                folder: "/media/processing/queue/movies/downscale".to_string(),
                flow_id: Some("bridge_pipeline_movie_1080_master_v1".to_string()),
                priority: Some(1),
                held: false,
                watching: true,
                transcodes: 106,
                health_checks: 281,
                saved_bytes: 3_620_245_492_141,
            }
        );
        let shows = &setup.libraries[6];
        assert_eq!(
            (
                shows.name.as_str(),
                shows.priority,
                shows.transcodes,
                shows.health_checks
            ),
            ("TV - Bridge HEVC 1080p", Some(19), 1194, 2358)
        );
        assert_eq!(shows.saved_bytes, 883_913_332_363);
        // A library that has done nothing yet has no counters: they read as 0.
        let fresh = &setup.libraries[5];
        assert_eq!(
            (
                fresh.id.as_str(),
                fresh.transcodes,
                fresh.saved_bytes,
                fresh.held
            ),
            ("BridgeMovHEVC_4K", 0, 0, false)
        );

        // The flows: what each is for, and its steps in order.
        let names: Vec<&str> = setup.flows.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Bridge Movie 1080p Master",
                "Bridge Movie HEVC 1080p (SHH)",
                "Bridge Movie HEVC 4K (SHH)",
                "Bridge TV HEVC 1080p (SHH)"
            ]
        );
        let master = setup.flow("bridge_pipeline_movie_1080_master_v1").unwrap();
        assert_eq!(master.steps.len(), 24);
        assert_eq!(
            &master.steps[..3],
            [
                "Input",
                "Check File Size (Skip tiny samples)",
                "Bridge Grain Gate"
            ]
        );
        assert!(
            master
                .about
                .as_deref()
                .unwrap()
                .starts_with("Master encode (SHR), the quality work.")
        );
        let hevc = setup.flow("bridge_movie_hevc_1080_v1").unwrap();
        assert_eq!(
            hevc.steps,
            vec![
                "Input",
                "Check File Size (Skip tiny samples)",
                "HEVC + Audio Gate",
                "Verify",
                "Radarr Finalizer (SHH)",
                "Set Original File"
            ]
        );
        assert!(setup.flow("nothing").is_none());

        // A file belongs to the library whose folder it lies below, the longest one.
        let library = setup.library_of(KNOWN_FILE).unwrap();
        assert_eq!(library.id, "BridgeShowHEVC_1080");
        assert_eq!(
            setup
                .flow(library.flow_id.as_deref().unwrap())
                .map(|f| f.name.as_str()),
            Some("Bridge TV HEVC 1080p (SHH)")
        );
        assert_eq!(
            setup
                .library_of("/media/processing/queue/movies/hevc_1080p/A (2001)/a.mkv")
                .map(|l| l.name.as_str()),
            Some("Movies - Bridge HEVC 1080p")
        );
        for outside in [
            "/media/processing/queue/movies/hevc_1080p",
            "/media/processing/queue/movies/hevc_1080p_old/a.mkv",
            "/media/movies/A (2001)/a.mkv",
            "a.mkv",
        ] {
            assert!(setup.library_of(outside).is_none(), "{outside}");
        }
        let nested = WorkerSetup {
            libraries: libraries(&json!([
                {"_id": "a", "name": "All", "folder": "/queue/"},
                {"_id": "b", "name": "Movies", "folder": "/queue/movies"},
                {"_id": "c", "name": "No folder"},
                {"name": "No id", "folder": "/queue/x"}
            ])),
            flows: Vec::new(),
            documents: SetupDocuments::default(),
            step_runner: None,
        };
        assert_eq!(nested.libraries.len(), 2);
        assert_eq!(nested.library_of("/queue/movies/a.mkv").unwrap().id, "b");
        assert_eq!(nested.library_of("/queue/shows/a.mkv").unwrap().id, "a");
        assert_eq!(nested.library_of("D:\\queue\\a.mkv"), None);

        // Two questions were sent, both with POST and both in the mode that reads all; the key
        // travels in a header.
        let sent: Vec<_> = recorded
            .calls_sent()
            .into_iter()
            .filter(|c| c.url.ends_with(RECORDS_PATH))
            .collect();
        assert_eq!(sent.len(), 2);
        for (call, collection) in sent.iter().zip([LIBRARIES, FLOWS]) {
            assert_eq!(call.method, Method::Post);
            assert_eq!(call.url, format!("{BASE}{RECORDS_PATH}"));
            let Body::Json(text) = &call.body else {
                panic!("{:?}", call.body)
            };
            assert_eq!(
                serde_json::from_str::<Value>(text).unwrap(),
                json!({"data": {"collection": collection, "mode": "getAll"}})
            );
            assert!(
                call.headers
                    .iter()
                    .any(|(n, v)| n == "x-api-key" && v == "test-key")
            );
        }
        // What was read stays in memory when a later read fails.
        recorded.answer_body(
            Method::Post,
            &format!("{BASE}{RECORDS_PATH}"),
            LIBRARIES,
            503,
            "",
        );
        assert!(t.read_setup().await.is_err());
        assert_eq!(t.setup().unwrap().libraries.len(), 7);
        // A worker that does not answer, or answers something else, gives no configuration.
        let down = Recorded::new();
        down.answer(Method::Post, RECORDS_PATH, 503, "");
        let t = tdarr(down);
        assert!(t.read_setup().await.is_err() && t.setup().is_none());
        let odd = Recorded::new();
        odd.answer(Method::Post, RECORDS_PATH, 200, r#"{"error": "busy"}"#);
        let t = tdarr(odd);
        assert!(matches!(
            t.read_setup().await,
            Err(EngineError::Decode { .. })
        ));
        assert!(t.setup().is_none());
    }

    #[tokio::test]
    async fn its_totals_and_one_file_are_read_from_its_records() {
        let recorded = records();
        let t = tdarr(recorded.clone());
        assert_eq!(t.totals(), None);
        t.read_totals().await.unwrap();
        assert_eq!(
            t.totals(),
            Some(WorkerTotals {
                files: 15,
                transcodes: 8575,
                health_checks: 36_734,
                saved_bytes: 17_581_694_338_397,
                tables: WorkerTables {
                    queue: 0,
                    done: 15,
                    failed: 0,
                    health_queue: 0,
                    healthy: 15,
                    health_failed: 0,
                },
            })
        );

        // One file by its path: its library, where its transcode stands in the worker's own
        // words and in the product's, its sizes in bytes, when it was done.
        let known = t.file(KNOWN_FILE).await.unwrap();
        assert_eq!(
            known,
            FileAnswer::Known(WorkerFile {
                library: Some("BridgeShowHEVC_1080".to_string()),
                state: Some("done"),
                words: Some("Transcode success".to_string()),
                health: Some("Success".to_string()),
                old_size: Some(2_562_033_987),
                new_size: Some(2_021_176_200),
                transcoded_at: Some("2026-11-23T15:06:20.431Z".parse().unwrap()),
                hold_until: None,
                footprint: Some("Ep7KKkm".to_string()),
            })
        );
        // A file the worker has no record of: an empty body, which is an answer.
        let unknown = "/media/processing/queue/movies/audio_1080p/A (2001)/a.mkv";
        assert_eq!(t.file(unknown).await.unwrap(), FileAnswer::Absent);
        let sent = recorded.calls_sent();
        let Body::Json(text) = &sent[2].body else {
            panic!("{:?}", sent[2].body)
        };
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap(),
            json!({"data": {"collection": "FileJSONDB", "mode": "getById", "docID": unknown}})
        );
        assert_eq!(recorded.methods_seen(), vec![Method::Post; 3]);
        // `null` and an empty document are no record either; anything else is not an answer.
        for (body, absent) in [
            ("null", true),
            ("{}", true),
            ("  \n", true),
            ("<html>", false),
        ] {
            let odd = Recorded::new();
            odd.answer(Method::Post, RECORDS_PATH, 200, body);
            let answer = tdarr(odd).file(unknown).await;
            assert_eq!(
                matches!(answer, Ok(FileAnswer::Absent)),
                absent,
                "{body}: {answer:?}"
            );
        }

        // Tdarr's words for where a transcode stands, in the product's, and what it holds.
        for (words, state) in [
            ("Queued", Some("queued")),
            ("Transcode success", Some("done")),
            ("Transcode error", Some("failed")),
            ("Transcode cancelled", Some("failed")),
            ("Not required", Some("notRequired")),
            (" queued ", Some("queued")),
            ("Something new", None),
        ] {
            assert_eq!(transcode_state(words), state, "{words}");
        }
        let held = file_record(&json!({
            "_id": "/queue/a.mkv", "DB": "lib", "TranscodeDecisionMaker": "Queued",
            "HealthCheck": "Queued", "oldSize": 0, "newSize": 0, "lastTranscodeDate": 0,
            "holdUntil": 1795446060000_i64
        }))
        .unwrap();
        assert_eq!(
            (held.state, held.old_size, held.new_size, held.transcoded_at),
            (Some("queued"), None, None, None)
        );
        assert_eq!(
            held.hold_until,
            Some("2026-11-23T15:01:00Z".parse().unwrap())
        );
        assert_eq!(file_record(&json!({"file": "/queue/a.mkv"})), None);
        assert_eq!(totals(&json!([])), None);
        assert_eq!(totals(&json!({"totalFileCount": "3"})).unwrap().files, 3);

        // The files of one of its tables: how many it holds, and the first of them.
        let tables = Recorded::new();
        tables.answer_body(
            Method::Post,
            TABLES_PATH,
            "table2",
            200,
            &fixture("tdarr_table_success.json"),
        );
        tables.answer_body(
            Method::Post,
            TABLES_PATH,
            "table1",
            200,
            &fixture("tdarr_table_queue_empty.json"),
        );
        let t = tdarr(tables.clone());
        let done = t.table(2, 5).await.unwrap();
        assert_eq!((done.total, done.files.len()), (15, 2));
        assert_eq!(done.files[0].0, KNOWN_FILE);
        assert_eq!(
            (done.files[1].1.library.as_deref(), done.files[1].1.state),
            (Some("BridgeShowHEVC_1080"), Some("done"))
        );
        let queue = t.table(1, 5).await.unwrap();
        assert_eq!((queue.total, queue.files.len()), (0, 0));
        let asked = tables.calls_sent();
        let Body::Json(text) = &asked[0].body else {
            panic!("no body")
        };
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap(),
            json!({"data": {"start": 0, "pageSize": 5, "filters": [], "sorts": [],
                            "opts": {"table": "table2"}}})
        );
    }

    /// A report's name says its job, its kind and its start: the name a busy worker's job gives
    /// itself (`job.fileId`) is the real sample of the form.
    #[test]
    fn a_report_s_name_says_its_job_kind_and_start() {
        let answer: Value = serde_json::from_str(&fixture("tdarr_nodes_busy_live.json")).unwrap();
        let busy = &workers(&answer)[0];
        let name = busy.raw["job"]["fileId"].as_str().unwrap();
        let read = report(name);
        assert_eq!(read.id, name);
        assert_eq!(
            (
                read.job.as_deref(),
                read.kind.as_deref(),
                read.version.as_deref()
            ),
            (Some("d99SYzi"), Some("transcode"), Some("3.09.00"))
        );
        assert_eq!(read.at, DateTime::from_timestamp_millis(1_795_471_357_941));
        // A name of another form is kept, with nothing read from it.
        let odd = report("  report.txt ");
        assert_eq!(
            (odd.id.as_str(), odd.job, odd.at),
            ("report.txt", None, None)
        );
        // A listing, newest first; what is no name is left out.
        let listed = reports(&json!([
            "QEdffjm()3.09.00()healthcheck()aaa()1795400000000.txt",
            name,
            {"name": "QEdffjm()3.09.00()transcode()bbb()1795300000000.txt"},
            7,
            "",
            null
        ]));
        let jobs: Vec<&str> = listed.iter().filter_map(|r| r.job.as_deref()).collect();
        assert_eq!(jobs, ["d99SYzi", "aaa", "bbb"]);
        assert!(reports(&json!({"error": "busy"})).is_empty());
    }

    /// The answers here are shaped after Tdarr's own API description (`tdarr_api_docs.json`):
    /// no real answer of these calls was recorded yet, except the table, whose rows are the
    /// recorded ones of another table.
    #[tokio::test]
    async fn its_reports_queue_history_and_resources_are_read_with_their_bodies() {
        let recorded = Recorded::new();
        let name = "QEdffjm()3.09.00()transcode()d99SYzi()1795471357941.txt";
        recorded.answer(Method::Post, REPORTS_PATH, 200, &json!([name]).to_string());
        recorded.answer(
            Method::Post,
            REPORT_PATH,
            200,
            r#"{"text": "line 1\nline 2", "isJobRunning": false, "jobReportExists": true}"#,
        );
        recorded.answer_body(
            Method::Post,
            TABLES_PATH,
            "table1",
            200,
            &fixture("tdarr_table_success.json"),
        );
        recorded.answer(
            Method::Post,
            RESOURCES_PATH,
            200,
            r#"{"process": {"uptime": 86400, "heapUsedMB": "512.5", "heapTotalMB": "1024"},
                "os": {"cpuPerc": "12.5", "memUsedGB": "8", "memTotalGB": "32"}}"#,
        );
        recorded.answer(
            Method::Post,
            SAVED_PATH,
            200,
            r#"{"buckets": [{"bucket": "2026-11-22", "space_saved": 1.5},
                            {"bucket": "2026-11-23", "space_saved": "2"}]}"#,
        );
        recorded.answer(
            Method::Post,
            VERDICTS_PATH,
            200,
            r#"{"buckets": [{"bucket": "2026-11-23", "tSuc": 5, "tErr": 1, "tNq": 2.0, "hSuc": 9, "hErr": 0},
                            {"tSuc": 1}]}"#,
        );
        let t = tdarr(recorded.clone());
        let listed = t.reports("QEdffjm").await.unwrap().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].job.as_deref(), Some("d99SYzi"));
        let text = t.report("QEdffjm", &listed[0]).await.unwrap().unwrap();
        assert_eq!(
            text,
            ReportText {
                text: "line 1\nline 2".to_string(),
                running: false,
                exists: true
            }
        );
        // A report whose name does not say its job is not asked for.
        assert_eq!(t.report("QEdffjm", &report("odd.txt")).await.unwrap(), None);

        // Its queue, in its own order, with how many it holds; kept until read again.
        assert!(t.queue().is_none());
        t.read_queue().await.unwrap();
        let queue = t.queue().unwrap();
        assert_eq!((queue.total, queue.files.len()), (15, 2));
        let first = &queue.files[0];
        assert_eq!(first.path, KNOWN_FILE);
        assert_eq!(
            (
                first.size,
                first.codec.as_deref(),
                first.resolution.as_deref(),
                first.bumped,
                first.hold_until,
                first.library.as_deref()
            ),
            (
                Some(2_021_176_200),
                Some("hevc"),
                Some("1080p"),
                false,
                None,
                Some("BridgeShowHEVC_1080")
            )
        );
        assert_eq!(
            first.added,
            DateTime::from_timestamp_millis(1_795_446_380_427)
        );

        // What its server uses now, in bytes and percent.
        let used = t.resources().await.unwrap().unwrap();
        assert_eq!(
            used,
            WorkerResources {
                cpu_percent: Some(12.5),
                memory_used: Some(8_589_934_592),
                memory_total: Some(34_359_738_368),
                process_memory: Some(537_395_200),
                process_memory_peak: Some(1_073_741_824),
                uptime_seconds: Some(86_400),
            }
        );
        // Its history, period by period; a period with no name is left out.
        let history = t.history().await.unwrap().unwrap();
        assert_eq!(
            history.saved,
            vec![
                SavedBucket {
                    bucket: "2026-11-22".to_string(),
                    saved_bytes: 1_610_612_736
                },
                SavedBucket {
                    bucket: "2026-11-23".to_string(),
                    saved_bytes: 2_147_483_648
                }
            ]
        );
        assert_eq!(
            history.verdicts,
            vec![VerdictBucket {
                bucket: "2026-11-23".to_string(),
                transcoded: 5,
                transcode_failed: 1,
                not_required: 2,
                healthy: 9,
                health_failed: 0
            }]
        );
        // Each question went with POST and the body its rule names, the key in a header.
        let sent: Vec<(String, Value)> = recorded
            .calls_sent()
            .iter()
            .map(|c| {
                assert_eq!(c.method, Method::Post);
                assert!(c.headers.iter().any(|(n, _)| n == "x-api-key"));
                let Body::Json(text) = &c.body else {
                    panic!("{:?}", c.body)
                };
                (
                    c.url.trim_start_matches(BASE).to_string(),
                    serde_json::from_str(text).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            sent,
            vec![
                (
                    REPORTS_PATH.to_string(),
                    json!({"data": {"footprintId": "QEdffjm"}})
                ),
                (
                    REPORT_PATH.to_string(),
                    json!({"data": {"footprintId": "QEdffjm", "jobId": "d99SYzi", "jobFileId": name}})
                ),
                (
                    TABLES_PATH.to_string(),
                    json!({"data": {"start": 0, "pageSize": QUEUE_SHOWN, "filters": [], "sorts": [], "opts": {"table": "table1"}}})
                ),
                (RESOURCES_PATH.to_string(), json!({"data": {}})),
                (SAVED_PATH.to_string(), json!({"data": {}})),
                (VERDICTS_PATH.to_string(), json!({"data": {}})),
            ]
        );

        // A report Tdarr does not have is answered with 400 and the same shape; any other
        // failure is an error, and so is an answer of another shape.
        let gone = Recorded::new();
        gone.answer(
            Method::Post,
            REPORT_PATH,
            400,
            r#"{"text": "", "isJobRunning": false, "jobReportExists": false}"#,
        );
        let missing = tdarr(gone).report("QEdffjm", &listed[0]).await.unwrap();
        assert!(missing.is_some_and(|m| !m.exists && m.text.is_empty()));
        let broken = Recorded::new();
        broken.answer(Method::Post, REPORT_PATH, 500, "{}");
        broken.answer(Method::Post, REPORTS_PATH, 200, r#"{"files": []}"#);
        broken.answer(Method::Post, SAVED_PATH, 200, r#"{"rows": []}"#);
        broken.answer(Method::Post, VERDICTS_PATH, 200, r#"{"buckets": []}"#);
        let t = tdarr(broken);
        assert!(t.report("QEdffjm", &listed[0]).await.is_err());
        assert!(t.reports("QEdffjm").await.is_err());
        assert!(t.history().await.is_err());
    }

    /// Every read Tdarr takes with POST passes with the body the adapter sends, and the same
    /// path with any other body is refused before anything leaves.
    #[tokio::test]
    async fn each_read_passes_with_its_own_body_and_no_other() {
        let recorded = Recorded::new();
        recorded.answer(Method::Post, BASE, 200, "{}");
        let out = out(recorded.clone());
        let ask = |path: &str, body: &Value| {
            OutRequest::post(format!("{BASE}{path}"), Body::Json(body.to_string()))
        };
        for (path, body) in [
            (
                TABLES_PATH,
                json!({"data": {"start": 0, "pageSize": 5, "filters": [], "sorts": [], "opts": {"table": "table4"}}}),
            ),
            (REPORTS_PATH, json!({"data": {"footprintId": "QEdffjm"}})),
            (
                REPORT_PATH,
                json!({"data": {"footprintId": "F", "jobId": "J", "jobFileId": "F()1()transcode()J()1.txt"}}),
            ),
            (SAVED_PATH, json!({"data": {}})),
            (VERDICTS_PATH, json!({"data": {}})),
            (RESOURCES_PATH, json!({"data": {}})),
        ] {
            assert!(out.send(ask(path, &body)).await.is_ok(), "{path} {body}");
        }
        let before = recorded.calls_sent().len();
        for (path, body) in [
            (TABLES_PATH, json!({"data": {"opts": {"table": "table7"}}})),
            (
                TABLES_PATH,
                json!({"data": {"opts": {"table": "table1", "updatedObj": {"bumped": true}}}}),
            ),
            (
                TABLES_PATH,
                json!({"data": {"opts": {"table": "table1", "setAll": true}}}),
            ),
            (TABLES_PATH, json!({"data": {"start": 0}})),
            (REPORTS_PATH, json!({"data": {}})),
            (
                REPORTS_PATH,
                json!({"data": {"footprintId": "F", "remove": true}}),
            ),
            (
                REPORT_PATH,
                json!({"data": {"footprintId": "F", "jobId": "J"}}),
            ),
            (SAVED_PATH, json!({"data": {"libraryId": "lib"}})),
            (VERDICTS_PATH, json!({})),
            (RESOURCES_PATH, json!({"data": {"reset": true}})),
        ] {
            let refused = out.send(ask(path, &body)).await;
            assert!(
                matches!(refused, Err(OutboundError::NotListed { .. })),
                "{path} {body}: {refused:?}"
            );
        }
        assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");
    }

    /// Every act goes in its one form, and only while the access is `act`: refused before
    /// anything leaves under `read`, sent and answered under `act`, and turned back again the
    /// moment the access is taken back.
    #[tokio::test]
    async fn each_act_goes_in_its_one_form_and_only_with_the_access() {
        let recorded = Recorded::new();
        recorded.answer(Method::Post, BASE, 200, r#""OK""#);
        recorded.answer(
            Method::Post,
            CANCEL_PATH,
            400,
            r#""Node missing, disconnected, or did not acknowledge""#,
        );
        let (t, sender) = with_sender(recorded.clone());
        let every = [
            WorkerAct::Limit {
                node: "TNUn37R".into(),
                kind: WorkerKind::TranscodeGpu,
                up: true,
            },
            WorkerAct::Limit {
                node: "TNUn37R".into(),
                kind: WorkerKind::HealthCpu,
                up: false,
            },
            WorkerAct::Pause {
                node: "TNUn37R".into(),
                paused: true,
            },
            WorkerAct::Cancel {
                node: "TNUn37R".into(),
                worker: "yearly-yak".into(),
            },
            WorkerAct::Requeue {
                path: KNOWN_FILE.into(),
            },
            WorkerAct::Scan {
                library: "BridgeShowHEVC_1080".into(),
                folder: "/media/processing/queue/shows/hevc_1080p".into(),
            },
            WorkerAct::Watch {
                library: "BridgeShowHEVC_1080".into(),
                folder: "/media/processing/queue/shows/hevc_1080p".into(),
                on: false,
            },
            WorkerAct::Flow {
                library: "BridgeShowHEVC_1080".into(),
                flow: "bridge_tv_hevc_1080_v1".into(),
            },
        ];
        for act in &every {
            let refused = t.act(act).await.unwrap_err();
            assert!(
                matches!(
                    refused,
                    EngineError::Outbound(OutboundError::NotAllowed { .. })
                ),
                "{act:?}: {refused:?}"
            );
        }
        assert!(recorded.calls_sent().is_empty(), "nothing left under read");
        let switch = sender.allowlist().switch("tdarr").unwrap();
        switch.set(crate::core::outbound::Access::Act);
        let mut answers = Vec::new();
        for act in &every {
            answers.push(t.act(act).await.unwrap());
        }
        // The worker says no in its own words; every other act was taken.
        assert_eq!(
            answers[3],
            Acted::Refused("Node missing, disconnected, or did not acknowledge".to_string())
        );
        assert!(
            answers
                .iter()
                .enumerate()
                .all(|(i, a)| i == 3 || *a == Acted::Done)
        );
        let sent: Vec<(String, Value)> = recorded
            .calls_sent()
            .iter()
            .map(|c| {
                let Body::Json(text) = &c.body else {
                    panic!("{:?}", c.body)
                };
                (
                    c.url.trim_start_matches(BASE).to_string(),
                    serde_json::from_str(text).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            sent,
            vec![
                (
                    LIMIT_PATH.to_string(),
                    json!({"data": {"nodeID": "TNUn37R", "process": "increase", "workerType": "transcodegpu"}})
                ),
                (
                    LIMIT_PATH.to_string(),
                    json!({"data": {"nodeID": "TNUn37R", "process": "decrease", "workerType": "healthcheckcpu"}})
                ),
                (
                    NODE_PATH.to_string(),
                    json!({"data": {"nodeID": "TNUn37R", "nodeUpdates": {"nodePaused": true}}})
                ),
                (
                    CANCEL_PATH.to_string(),
                    json!({"data": {"nodeID": "TNUn37R", "workerID": "yearly-yak", "cause": "user"}})
                ),
                (
                    REQUEUE_PATH.to_string(),
                    json!({"data": {"fileIds": [KNOWN_FILE], "updatedObj": {"TranscodeDecisionMaker": "Queued"}}})
                ),
                (
                    SCAN_PATH.to_string(),
                    json!({"data": {"scanConfig": {"dbID": "BridgeShowHEVC_1080", "mode": "scanFindNew", "arrayOrPath": "/media/processing/queue/shows/hevc_1080p"}}})
                ),
                (
                    WATCH_PATH.to_string(),
                    json!({"data": {"auto": false, "folder": "/media/processing/queue/shows/hevc_1080p", "dbID": "BridgeShowHEVC_1080", "status": false}})
                ),
                (
                    RECORDS_PATH.to_string(),
                    json!({"data": {"collection": "LibrarySettingsJSONDB", "mode": "update", "docID": "BridgeShowHEVC_1080", "obj": {"flowId": "bridge_tv_hevc_1080_v1"}}})
                ),
            ]
        );
        // A failure that is not the worker's no is an error.
        recorded.answer(Method::Post, &format!("{BASE}{SCAN_PATH}"), 500, "");
        assert!(t.act(&every[5]).await.is_err());
        // Taken back: refused again with the next call.
        switch.set(crate::core::outbound::Access::Read);
        let before = recorded.calls_sent().len();
        assert!(t.act(&every[0]).await.is_err());
        assert_eq!(recorded.calls_sent().len(), before);
    }

    /// Under `act` an act path passes in its form alone, and the paths that delete, restart,
    /// remove, upload or administer are never declared: refused with any method and any
    /// body, GET included where a GET changes something.
    #[tokio::test]
    async fn acting_never_reaches_what_deletes_restarts_or_administers() {
        let recorded = Recorded::new();
        recorded.answer(Method::Post, BASE, 200, r#""OK""#);
        recorded.answer(Method::Get, BASE, 200, "{}");
        let out = out(recorded.clone());
        out.allowlist()
            .switch("tdarr")
            .unwrap()
            .set(crate::core::outbound::Access::Act);
        let at = |path: &str| format!("{BASE}{path}");
        let post =
            |path: &str, body: Value| OutRequest::post(at(path), Body::Json(body.to_string()));
        // The same paths in other forms: more than the pause on a node, two files, other
        // fields set on a file, a fresh scan, a watch switched as if by the worker itself, the
        // record store's other collections and modes, a library update beyond its flow.
        for (path, body) in [
            (
                NODE_PATH,
                json!({"data": {"nodeID": "n", "nodeUpdates": {"nodePaused": true, "workerLimits": {}}}}),
            ),
            (
                NODE_PATH,
                json!({"data": {"nodeID": "n", "nodeUpdates": {"nodePaused": "yes"}}}),
            ),
            (
                REQUEUE_PATH,
                json!({"data": {"fileIds": ["/a", "/b"], "updatedObj": {"TranscodeDecisionMaker": "Queued"}}}),
            ),
            (
                REQUEUE_PATH,
                json!({"data": {"fileIds": ["/a"], "updatedObj": {"TranscodeDecisionMaker": "Transcode success"}}}),
            ),
            (
                REQUEUE_PATH,
                json!({"data": {"fileIds": ["/a"], "updatedObj": {"TranscodeDecisionMaker": "Queued", "file": "/b"}}}),
            ),
            (
                SCAN_PATH,
                json!({"data": {"scanConfig": {"dbID": "l", "mode": "scanFresh", "arrayOrPath": "/q"}}}),
            ),
            (
                WATCH_PATH,
                json!({"data": {"auto": true, "folder": "/q", "dbID": "l", "status": true}}),
            ),
            (
                LIMIT_PATH,
                json!({"data": {"nodeID": "n", "process": "set", "workerType": "transcodegpu"}}),
            ),
            (
                CANCEL_PATH,
                json!({"data": {"nodeID": "n", "workerID": "w", "cause": "other"}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": "LibrarySettingsJSONDB", "mode": "removeOne", "docID": "l"}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": "FileJSONDB", "mode": "update", "docID": "/a", "obj": {"flowId": "f"}}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": "LibrarySettingsJSONDB", "mode": "update", "docID": "l", "obj": {"flowId": "f", "folder": "/"}}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": "UsersJSONDB", "mode": "getAll"}}),
            ),
        ] {
            let refused = out.send(post(path, body.clone())).await;
            assert!(
                matches!(refused, Err(OutboundError::NotListed { .. })),
                "{path} {body}: {refused:?}"
            );
        }
        // What is never declared, whatever the method and the body.
        for path in [
            "/api/v2/delete-file",
            "/api/v2/bulk-delete-files",
            "/api/v2/delete-cache-file",
            "/api/v2/delete-unhealthy-files",
            "/api/v2/delete-job-report",
            "/api/v2/delete-job-reports",
            "/api/v2/delete-backup",
            "/api/v2/delete-plugin",
            "/api/v2/remove-library-files",
            "/api/v2/restart-server",
            "/api/v2/restart-node",
            "/api/v2/restart-ui",
            "/api/v2/stop-dedupe",
            "/api/v2/kill-worker",
            "/api/v2/disconnect-node",
            "/api/v2/set-all-status",
            "/api/v2/file/upload",
            "/api/v2/updater/relaunch",
            "/api/v2/stats/reset-job-statistics",
            "/api/v2/restore-config-history",
            "/api/v2/admin/register",
            "/api/v2/admin/reset-password",
            "/api/v2/admin/sso",
            "/api/v2/admin/sso/google",
            "/api/v2/admin/login-methods",
        ] {
            let bodies = [
                json!({"data": {}}),
                json!({"data": {"nodeID": "n", "nodeUpdates": {"nodePaused": true}}}),
                json!({"data": {"fileIds": ["/a"], "updatedObj": {"TranscodeDecisionMaker": "Queued"}}}),
            ];
            for body in bodies {
                for method in [Method::Post, Method::Put, Method::Delete] {
                    let req = OutRequest {
                        method,
                        url: at(path),
                        headers: Vec::new(),
                        body: Body::Json(body.to_string()),
                        timeout: None,
                        kind: crate::core::outbound::CallKind::Other,
                    };
                    let refused = out.send(req).await;
                    assert!(
                        matches!(refused, Err(OutboundError::NotListed { .. })),
                        "{} {path}: {refused:?}",
                        method.as_str()
                    );
                }
            }
        }
        // A GET that changes something is no read: refused like any write.
        for path in [
            "/api/v2/restart-ui",
            "/api/v2/stop-dedupe",
            "/api/v2/admin/sso",
        ] {
            let refused = out.send(OutRequest::get(at(path))).await;
            assert!(
                matches!(refused, Err(OutboundError::NotListed { .. })),
                "GET {path}: {refused:?}"
            );
        }
        assert!(recorded.calls_sent().is_empty(), "nothing was sent");
        // A GET that reads still passes, also one that only shares a beginning with a barred
        // path.
        for path in ["/api/v2/get-nodes", "/api/v2/admin", "/api/v2/restart-uix"] {
            assert!(out.send(OutRequest::get(at(path))).await.is_ok(), "{path}");
        }
    }

    /// The record store has one path for reading and for writing: only its reading modes are
    /// listed as reads, and nothing else that is not a GET reaches the worker. A file's record
    /// removed is an act, refused under `read`: its rule cannot tell an owned library's file.
    #[tokio::test]
    async fn nothing_but_its_two_reads_is_sent_with_post() {
        let recorded = records();
        let out = out(recorded.clone());
        let ask = |path: &str, body: Value| {
            OutRequest::post(format!("{BASE}{path}"), Body::Json(body.to_string()))
        };
        for mode in ["insert", "update", "removeOne", "removeAll", ""] {
            for collection in [FILES, LIBRARIES, FLOWS, STATISTICS] {
                let refused = out
                    .send(ask(
                        RECORDS_PATH,
                        json!({"data": {"collection": collection, "mode": mode, "docID": "/q/a.mkv"}}),
                    ))
                    .await;
                if (mode, collection) == (REMOVE_MODE, FILES) {
                    assert!(
                        matches!(refused, Err(OutboundError::NotAllowed { .. })),
                        "{mode} {collection}: {refused:?}"
                    );
                    continue;
                }
                assert!(
                    matches!(refused, Err(OutboundError::NotListed { .. })),
                    "{mode} {collection}: {refused:?}"
                );
            }
        }
        for path in [
            "/api/v2/delete-file",
            "/api/v2/scan-files",
            "/api/v2/update-node",
            "/api/v2/cruddb/",
            "/api/v2/client/status-tables/1",
            STATUS_PATH,
        ] {
            let refused = out
                .send(ask(path, json!({"data": {"mode": "getAll"}})))
                .await;
            assert!(
                matches!(refused, Err(OutboundError::NotListed { .. })),
                "{path}: {refused:?}"
            );
        }
        for request in [
            OutRequest::put(format!("{BASE}{RECORDS_PATH}"), Body::Json("{}".into())),
            OutRequest::delete(format!("{BASE}{RECORDS_PATH}")),
        ] {
            assert!(out.send(request).await.is_err());
        }
        assert!(recorded.seen.lock().unwrap().is_empty(), "nothing was sent");
        // The worker's acts are listed, and its access is `read` until the owner allows more.
        // Every action has one call; writing a flow has a second one, which copies the plugins.
        let acts = calls().acts;
        assert_eq!(acts.len(), ACTIONS.len() + 1);
        for action in ACTIONS {
            let calls = acts.iter().filter(|a| a.action == action.id).count();
            let expected = if action.id == "flow-write" { 2 } else { 1 };
            assert_eq!(calls, expected, "{}", action.id);
        }
        let switch = out
            .allowlist()
            .switch("tdarr")
            .expect("the worker has acts");
        assert_eq!(switch.get(), crate::core::outbound::Access::Read);
        // The reads pass.
        assert!(
            out.send(ask(
                RECORDS_PATH,
                json!({"data": {"collection": STATISTICS, "mode": "getAll"}})
            ))
            .await
            .is_ok()
        );
        assert_eq!(recorded.methods_seen(), vec![Method::Post]);
    }

    /// The controller's acts, each in its one form and only with its own action's access: a flow
    /// and a library written whole (inserted or updated) or removed, a file handed to a library,
    /// a file's record removed. Each takes Singularr's ids alone, and the worker's own folder
    /// watching and flow take every library but Singularr's.
    #[tokio::test]
    async fn the_controller_s_acts_take_singularr_s_ids_alone() {
        use crate::core::outbound::Access;
        let recorded = Recorded::new();
        recorded.answer(Method::Post, BASE, 200, r#""OK""#);
        let (t, sender) = with_sender(recorded.clone());
        let flow = json!({"_id": "singularr-convert", "name": "Convert (Singularr)",
                          "flowPlugins": [], "flowEdges": []});
        let library = json!({"_id": "singularr-convert-plex", "name": "Convert (Singularr)",
                             "folder": "/q/convert", "flowId": "singularr-convert"});
        let queued = "/q/convert/20261127T193000Z-1a2b3c4d/a.mkv";
        let every = [
            WorkerAct::FlowWrite {
                id: "singularr-convert".into(),
                document: flow.clone(),
                insert: true,
            },
            WorkerAct::FlowWrite {
                id: "singularr-convert".into(),
                document: flow.clone(),
                insert: false,
            },
            WorkerAct::LibraryWrite {
                id: "singularr-convert-plex".into(),
                document: library.clone(),
                insert: true,
            },
            WorkerAct::FlowRemove {
                id: "singularr-convert".into(),
            },
            WorkerAct::LibraryRemove {
                id: "singularr-convert-plex".into(),
            },
            WorkerAct::Enqueue {
                library: "singularr-convert-plex".into(),
                paths: vec![queued.into()],
            },
            WorkerAct::RecordRemove {
                path: queued.into(),
            },
            WorkerAct::PluginSync,
        ];
        let not_allowed = |r: &Result<Acted, EngineError>| {
            matches!(
                r,
                Err(EngineError::Outbound(OutboundError::NotAllowed { .. }))
            )
        };
        // Under read nothing leaves.
        for act in &every {
            assert!(not_allowed(&t.act(act).await), "{act:?}");
        }
        assert!(recorded.calls_sent().is_empty());
        // Each passes with its own action's access, and that access lets no other through.
        let switch = sender.allowlist().switch("tdarr").unwrap();
        for act in &every {
            switch.set_actions([act.word()]);
            for other in every.iter().filter(|o| o.word() != act.word()) {
                assert!(
                    not_allowed(&t.act(other).await),
                    "{} lets {} through",
                    act.word(),
                    other.word()
                );
            }
            assert_eq!(t.act(act).await.unwrap(), Acted::Done, "{act:?}");
        }
        let sent: Vec<(String, Value)> = recorded
            .calls_sent()
            .iter()
            .map(|c| {
                let Body::Json(text) = &c.body else {
                    panic!("{:?}", c.body)
                };
                (
                    c.url.trim_start_matches(BASE).to_string(),
                    serde_json::from_str(text).unwrap(),
                )
            })
            .collect();
        let records = RECORDS_PATH.to_string();
        assert_eq!(
            sent,
            vec![
                (
                    records.clone(),
                    json!({"data": {"collection": FLOWS, "mode": "insert", "docID": "singularr-convert", "obj": flow}})
                ),
                (
                    records.clone(),
                    json!({"data": {"collection": FLOWS, "mode": "update", "docID": "singularr-convert", "obj": flow}})
                ),
                (
                    records.clone(),
                    json!({"data": {"collection": LIBRARIES, "mode": "insert", "docID": "singularr-convert-plex", "obj": library}})
                ),
                (
                    records.clone(),
                    json!({"data": {"collection": FLOWS, "mode": "removeOne", "docID": "singularr-convert"}})
                ),
                (
                    records.clone(),
                    json!({"data": {"collection": LIBRARIES, "mode": "removeOne", "docID": "singularr-convert-plex"}})
                ),
                (
                    SCAN_PATH.to_string(),
                    json!({"data": {"scanConfig": {"dbID": "singularr-convert-plex", "mode": "scanFolderWatcher", "arrayOrPath": [queued]}}})
                ),
                (
                    records,
                    json!({"data": {"collection": FILES, "mode": "removeOne", "docID": queued}})
                ),
                (SYNC_PATH.to_string(), json!({"data": {}})),
            ]
        );

        // Under act the same paths in other forms are refused before anything leaves.
        switch.set(Access::Act);
        let before = recorded.calls_sent().len();
        let post = |path: &str, body: &Value| {
            OutRequest::post(format!("{BASE}{path}"), Body::Json(body.to_string()))
        };
        for (path, body) in [
            // The nodes' plugins with anything beside.
            (SYNC_PATH, json!({"data": {"nodeID": "n"}})),
            // A write under an id that is not Singularr's, or of a document whose own id is not.
            (
                RECORDS_PATH,
                json!({"data": {"collection": FLOWS, "mode": "insert", "docID": "bridge_flow", "obj": {"_id": "bridge_flow"}}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": FLOWS, "mode": "update", "docID": "singularr-a", "obj": {"_id": "bridge_flow"}}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": FLOWS, "mode": "update", "docID": "singularr-a", "obj": {"name": "no id"}}}),
            ),
            // The prefix alone is no id of Singularr's.
            (
                RECORDS_PATH,
                json!({"data": {"collection": FLOWS, "mode": "insert", "docID": "singularr-", "obj": {"_id": "singularr-"}}}),
            ),
            // A library of Singularr's that runs a flow that is not.
            (
                RECORDS_PATH,
                json!({"data": {"collection": LIBRARIES, "mode": "insert", "docID": "singularr-a-plex", "obj": {"_id": "singularr-a-plex", "flowId": "bridge_flow"}}}),
            ),
            // Another mode, another collection, more than the document.
            (
                RECORDS_PATH,
                json!({"data": {"collection": FLOWS, "mode": "removeAll", "docID": "singularr-a"}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": STATISTICS, "mode": "update", "docID": "singularr-a", "obj": {"_id": "singularr-a"}}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": FLOWS, "mode": "insert", "docID": "singularr-a", "obj": {"_id": "singularr-a"}, "filters": []}}),
            ),
            // A removal of a library that is not Singularr's, or one with a document.
            (
                RECORDS_PATH,
                json!({"data": {"collection": LIBRARIES, "mode": "removeOne", "docID": "jGVfjOD1m"}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": LIBRARIES, "mode": "removeOne", "docID": "singularr-a-plex", "obj": {}}}),
            ),
            // Every file's record, or one with more than its path.
            (
                RECORDS_PATH,
                json!({"data": {"collection": FILES, "mode": "removeAll"}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": FILES, "mode": "removeOne", "docID": "/q/a.mkv", "filters": []}}),
            ),
            // Files handed to a library that is not Singularr's, two at once, a path as text, a
            // fresh scan.
            (
                SCAN_PATH,
                json!({"data": {"scanConfig": {"dbID": "BridgeShowHEVC_1080", "mode": "scanFolderWatcher", "arrayOrPath": ["/q/a.mkv"]}}}),
            ),
            (
                SCAN_PATH,
                json!({"data": {"scanConfig": {"dbID": "singularr-a-plex", "mode": "scanFolderWatcher", "arrayOrPath": ["/q/a.mkv", "/q/b.mkv"]}}}),
            ),
            (
                SCAN_PATH,
                json!({"data": {"scanConfig": {"dbID": "singularr-a-plex", "mode": "scanFolderWatcher", "arrayOrPath": "/q/a.mkv"}}}),
            ),
            (
                SCAN_PATH,
                json!({"data": {"scanConfig": {"dbID": "singularr-a-plex", "mode": "scanFresh", "arrayOrPath": "/q"}}}),
            ),
            // The worker's own scan, folder watching and flow on a library of Singularr's, and
            // one of Singularr's flows put on another library.
            (
                SCAN_PATH,
                json!({"data": {"scanConfig": {"dbID": "singularr-a-plex", "mode": "scanFindNew", "arrayOrPath": "/q"}}}),
            ),
            (
                WATCH_PATH,
                json!({"data": {"auto": false, "folder": "/q", "dbID": "singularr-a-plex", "status": true}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": LIBRARIES, "mode": "update", "docID": "singularr-a-plex", "obj": {"flowId": "bridge_flow"}}}),
            ),
            (
                RECORDS_PATH,
                json!({"data": {"collection": LIBRARIES, "mode": "update", "docID": "jGVfjOD1m", "obj": {"flowId": "singularr-a"}}}),
            ),
        ] {
            let refused = sender.send(post(path, &body)).await;
            assert!(
                matches!(refused, Err(OutboundError::NotListed { .. })),
                "{path} {body}: {refused:?}"
            );
        }
        assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");

        // A document by its id, read with getById under any access: whole when Tdarr holds it,
        // absent when it answers nothing.
        let reads = Recorded::new();
        reads.answer_body(Method::Post, RECORDS_PATH, FLOWS, 200, &flow.to_string());
        reads.answer_body(Method::Post, RECORDS_PATH, LIBRARIES, 200, "");
        let t = tdarr(reads.clone());
        assert_eq!(
            t.document(DocumentKind::Flow, "singularr-convert")
                .await
                .unwrap(),
            DocumentAnswer::Known(flow.clone())
        );
        assert_eq!(
            t.document(DocumentKind::Library, "singularr-convert-plex")
                .await
                .unwrap(),
            DocumentAnswer::Absent
        );
        let asked: Vec<Value> = reads
            .calls_sent()
            .iter()
            .map(|c| {
                let Body::Json(text) = &c.body else {
                    panic!("{:?}", c.body)
                };
                serde_json::from_str(text).unwrap()
            })
            .collect();
        assert_eq!(
            asked,
            vec![
                json!({"data": {"collection": FLOWS, "mode": "getById", "docID": "singularr-convert"}}),
                json!({"data": {"collection": LIBRARIES, "mode": "getById", "docID": "singularr-convert-plex"}}),
            ]
        );
        // `null` and an empty document are no document. Another document, or a list, is no
        // answer.
        for (body, absent) in [
            ("null", true),
            ("{}", true),
            (r#"{"_id": "bridge_flow"}"#, false),
            ("[]", false),
        ] {
            let odd = Recorded::new();
            odd.answer(Method::Post, RECORDS_PATH, 200, body);
            let answer = tdarr(odd)
                .document(DocumentKind::Flow, "singularr-convert")
                .await;
            if absent {
                assert_eq!(answer.unwrap(), DocumentAnswer::Absent, "{body}");
            } else {
                assert!(answer.is_err(), "{body}: {answer:?}");
            }
        }
    }
}
