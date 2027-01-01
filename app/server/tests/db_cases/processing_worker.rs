//! The processing worker: its changes as acts sent once for their key, its reads, its page, a key granted processing.
use super::*;

/// The worker's changes are the owner's, each only while Singularr may act on the worker: under
/// read access every route answers 403 `singularr.not_allowed` and nothing at all is asked of
/// the worker. Under write access each change is an act of the outbox: it goes in its one form,
/// its answer names its act and it is journaled.
#[tokio::test]
async fn the_worker_is_changed_by_the_owner_only_with_write_access() {
    let Some(t) = TestDb::new("worker_acts").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_worker(&recorded);
    let out = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &[("TDARR_URL", TDARR)], &out);
    let app = routes::router(st.clone());
    let worker = st.engines.processor("tdarr").unwrap().clone();
    processing::pass(&t.pool, &worker, processing::Read::Whole)
        .await
        .unwrap();
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let at = |path: &str| format!("/api/v1/processing/workers/tdarr{path}");
    // The calls that would change something in the worker, with their bodies: every POST that
    // is none of its reads (its record store in a reading mode, a table, its plugin list).
    let changes = |recorded: &Recorded| -> Vec<(String, serde_json::Value)> {
        recorded
            .calls_sent()
            .iter()
            .filter(|c| c.method == Method::Post)
            .filter_map(|c| {
                let Sent::Json(text) = &c.body else {
                    return None;
                };
                let body: serde_json::Value = serde_json::from_str(text).ok()?;
                if matches!(body["data"]["mode"].as_str(), Some("getAll" | "getById"))
                    || body["data"]["opts"].is_object()
                    || c.url.ends_with("/api/v2/search-flow-plugins")
                {
                    return None;
                }
                Some((c.url.trim_start_matches(TDARR).to_string(), body))
            })
            .collect()
    };
    let queue_file =
        "/media/processing/queue/shows/hevc_1080p/Show (2020)/Season 01/Show - S01E01.mkv";
    let every: Vec<(String, Option<String>)> = vec![
        (
            at("/nodes/TNUn37R/limits"),
            Some(json!({"kind": "transcodeGpu", "to": 6}).to_string()),
        ),
        (
            at("/nodes/TNUn37R/pause"),
            Some(json!({"paused": true}).to_string()),
        ),
        (at("/nodes/TNUn37R/workers/yearly-yak/cancel"), None),
        (
            at("/requeue"),
            Some(json!({"path": queue_file}).to_string()),
        ),
        (at("/libraries/BridgeShowHEVC_1080/scan"), None),
        (
            at("/libraries/BridgeShowHEVC_1080/watch"),
            Some(json!({"on": false}).to_string()),
        ),
        (
            at("/libraries/BridgeShowHEVC_1080/flow"),
            Some(json!({"flow": "bridge_movie_hevc_1080_v1"}).to_string()),
        ),
    ];

    // Read access: every route says so, and nothing is asked of the worker, not even a read.
    let before = recorded.calls_sent().len();
    // Each refusal names its route's own action.
    let labels = [
        "Change worker limits",
        "Pause and resume nodes",
        "Cancel a worker's file",
        "Requeue a file",
        "Scan a library",
        "Switch folder watching",
        "Assign a flow to a library",
    ];
    for ((path, body), label) in every.iter().zip(labels) {
        let (status, content_type, problem) =
            call(&app, "POST", path, &session, body.as_deref()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {problem}");
        assert!(content_type.starts_with("application/problem+json"));
        assert_eq!(
            (&problem["code"], &problem["detail"]),
            (
                &json!("singularr.not_allowed"),
                &json!(format!("{label} is read-only on Tdarr."))
            ),
            "{path}"
        );
    }
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");

    // Write access. A key granted every area but `processing` changes nothing.
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "tdarr",
            Access::Act,
        )
        .await
        .unwrap();
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let admin = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "everything".into(),
            grants: all_but(&[Area::Processing]),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", admin.secret);
    let with_key: [(&str, &str); 1] = [("authorization", bearer.as_str())];
    for (path, body) in &every {
        let (status, _, problem) = call(&app, "POST", path, &with_key, body.as_deref()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {problem}");
        assert_ne!(problem["code"], "singularr.not_allowed", "{path}");
    }
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");
    let after_access = core_store::latest_event_id(&t.pool).await.unwrap();

    // What cannot be asked: an unknown kind, a limit out of range, a node, a library or a
    // flow the worker does not have, a busy worker that is not busy, a file in no library.
    for (path, body, expected) in [
        (
            at("/nodes/TNUn37R/limits"),
            Some(json!({"kind": "gpu", "to": 2})),
            StatusCode::BAD_REQUEST,
        ),
        (
            at("/nodes/TNUn37R/limits"),
            Some(json!({"kind": "transcodeGpu", "to": 33})),
            StatusCode::BAD_REQUEST,
        ),
        (
            at("/nodes/gone/limits"),
            Some(json!({"kind": "transcodeGpu", "to": 2})),
            StatusCode::NOT_FOUND,
        ),
        (
            at("/nodes/TNUn37R/workers/yearly-yak/cancel"),
            None,
            StatusCode::NOT_FOUND,
        ),
        (at("/libraries/gone/scan"), None, StatusCode::NOT_FOUND),
        (
            at("/libraries/BridgeShowHEVC_1080/flow"),
            Some(json!({"flow": "gone"})),
            StatusCode::BAD_REQUEST,
        ),
        (
            at("/requeue"),
            Some(json!({"path": "/media/movies/A (2001)/a.mkv"})),
            StatusCode::BAD_REQUEST,
        ),
        (at("/requeue"), Some(json!({})), StatusCode::BAD_REQUEST),
        (
            "/api/v1/processing/workers/bridge/requeue".to_string(),
            Some(json!({"path": queue_file})),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let body = body.map(|b| b.to_string());
        let (status, _, problem) = call(&app, "POST", &path, &session, body.as_deref()).await;
        assert_eq!(status, expected, "{path}: {problem}");
    }
    assert!(changes(&recorded).is_empty(), "nothing was changed");

    // Each act, as the owner: the limit moves from 4 to 6 in two steps.
    let acts_running = acts_runtime(&st);
    let mut answers = Vec::new();
    for (path, body) in &every {
        if path.ends_with("/cancel") {
            continue;
        }
        let (status, _, answer) = call(&app, "POST", path, &session, body.as_deref()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        answers.push(answer);
    }
    assert_eq!(
        (
            &answers[0]["act"],
            &answers[0]["service"],
            &answers[0]["steps"]
        ),
        (&json!("limits"), &json!("tdarr"), &json!(2))
    );
    assert!(answers.iter().all(|a| a["act_id"].is_i64()), "{answers:?}");
    let sent = changes(&recorded);
    let paths: Vec<&str> = sent.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/api/v2/alter-worker-limit",
            "/api/v2/alter-worker-limit",
            "/api/v2/update-node",
            "/api/v2/bulk-update-files",
            "/api/v2/scan-files",
            "/api/v2/toggle-folder-watch",
            "/api/v2/cruddb",
        ]
    );
    assert_eq!(
        sent[0].1,
        json!({"data": {"nodeID": "TNUn37R", "process": "increase", "workerType": "transcodegpu"}})
    );
    assert_eq!(
        sent[6].1,
        json!({"data": {"collection": "LibrarySettingsJSONDB", "mode": "update", "docID": "BridgeShowHEVC_1080", "obj": {"flowId": "bridge_movie_hevc_1080_v1"}}})
    );
    // Each change the worker took is one event, by the owner, about the worker.
    let events = core_store::events_after(&t.pool, after_access, 100)
        .await
        .unwrap();
    let changed: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "processing_worker_changed")
        .collect();
    assert_eq!(changed.len(), 6);
    assert!(changed.iter().all(|e| e.actor == "user:owner@example.com"
        && e.subject_type == "engine"
        && e.subject_id == "tdarr"));
    assert_eq!(
        (
            &changed[0].body["act"],
            &changed[0].body["from"],
            &changed[0].body["to"],
            &changed[0].body["steps"],
            &changed[0].body["node_name"]
        ),
        (
            &json!("limits"),
            &json!(4),
            &json!(6),
            &json!(2),
            &json!("Tdarr-Node-5090")
        )
    );
    assert_eq!(
        (
            &changed[5].body["act"],
            &changed[5].body["library_name"],
            &changed[5].body["flow_name"],
            &changed[5].body["from"]
        ),
        (
            &json!("flow"),
            &json!("TV - Bridge HEVC 1080p"),
            &json!("Bridge Movie HEVC 1080p (SHH)"),
            &json!("bridge_tv_hevc_1080_v1")
        )
    );
    // The worker says no in its own words: nothing is journaled.
    recorded.answer(
        Method::Post,
        &format!("{TDARR}/api/v2/update-node"),
        400,
        r#""Node missing, disconnected, or did not acknowledge""#,
    );
    let (status, _, refused) = call(
        &app,
        "POST",
        &at("/nodes/TNUn37R/pause"),
        &session,
        Some(r#"{"paused": false}"#),
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["code"], "singularr.refused");
    assert!(
        refused["detail"]
            .as_str()
            .is_some_and(|d| d.starts_with("Tdarr refused the change")),
        "{refused}"
    );
    assert!(refused["act"].is_i64(), "{refused}");
    let later = core_store::events_after(&t.pool, after_access, 100)
        .await
        .unwrap();
    assert_eq!(
        later
            .iter()
            .filter(|e| e.kind == "processing_worker_changed")
            .count(),
        6
    );
    t.drop_db().await;
}

/// Each change of the worker is an act of the outbox. Two posts with one key send it once. One
/// without a clear answer is read: a limit and a cancel the reads do not find fail, never sent
/// again. A requeue and a scan wait for the owner. A pause, folder watching and a flow are sent
/// again. A second change of the same thing asking something else answers 409 while the first
/// is open. An act whose access is taken back before its send fails with nothing sent.
#[tokio::test]
async fn each_worker_change_is_an_act_sent_once_for_its_key() {
    let Some(t) = TestDb::new("worker_outbox").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    use singularr::processing::worker_acts::Change;
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_worker(&recorded);
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &fixture("tdarr_nodes_busy_live.json"),
    );
    let out = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &[("TDARR_URL", TDARR)], &out);
    let app = routes::router(st.clone());
    let worker = st.engines.processor("tdarr").unwrap().clone();
    processing::pass(&t.pool, &worker, processing::Read::Whole)
        .await
        .unwrap();
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "tdarr",
            Access::Act,
        )
        .await
        .unwrap();
    let at = |path: &str| format!("/api/v1/processing/workers/tdarr{path}");
    let queue_file =
        "/media/processing/queue/shows/hevc_1080p/Show (2020)/Season 01/Show - S01E01.mkv";
    // Each change: its action, its route and body, the call it makes.
    let every: [(&str, String, Option<String>, &str); 7] = [
        (
            "limits",
            at("/nodes/TNUn37R/limits"),
            Some(json!({"kind": "transcodeGpu", "to": 5}).to_string()),
            "/api/v2/alter-worker-limit",
        ),
        (
            "pause",
            at("/nodes/TNUn37R/pause"),
            Some(json!({"paused": true}).to_string()),
            "/api/v2/update-node",
        ),
        (
            "cancel",
            at("/nodes/TNUn37R/workers/yearly-yak/cancel"),
            None,
            "/api/v2/cancel-worker-item",
        ),
        (
            "requeue",
            at("/requeue"),
            Some(json!({"path": queue_file}).to_string()),
            "/api/v2/bulk-update-files",
        ),
        (
            "scan",
            at("/libraries/BridgeShowHEVC_1080/scan"),
            None,
            "/api/v2/scan-files",
        ),
        (
            "watch",
            at("/libraries/BridgeShowHEVC_1080/watch"),
            Some(json!({"on": false}).to_string()),
            "/api/v2/toggle-folder-watch",
        ),
        (
            "flow",
            at("/libraries/BridgeShowHEVC_1080/flow"),
            Some(json!({"flow": "bridge_movie_hevc_1080_v1"}).to_string()),
            "/api/v2/cruddb",
        ),
    ];
    // The calls that change something at one path: none of the worker's reads.
    let changed = |endpoint: &str| {
        recorded
            .calls_sent()
            .iter()
            .filter(|c| c.method == Method::Post && c.url.ends_with(endpoint))
            .filter(|c| {
                let Sent::Json(text) = &c.body else {
                    return true;
                };
                let body: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
                !matches!(body["data"]["mode"].as_str(), Some("getAll" | "getById"))
                    && !body["data"]["opts"].is_object()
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
    // Two posts with one key: one act, one call.
    let acts_running = acts_runtime(&st);
    for (action, path, body, endpoint) in &every {
        let key = format!("{action}-1");
        let headers = [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key.as_str()),
        ];
        let (status, _, first) = call(&app, "POST", path, &headers, body.as_deref()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {first}");
        let (status, _, again) = call(&app, "POST", path, &headers, body.as_deref()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {again}");
        assert_eq!(
            (&first["act"], &first["service"], &again["act_id"]),
            (&json!(action), &json!("tdarr"), &first["act_id"]),
            "{path}"
        );
        assert_eq!(changed(endpoint), 1, "{path}: one call for two posts");
    }
    // Without a clear answer: each is unconfirmed, then read.
    let mut unclear = Vec::new();
    for (action, path, body, endpoint) in &every {
        recorded.fail_once(
            Method::Post,
            &format!("{TDARR}{endpoint}"),
            "connection reset by peer",
        );
        let key = format!("{action}-2");
        let headers = [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key.as_str()),
        ];
        let (status, _, problem) = call(&app, "POST", path, &headers, body.as_deref()).await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{path}: {problem}");
        assert_eq!(problem["code"], "singularr.unconfirmed", "{path}");
        unclear.push(problem["act"].as_i64().unwrap());
    }
    // A second change of the node's limit asking another number, while the first is open: busy.
    let (status, _, busy) = call(
        &app,
        "POST",
        &at("/nodes/TNUn37R/limits"),
        &[("x-auth-request-email", "owner@example.com")],
        Some(&json!({"kind": "transcodeGpu", "to": 7}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert_eq!(
        (&busy["code"], &busy["act"]),
        (&json!("singularr.busy"), &json!(unclear[0]))
    );
    acts_running.stop().await;
    // Every read, at once. The node's limit is still 4 and the worker is still on its job: those
    // fail, never sent again. Nothing reads a requeue or a scan. The others are sent again.
    deliver_acts(&st).await;
    let mut ends = Vec::new();
    for id in &unclear {
        let act = act_of(*id).await;
        ends.push((act.action, act.state, act.error));
    }
    let end = |action: &str, state: &str, error: Option<&str>| {
        (
            action.to_string(),
            state.to_string(),
            error.map(str::to_string),
        )
    };
    assert_eq!(
        ends,
        [
            end("limits", "failed", Some("Not changed")),
            end("pause", "confirmed", None),
            end("cancel", "failed", Some("Still running")),
            end("requeue", "unknown", Some("No clear answer")),
            end("scan", "unknown", Some("No clear answer")),
            end("watch", "confirmed", None),
            end("flow", "confirmed", None),
        ]
    );
    let sends: Vec<usize> = every
        .iter()
        .map(|(_, _, _, endpoint)| changed(endpoint))
        .collect();
    assert_eq!(
        sends,
        [2, 3, 2, 2, 2, 3, 3],
        "sent again only when harmless"
    );
    // Enqueued while the worker may be changed, its access taken back before the send: each fails,
    // nothing is asked of the worker.
    let outbox = st.outbox();
    let other_file =
        "/media/processing/queue/shows/hevc_1080p/Show (2020)/Season 01/Show - S01E02.mkv";
    let changes = [
        Change::limits(
            "tdarr",
            "TNUn37R",
            "Tdarr-Node-5090",
            singularr::engines::WorkerKind::TranscodeGpu,
            4,
            5,
        ),
        Change::pause("tdarr", "TNUn37R", "Tdarr-Node-5090", true),
        Change::cancel(
            "tdarr",
            "TNUn37R",
            Some("Tdarr-Node-5090"),
            "yearly-yak",
            None,
            None,
        ),
        Change::requeue(
            "tdarr",
            other_file,
            "BridgeShowHEVC_1080",
            "TV - Bridge HEVC 1080p",
            None,
        ),
        // The unknown scan of the TV library waits for the owner and holds its key: this scan is
        // of the movies.
        Change::scan(
            "tdarr",
            "BridgeMovHEVC_1080",
            "Movies - Bridge HEVC 1080p",
            "/media/processing/queue/movies/hevc_1080p",
        ),
        Change::watch(
            "tdarr",
            "BridgeShowHEVC_1080",
            "TV - Bridge HEVC 1080p",
            "/media/processing/queue/shows/hevc_1080p",
            false,
        ),
        Change::flow(
            "tdarr",
            "BridgeShowHEVC_1080",
            "TV - Bridge HEVC 1080p",
            "bridge_movie_hevc_1080_v1",
            "Bridge Movie HEVC 1080p (SHH)",
            None,
            None,
        ),
    ];
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let mut held = Vec::new();
    for (i, change) in changes.into_iter().enumerate() {
        let mut new = change.act("tdarr", "Tdarr", "user:owner@example.com");
        new.key = format!("api:user:owner@example.com:held-{i}");
        held.push(outbox.enqueue(&mut tx, new).await.unwrap().into_act().id);
    }
    tx.commit().await.unwrap();
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "tdarr",
            Access::Read,
        )
        .await
        .unwrap();
    let before = recorded.calls_sent().len();
    deliver_acts(&st).await;
    for id in held {
        let act = act_of(id).await;
        assert_eq!(
            (act.state.as_str(), act.error_class.as_deref(), act.attempts),
            ("failed", Some("access"), 0),
            "{}",
            act.action
        );
    }
    assert_eq!(recorded.calls_sent().len(), before, "nothing was asked");
    t.drop_db().await;
}

/// The calls that changed something at one path of Tdarr: none of its reads.
fn tdarr_changes(recorded: &Recorded, endpoint: &str) -> usize {
    recorded
        .calls_sent()
        .iter()
        .filter(|c| c.method == Method::Post && c.url.ends_with(endpoint))
        .filter(|c| {
            let Sent::Json(text) = &c.body else {
                return true;
            };
            let body: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
            !matches!(body["data"]["mode"].as_str(), Some("getAll" | "getById"))
                && !body["data"]["opts"].is_object()
        })
        .count()
}

/// A key names its change, however Tdarr moved on since: a limit, a flow and a cancel asked again
/// under their keys after they took place are those changes: no 422, no 404. Without a key, on,
/// off, on are three changes. A cancel whose worker moved to another job before its send fails
/// before anything goes out. The open key of each of the seven joins a second ask while open.
#[tokio::test]
async fn a_key_names_its_change_however_tdarr_moved_on() {
    let Some(t) = TestDb::new("worker_keys").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbox::Enqueued;
    use singularr::processing::worker_acts::Change;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = tdarr_worker(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let at = |path: &str| format!("/api/v1/processing/workers/tdarr{path}");
    let keyed = |key: &'static str| {
        [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key),
        ]
    };
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let limits = json!({"kind": "transcodeGpu", "to": 5}).to_string();
    let flow = json!({"flow": "bridge_movie_hevc_1080_v1"}).to_string();
    let cancel = at("/nodes/TNUn37R/workers/yearly-yak/cancel");
    let acts_running = acts_runtime(&st);
    let mut first = Vec::new();
    for (path, body, key) in [
        (
            at("/nodes/TNUn37R/limits"),
            Some(limits.as_str()),
            "k-limits",
        ),
        (
            at("/libraries/BridgeShowHEVC_1080/flow"),
            Some(flow.as_str()),
            "k-flow",
        ),
        (cancel.clone(), None, "k-cancel"),
    ] {
        let (status, _, answer) = call(&app, "POST", &path, &keyed(key), body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        first.push((path, body, key, answer["act_id"].clone()));
    }
    // Tdarr moved on: the limit is 5, the flow is set, the worker is idle.
    tdarr_as(
        &recorded,
        5,
        false,
        "d99SYzi",
        true,
        "bridge_movie_hevc_1080_v1",
    );
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &fixture("tdarr_nodes_idle.json"),
    );
    for (path, body, key, act_id) in &first {
        let (status, _, again) = call(&app, "POST", path, &keyed(key), *body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {again}");
        assert_eq!(&again["act_id"], act_id, "{path}");
    }
    assert_eq!(
        (
            tdarr_changes(&recorded, "/api/v2/alter-worker-limit"),
            tdarr_changes(&recorded, "/api/v2/cruddb"),
            tdarr_changes(&recorded, "/api/v2/cancel-worker-item")
        ),
        (1, 1, 1),
        "each sent once"
    );
    // Without a key, on, off, on are three changes.
    tdarr_as(
        &recorded,
        5,
        false,
        "d99SYzi",
        true,
        "bridge_movie_hevc_1080_v1",
    );
    let mut ids = Vec::new();
    for paused in [true, false, true] {
        let (status, _, answer) = call(
            &app,
            "POST",
            &at("/nodes/TNUn37R/pause"),
            &session,
            Some(&json!({"paused": paused}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        ids.push(answer["act_id"].clone());
    }
    acts_running.stop().await;
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
        "{ids:?}"
    );
    assert_eq!(tdarr_changes(&recorded, "/api/v2/update-node"), 3);
    // A cancel whose worker took another job before the send: nothing goes out.
    let outbox = st.outbox();
    let mut new = Change::cancel(
        "tdarr",
        "TNUn37R",
        Some("Tdarr-Node-5090"),
        "yearly-yak",
        Some("d99SYzi"),
        None,
    )
    .act("tdarr", "Tdarr", "user:owner@example.com");
    new.key = "api:user:owner@example.com:moved".to_string();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let moved = outbox.enqueue(&mut tx, new).await.unwrap().into_act();
    tx.commit().await.unwrap();
    tdarr_as(
        &recorded,
        5,
        false,
        "AnOtherJob",
        true,
        "bridge_movie_hevc_1080_v1",
    );
    assert_eq!(
        outbox.send(moved.id).await.unwrap(),
        "Failed: Worker moved on"
    );
    let moved = singularr::core::outbox::act(&t.pool, moved.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.error_class.as_deref(), Some("moved_on"));
    assert_eq!(tdarr_changes(&recorded, "/api/v2/cancel-worker-item"), 1);
    // The open key of each of the seven: a second ask under a new key while the first is open is
    // that act.
    let changes = || {
        [
            Change::limits(
                "tdarr",
                "TNUn37R",
                "Tdarr-Node-5090",
                singularr::engines::WorkerKind::TranscodeGpu,
                5,
                6,
            ),
            Change::pause("tdarr", "TNUn37R", "Tdarr-Node-5090", false),
            Change::cancel(
                "tdarr",
                "TNUn37R",
                Some("Tdarr-Node-5090"),
                "yearly-yak",
                Some("AnOtherJob"),
                None,
            ),
            Change::requeue(
                "tdarr",
                "/media/processing/queue/shows/hevc_1080p/Show (2020)/Season 01/Show - S01E03.mkv",
                "BridgeShowHEVC_1080",
                "TV - Bridge HEVC 1080p",
                None,
            ),
            Change::scan(
                "tdarr",
                "BridgeShowHEVC_1080",
                "TV - Bridge HEVC 1080p",
                "/media/processing/queue/shows/hevc_1080p",
            ),
            Change::watch(
                "tdarr",
                "BridgeShowHEVC_1080",
                "TV - Bridge HEVC 1080p",
                "/media/processing/queue/shows/hevc_1080p",
                false,
            ),
            Change::flow(
                "tdarr",
                "BridgeShowHEVC_1080",
                "TV - Bridge HEVC 1080p",
                "bridge_tv_hevc_1080_v1",
                "Bridge TV HEVC 1080p",
                None,
                None,
            ),
        ]
    };
    let mut tx = journal.begin(&t.pool).await.unwrap();
    for (i, (one, two)) in changes().into_iter().zip(changes()).enumerate() {
        let mut one = one.act("tdarr", "Tdarr", "user:owner@example.com");
        one.key = format!("api:user:owner@example.com:open-{i}-a");
        let mut two = two.act("tdarr", "Tdarr", "user:owner@example.com");
        two.key = format!("api:user:owner@example.com:open-{i}-b");
        let first = outbox.enqueue(&mut tx, one).await.unwrap().into_act();
        let second = outbox.enqueue(&mut tx, two).await.unwrap();
        assert!(
            matches!(&second, Enqueued::Open(open) if open.id == first.id),
            "{}: {second:?}",
            first.action
        );
    }
    tx.commit().await.unwrap();
    t.drop_db().await;
}

/// Each read says what it saw. Without a clear answer a limit, a pause, folder watching and a
/// flow are confirmed by a read that finds them done. A read Tdarr does not answer, a node or a
/// library the list leaves out: the act stays unknown, nothing is sent again. A limit that stops
/// part-way keeps its steps: refused after one step or unclear after one and seen at 5, it fails where it stopped. The journal says what moved. A limit already at its number sends nothing.
#[tokio::test]
async fn each_worker_read_says_what_it_saw() {
    let Some(t) = TestDb::new("worker_reads").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = tdarr_worker(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let at = |path: &str| format!("/api/v1/processing/workers/tdarr{path}");
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let act_of = |id: i64| {
        let pool = t.pool.clone();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let unclear = |path: String, body: serde_json::Value, endpoint: &'static str| {
        let (app, recorded) = (app.clone(), recorded.clone());
        async move {
            recorded.fail_once(
                Method::Post,
                &format!("{TDARR}{endpoint}"),
                "connection reset by peer",
            );
            let (status, _, problem) =
                call(&app, "POST", &path, &session, Some(&body.to_string())).await;
            assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{path}: {problem}");
            problem["act"].as_i64().unwrap()
        }
    };
    let library = "/libraries/BridgeShowHEVC_1080";
    let acts_running = acts_runtime(&st);
    let limit = unclear(
        at("/nodes/TNUn37R/limits"),
        json!({"kind": "transcodeGpu", "to": 5}),
        "/api/v2/alter-worker-limit",
    )
    .await;
    let pause = unclear(
        at("/nodes/TNUn37R/pause"),
        json!({"paused": true}),
        "/api/v2/update-node",
    )
    .await;
    let watch = unclear(
        at(&format!("{library}/watch")),
        json!({"on": false}),
        "/api/v2/toggle-folder-watch",
    )
    .await;
    let flow = unclear(
        at(&format!("{library}/flow")),
        json!({"flow": "bridge_movie_hevc_1080_v1"}),
        "/api/v2/cruddb",
    )
    .await;
    acts_running.stop().await;
    // Tdarr took every one of them: each read finds it done.
    tdarr_as(
        &recorded,
        5,
        true,
        "d99SYzi",
        false,
        "bridge_movie_hevc_1080_v1",
    );
    deliver_acts(&st).await;
    for id in [limit, pause, watch, flow] {
        let act = act_of(id).await;
        assert_eq!(
            (act.state.as_str(), act.attempts),
            ("confirmed", 1),
            "{}",
            act.action
        );
    }
    // Reads Tdarr does not answer, a library its list leaves out: unknown, nothing sent again.
    tdarr_as(
        &recorded,
        5,
        true,
        "d99SYzi",
        false,
        "bridge_movie_hevc_1080_v1",
    );
    let acts_running = acts_runtime(&st);
    let limit = unclear(
        at("/nodes/TNUn37R/limits"),
        json!({"kind": "transcodeGpu", "to": 6}),
        "/api/v2/alter-worker-limit",
    )
    .await;
    let watch = unclear(
        at(&format!("{library}/watch")),
        json!({"on": true}),
        "/api/v2/toggle-folder-watch",
    )
    .await;
    acts_running.stop().await;
    recorded.fail(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        "connection reset by peer",
    );
    recorded.answer_body(
        Method::Post,
        &format!("{TDARR}/api/v2/cruddb"),
        "LibrarySettingsJSONDB",
        200,
        "[]",
    );
    deliver_acts(&st).await;
    // A node its list leaves out: unknown too.
    tdarr_as(
        &recorded,
        5,
        true,
        "d99SYzi",
        false,
        "bridge_movie_hevc_1080_v1",
    );
    let acts_running = acts_runtime(&st);
    let pause = unclear(
        at("/nodes/TNUn37R/pause"),
        json!({"paused": false}),
        "/api/v2/update-node",
    )
    .await;
    acts_running.stop().await;
    recorded.answer(Method::Get, &format!("{TDARR}/api/v2/get-nodes"), 200, "{}");
    deliver_acts(&st).await;
    for id in [limit, watch, pause] {
        let act = act_of(id).await;
        assert_eq!(
            (act.state.as_str(), act.attempts),
            ("unknown", 1),
            "{}",
            act.action
        );
    }
    assert_eq!(
        (
            tdarr_changes(&recorded, "/api/v2/update-node"),
            tdarr_changes(&recorded, "/api/v2/toggle-folder-watch")
        ),
        (2, 2),
        "never sent again"
    );
    // A limit 4 to 7 refused at its second step: it took one.
    for id in [limit, pause, watch] {
        st.outbox()
            .not_sent(id, "user:owner@example.com")
            .await
            .unwrap();
    }
    tdarr_as(
        &recorded,
        4,
        false,
        "d99SYzi",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    let limits = format!("{TDARR}/api/v2/alter-worker-limit");
    recorded.answer_once(Method::Post, &limits, 200, r#""OK""#, &[]);
    recorded.answer_once(
        Method::Post,
        &limits,
        400,
        r#""Node missing, disconnected, or did not acknowledge""#,
        &[],
    );
    let acts_running = acts_runtime(&st);
    let (status, _, refused) = call(
        &app,
        "POST",
        &at("/nodes/TNUn37R/limits"),
        &session,
        Some(&json!({"kind": "transcodeGpu", "to": 7}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        refused["detail"],
        "Tdarr refused the change after 1 step: Node missing, disconnected, or did not acknowledge"
    );
    // A limit 4 to 7 unclear at its second step: it took one, the read sees 5.
    recorded.answer_once(Method::Post, &limits, 200, r#""OK""#, &[]);
    recorded.fail_once(Method::Post, &limits, "connection reset by peer");
    let (status, _, lost) = call(
        &app,
        "POST",
        &at("/nodes/TNUn37R/limits"),
        &session,
        Some(&json!({"kind": "transcodeGpu", "to": 7}).to_string()),
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    let lost = lost["act"].as_i64().unwrap();
    assert_eq!(
        act_of(lost).await.result,
        Some(json!({"steps": 1, "start": 4}))
    );
    tdarr_as(
        &recorded,
        5,
        false,
        "d99SYzi",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    deliver_acts(&st).await;
    let stopped = act_of(lost).await;
    assert_eq!(
        (stopped.state.as_str(), stopped.error.as_deref()),
        ("failed", Some("Stopped at 5"))
    );
    let moved: Vec<String> = core_store::events_after(&t.pool, 0, 500)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "processing_worker_changed")
        .map(|e| e.body["steps"].to_string())
        .collect();
    assert_eq!(moved, ["1", "1", "1", "1", "1", "1"], "what moved");
    let page = get_ok(&app, "/api/v1/journal?kind=processing.worker").await;
    assert!(page.to_string().contains("transcode GPU 4 to 5"), "{page}");
    // A limit already at its number: nothing is sent, nothing is journaled.
    let sent = tdarr_changes(&recorded, "/api/v2/alter-worker-limit");
    let acts_running = acts_runtime(&st);
    let (status, _, zero) = call(
        &app,
        "POST",
        &at("/nodes/TNUn37R/limits"),
        &session,
        Some(&json!({"kind": "transcodeGpu", "to": 5}).to_string()),
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{zero}");
    assert_eq!(zero["steps"], 0);
    assert_eq!(tdarr_changes(&recorded, "/api/v2/alter-worker-limit"), sent);
    t.drop_db().await;
}

/// A change past the route's wait answers 202 with its act. Its key answers it later as it stands. A change enqueued while the sync was on, sent while it is off, fails with nothing sent.
#[tokio::test]
async fn a_worker_change_past_the_wait_is_answered_by_its_key() {
    let Some(t) = TestDb::new("worker_wait").await else {
        return;
    };
    use serde_json::json;
    use singularr::processing::worker_acts::Change;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = tdarr_worker(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let keyed = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "late"),
    ];
    let path = "/api/v1/processing/workers/tdarr/nodes/TNUn37R/pause";
    let body = json!({"paused": true}).to_string();
    let (status, _, waiting) = call(&app, "POST", path, &keyed, Some(&body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{waiting}");
    assert_eq!(waiting["state"], "pending");
    let acts_running = acts_runtime(&st);
    acts_rest(&t.pool).await;
    acts_running.stop().await;
    let (status, _, later) = call(&app, "POST", path, &keyed, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{later}");
    assert_eq!(later["act_id"], waiting["id"]);
    assert_eq!(tdarr_changes(&recorded, "/api/v2/update-node"), 1);
    // Sent while the sync is off: held back.
    let mut new = Change::scan(
        "tdarr",
        "BridgeShowHEVC_1080",
        "TV - Bridge HEVC 1080p",
        "/media/processing/queue/shows/hevc_1080p",
    )
    .act("tdarr", "Tdarr", "user:owner@example.com");
    new.key = "api:user:owner@example.com:sync-off".to_string();
    let outbox = st.outbox();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let held = outbox.enqueue(&mut tx, new).await.unwrap().into_act();
    tx.commit().await.unwrap();
    let off = singularr::lifecycle::jobs::outbox(&st.pool, &st.journal, &st.engines, false);
    off.send(held.id).await.unwrap();
    let held = singularr::core::outbox::act(&t.pool, held.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (held.state.as_str(), held.error_class.as_deref()),
        ("failed", Some("sync_off"))
    );
    assert_eq!(tdarr_changes(&recorded, "/api/v2/scan-files"), 0);
    t.drop_db().await;
}

/// The worker's own page, and the processing rules through the API: a draft previewed, a rule
/// added and saved again (each a version, each journaled), its log with what the service did
/// on its own for the same file, a run on request refused while the service is read-only or
/// the rule is off, and the rule removed. Changes are the owner's alone.
#[tokio::test]
async fn the_worker_page_and_the_rules_routes_answer() {
    let Some(t) = TestDb::new("rules_api").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::journal::event;
    use singularr::processing::rules;
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_processing(&recorded, "bridge_health_live.json");
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let out = outbound(recorded.clone());
    let services = [("BRIDGE_URL", BRIDGE), ("TDARR_URL", TDARR)];
    let st = state_over(&t.pool, journal.clone(), &services, &out);
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    for id in ["bridge", "tdarr"] {
        let p = st.engines.processor(id).unwrap().clone();
        processing::pass(&t.pool, &p, processing::Read::Whole)
            .await
            .unwrap();
    }

    // The worker as it answers now: its node with its limits and no worker busy, its empty
    // queue, its libraries; what it does not give is named.
    let page = get_ok(&app, "/api/v1/processing/workers/tdarr").await;
    assert_eq!(page["access"], "read");
    let actions = page["actions"].as_array().unwrap();
    // The worker's own seven and the processing controller's six.
    assert_eq!(actions.len(), 13, "{actions:?}");
    assert!(actions.iter().all(|a| a["access"] == "read"));
    assert_eq!(page["service"]["id"], "tdarr");
    assert_eq!(
        page["service"]["libraries"].as_array().map(Vec::len),
        Some(7)
    );
    let node = &page["nodes"][0];
    assert_eq!(
        (
            &node["id"],
            &node["limits"]["transcodeGpu"],
            &node["workers"]
        ),
        (&json!("TNUn37R"), &json!(4), &json!([]))
    );
    assert_eq!(page["queue"]["total"], 0);
    assert_eq!(page["unread"], json!(["Resources", "History"]));
    for path in [
        "/api/v1/processing/workers/bridge",
        "/api/v1/processing/workers/nothing",
    ] {
        let (status, _, _) = call(&app, "GET", path, &session, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    // A draft: what it matches now, with a count, and why.
    let draft = json!({"conditions": {"file": {"audio_codec": ["Eac3"], "atmos": true}}});
    let (status, _, preview) = call(
        &app,
        "POST",
        "/api/v1/processing/rules/preview",
        &session,
        Some(&draft.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["count"], 1);
    let first = &preview["files"][0];
    assert_eq!(
        (&first["file"], &first["title"]["id"]),
        (&json!(KINGDOM_FILE), &json!("movie-1495"))
    );
    assert!(
        first["evidence"]
            .as_str()
            .is_some_and(|e| e.contains("Atmos"))
    );

    // Adding is the owner's, and a rule is checked first.
    let body = |patch: serde_json::Value| {
        let mut b = json!({
            "name": "Atmos audio", "enabled": false, "when": "import",
            "conditions": {"file": {"audio_codec": ["Eac3"], "atmos": true}},
            "service": "bridge", "flow": "audio"
        });
        b.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        b.to_string()
    };
    let rules_at = "/api/v1/processing/rules";
    for (patch, why) in [
        (json!({"conditions": {}}), "no condition"),
        (json!({"flow": "nothing"}), "no such flow"),
        (json!({"service": "tdarr"}), "a service without flows"),
        (json!({"when": "later"}), "no such moment"),
        (json!({"name": " "}), "no name"),
        (
            json!({"conditions": {"traits": ["nothing"]}}),
            "no such trait",
        ),
        (
            json!({"conditions": {"file": {"codec": ["H264"]}}}),
            "no such field",
        ),
    ] {
        let (status, _, problem) = call(&app, "POST", rules_at, &session, Some(&body(patch))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {problem}");
    }
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let key = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "everything".into(),
            grants: all_but(&[Area::Processing]),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", key.secret);
    let with_key: [(&str, &str); 1] = [("authorization", bearer.as_str())];
    let (status, _, _) = call(&app, "POST", rules_at, &with_key, Some(&body(json!({})))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (rule_key, _) = granted(
        &st,
        "Rule editor",
        vec![Grant::only(Area::Processing, &[(SINGULARR, &["rules"])])],
    )
    .await;
    let editor = [("authorization", rule_key.as_str())];
    let (status, _, _) = call(
        &app,
        "POST",
        rules_at,
        &editor,
        Some(&body(json!({"enabled":true}))),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, added) = call(&app, "POST", rules_at, &session, Some(&body(json!({})))).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    let id = added["id"].as_i64().unwrap();
    assert_eq!(
        (
            &added["version"],
            &added["serviceName"],
            &added["flowLabel"],
            &added["when"]
        ),
        (
            &json!(1),
            &json!("Bridge"),
            &json!("Rebuild audio"),
            &json!("import")
        )
    );
    let one = format!("{rules_at}/{id}");
    let (status, _, saved) = call(
        &app,
        "PUT",
        &one,
        &session,
        Some(&body(json!({"name": "Atmos audio, all of it"}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["version"], 2);
    let detail = get_ok(&app, &one).await;
    assert_eq!(detail["versions"].as_array().map(Vec::len), Some(2));
    assert_eq!(detail["versions"][1]["body"]["name"], "Atmos audio");
    assert_eq!(
        get_ok(&app, rules_at).await["rules"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // An import the rule watches: the log says what it would have sent, next to what the
    // service did on its own for the same file.
    let policy = ActivePolicy::builtin().policy;
    rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &st.outbox())
        .await
        .unwrap();
    let kingdom: i64 = sqlx::query_scalar("SELECT id FROM copies WHERE relative_path = $1")
        .bind(KINGDOM_FILE)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    tx.append_one(event(
        "copy_added",
        "copy",
        kingdom,
        "sync:radarr",
        json!({}),
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &st.outbox())
        .await
        .unwrap();
    let log = get_ok(&app, &format!("{one}/log")).await;
    assert_eq!(log["counts"]["shadow"], 1);
    let entry = &log["entries"][0];
    assert_eq!(
        (
            &entry["outcome"],
            &entry["file"],
            &entry["version"],
            &entry["title"]["id"]
        ),
        (
            &json!("shadow"),
            &json!(KINGDOM_FILE),
            &json!(2),
            &json!("movie-1495")
        )
    );
    assert_eq!(
        (&entry["serviceDid"]["run"], &entry["serviceDid"]["trigger"]),
        (
            &json!("bridge:20261115T001015Z-cb34e7ec"),
            &json!("tag:bridge-audio")
        )
    );
    assert_eq!(
        get_ok(&app, rules_at).await["rules"][0]["counts"]["shadow"],
        1
    );

    // Run on request: an off rule is not run, nor one whose service is read-only.
    let run = format!("{one}/run");
    let (status, _, off) = call(&app, "POST", &run, &session, None).await;
    assert_eq!(
        (status, &off["code"]),
        (StatusCode::CONFLICT, &json!("singularr.conflict"))
    );
    let (status, _, _) = call(
        &app,
        "PUT",
        &one,
        &session,
        Some(&body(json!({"enabled": true, "when": "request"}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, read_only) = call(&app, "POST", &run, &session, None).await;
    assert_eq!(
        (status, &read_only["code"], &read_only["detail"]),
        (
            StatusCode::FORBIDDEN,
            &json!("singularr.not_allowed"),
            &json!("Send a file to a flow is read-only on Bridge.")
        )
    );
    assert_eq!(staged_calls(&recorded), 0);

    // Removed: gone from the list, its log kept; every change journaled in the owner's name.
    let (status, _, _) = call(&app, "DELETE", &one, &with_key, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "DELETE", &one, &session, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = call(&app, "GET", &one, &session, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(get_ok(&app, rules_at).await["rules"], json!([]));
    let kinds = kinds(&t.pool, 0).await;
    assert_eq!(count(&kinds, "processing_rule_saved"), 3);
    assert_eq!(count(&kinds, "processing_rule_removed"), 1);
    let page = get_ok(&app, "/api/v1/journal?kind=rule.removed").await;
    assert!(
        page.to_string().contains("Rule Atmos audio removed"),
        "{page}"
    );
    t.drop_db().await;
}

/// A cancel names the job the page shows: a worker on another job by then is left alone and
/// nothing is enqueued. Its send reads the workers again: a read that fails sends nothing. A job without its id is named by its footprint. A cancel without a clear answer whose worker is
/// off the job stays unknown: its read cannot tell. A limit confirmed by its read records the
/// steps from its start to the limit seen: the event, the journal line and its replay say so.
#[tokio::test]
async fn a_cancel_names_its_job_and_a_limit_its_start() {
    let Some(t) = TestDb::new("worker_jobs").await else {
        return;
    };
    use serde_json::json;
    use singularr::processing::worker_acts::Change;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = tdarr_worker(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let cancel = "/api/v1/processing/workers/tdarr/nodes/TNUn37R/workers/yearly-yak/cancel";
    let cancels = || tdarr_changes(&recorded, "/api/v2/cancel-worker-item");
    let count = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM acts")
                .fetch_one(&pool)
                .await
                .unwrap()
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
    // The page shows a job the worker is no longer on: nothing is enqueued, nothing sent.
    let before = count().await;
    let (status, _, moved) = call(
        &app,
        "POST",
        cancel,
        &session,
        Some(&json!({"job": "AnOtherJob"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{moved}");
    assert_eq!(moved["detail"], "The worker moved on to another job.");
    assert_eq!((count().await, cancels()), (before, 0));
    // The send's read of the workers fails: nothing goes out.
    let outbox = st.outbox();
    let mut new = Change::cancel(
        "tdarr",
        "TNUn37R",
        Some("Tdarr-Node-5090"),
        "yearly-yak",
        Some("d99SYzi"),
        None,
    )
    .act("tdarr", "Tdarr", "user:owner@example.com");
    new.key = "api:user:owner@example.com:blind".to_string();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let blind = outbox.enqueue(&mut tx, new).await.unwrap().into_act();
    tx.commit().await.unwrap();
    recorded.fail(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        "connection reset by peer",
    );
    assert_eq!(
        outbox.send(blind.id).await.unwrap(),
        "Failed: No connection"
    );
    assert_eq!(cancels(), 0);
    // A job without its id: its footprint names it, at the route and at the send.
    let mut nodes: serde_json::Value =
        serde_json::from_str(&fixture("tdarr_nodes_busy_live.json")).unwrap();
    nodes["TNUn37R"]["workerLimits"]["transcodegpu"] = json!(4);
    nodes["TNUn37R"]["workers"]["yearly-yak"]["job"]
        .as_object_mut()
        .unwrap()
        .remove("jobId");
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &nodes.to_string(),
    );
    let acts_running = acts_runtime(&st);
    let (status, _, footprint) = call(&app, "POST", cancel, &session, None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{footprint}");
    let by_footprint = act_of(footprint["act_id"].as_i64().unwrap()).await;
    assert_eq!(by_footprint.request["job"], "QEdffjm");
    assert_eq!(cancels(), 1);
    // No clear answer, then the worker is off the job: the read cannot tell, the act stays.
    tdarr_as(
        &recorded,
        4,
        false,
        "d99SYzi",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    recorded.fail_once(
        Method::Post,
        &format!("{TDARR}/api/v2/cancel-worker-item"),
        "connection reset by peer",
    );
    let acts_running = acts_runtime(&st);
    let (status, _, unclear) = call(&app, "POST", cancel, &session, None).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{unclear}");
    let unclear = unclear["act"].as_i64().unwrap();
    tdarr_as(
        &recorded,
        4,
        false,
        "AnOtherJob",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    deliver_acts(&st).await;
    let off = act_of(unclear).await;
    assert_eq!(
        (off.state.as_str(), off.attempts, off.error.as_deref()),
        ("unknown", 1, Some("No clear answer"))
    );
    assert_eq!(cancels(), 2, "never sent again");
    // A limit 4 to 6 whose first step got no clear answer: the read sees 6. Its steps go from 4.
    let keyed = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "lim-start"),
    ];
    let limits = "/api/v1/processing/workers/tdarr/nodes/TNUn37R/limits";
    let six = json!({"kind": "transcodeGpu", "to": 6}).to_string();
    tdarr_as(
        &recorded,
        4,
        false,
        "d99SYzi",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    recorded.fail_once(
        Method::Post,
        &format!("{TDARR}/api/v2/alter-worker-limit"),
        "connection reset by peer",
    );
    let acts_running = acts_runtime(&st);
    let (status, _, lost) = call(&app, "POST", limits, &keyed, Some(&six)).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    let limit = lost["act"].as_i64().unwrap();
    assert_eq!(
        act_of(limit).await.result.unwrap(),
        json!({"steps": 0, "start": 4})
    );
    tdarr_as(
        &recorded,
        6,
        false,
        "d99SYzi",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    deliver_acts(&st).await;
    let seen = act_of(limit).await;
    assert_eq!(seen.state, "confirmed");
    assert_eq!(
        seen.result.unwrap()["confirmed"],
        json!({"limit": 6, "steps": 2})
    );
    let changed = get_ok(&app, "/api/v1/journal?kind=processing.worker").await;
    assert!(
        changed
            .to_string()
            .contains("Worker limit on Tdarr-Node-5090: transcode GPU 4 to 6"),
        "{changed}"
    );
    let (status, _, replay) = call(&app, "POST", limits, &keyed, Some(&six)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(
        (&replay["act_id"], &replay["steps"]),
        (&json!(limit), &json!(2))
    );
    t.drop_db().await;
}

/// A key granted processing pauses and resumes a node of Tdarr: each change is an act of the
/// outbox with the key as its actor (its id and its name), and the worker's change is journaled
/// with it. A key narrowed to Tdarr's `pause` does it too; one narrowed to `limits`, one granted
/// acquire alone and one that reads are refused with 403 `singularr.forbidden`, nothing sent. At
/// read access the pause is refused for the owner and every key alike.
#[tokio::test]
async fn a_key_granted_processing_pauses_and_resumes_a_node() {
    let Some(t) = TestDb::new("key_pause").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = tdarr_worker(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let (processing, processing_id) =
        granted(&st, "Home Assistant", vec![Grant::whole(Area::Processing)]).await;
    let (pauser, pauser_id) = granted(
        &st,
        "Pauser",
        vec![Grant::only(Area::Processing, &[("tdarr", &["pause"])])],
    )
    .await;
    let (limits, _) = granted(
        &st,
        "Limits",
        vec![Grant::only(Area::Processing, &[("tdarr", &["limits"])])],
    )
    .await;
    let (acquirer, _) = granted(&st, "Grabber", vec![Grant::whole(Area::Acquire)]).await;
    let (reader, _) = granted(&st, "Reader", Vec::new()).await;
    let pause = "/api/v1/processing/workers/tdarr/nodes/TNUn37R/pause";
    let paused = json!({"paused": true}).to_string();
    let resumed = json!({"paused": false}).to_string();

    // Refused before anything is asked of Tdarr.
    let before = tdarr_changes(&recorded, "/api/v2/update-node");
    for bearer in [&limits, &acquirer, &reader] {
        let headers = [("authorization", bearer.as_str())];
        let (status, _, refused) = call(&app, "POST", pause, &headers, Some(&paused)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "singularr.forbidden", "{refused}");
    }
    assert_eq!(tdarr_changes(&recorded, "/api/v2/update-node"), before);

    // A pause by the key granted processing, a resume by the key narrowed to it.
    let acts_running = acts_runtime(&st);
    let headers = [("authorization", processing.as_str())];
    let (status, _, first) = call(&app, "POST", pause, &headers, Some(&paused)).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        (&first["act"], &first["service"]),
        (&json!("pause"), &json!("tdarr"))
    );
    let headers = [("authorization", pauser.as_str())];
    let (status, _, second) = call(&app, "POST", pause, &headers, Some(&resumed)).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(tdarr_changes(&recorded, "/api/v2/update-node"), before + 2);
    let act = |id: &serde_json::Value| {
        let pool = t.pool.clone();
        let id = id.as_i64().unwrap();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let by_processing = format!("key:{processing_id}:Home Assistant");
    let by_pauser = format!("key:{pauser_id}:Pauser");
    assert_eq!(act(&first["act_id"]).await.actor, by_processing);
    assert_eq!(act(&second["act_id"]).await.actor, by_pauser);
    assert_eq!(
        actors_of(&t.pool, "processing_worker_changed").await,
        vec![by_processing.clone(), by_pauser.clone()]
    );
    // The journal names the key as its actor, by its id and its name.
    let changed = get_ok(&app, "/api/v1/journal?kind=processing.worker").await;
    let named: Vec<(String, String)> = changed["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["actor"]["kind"].as_str().unwrap().to_string(),
                e["actor"]["name"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        named,
        vec![
            ("key".to_string(), "Pauser".to_string()),
            ("key".to_string(), "Home Assistant".to_string())
        ]
    );
    let by_id = get_ok(
        &app,
        &format!("/api/v1/journal?kind=processing.worker&actor=key:{processing_id}"),
    )
    .await;
    assert_eq!(by_id["events"].as_array().unwrap().len(), 1, "{by_id}");
    // A key granted processing reads the act it made; one without it reads none.
    let one = format!("/api/v1/acts/{}", first["act_id"]);
    let (status, _, read) = call(
        &app,
        "GET",
        &one,
        &[("authorization", processing.as_str())],
        None,
    )
    .await;
    assert_eq!(
        (status, read["actor"].as_str()),
        (StatusCode::OK, Some(by_processing.as_str()))
    );
    let (status, _, _) = call(
        &app,
        "GET",
        &one,
        &[("authorization", acquirer.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // At read access the pause is refused for the owner and every key alike.
    st.engines
        .access
        .set_actions(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "tdarr",
            &[("pause".to_string(), Access::Read)],
        )
        .await
        .unwrap();
    let sent = tdarr_changes(&recorded, "/api/v2/update-node");
    for headers in [
        vec![("x-auth-request-email", "owner@example.com")],
        vec![("authorization", processing.as_str())],
        vec![("authorization", pauser.as_str())],
    ] {
        let (status, _, refused) = call(&app, "POST", pause, &headers, Some(&paused)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "singularr.not_allowed", "{refused}");
    }
    assert_eq!(tdarr_changes(&recorded, "/api/v2/update-node"), sent);
    t.drop_db().await;
}
