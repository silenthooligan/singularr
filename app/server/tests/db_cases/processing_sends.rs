//! Processing sends: a file sent to a flow, open runs followed by id, a run working in the worker.
use super::*;

/// Sending a file to a flow is the one thing Singularr does to a service: only for the owner,
/// only while the integration's access is `act`, never for a title its owner protects. The path
/// is worked out from the title's own files.
#[tokio::test]
async fn a_file_is_sent_to_a_flow_when_the_owner_allows_it() {
    let Some(t) = TestDb::new("send").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::encode_component;
    let journal = Journal::new();
    let recorded = Recorded::new();
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let damsel = title_with_tmdb(&t.pool, 763215).await;
    let kingdom = title_with_tmdb(&t.pool, 1495).await;
    record_processing(&recorded, "bridge_health_live.json");
    // What the bridge says it would do with a file: its real answer for the first movie.
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/stage?path="),
        200,
        &fixture("bridge_stage_movie_live.json"),
    );
    let out = outbound(recorded.clone());
    let services = [("BRIDGE_URL", BRIDGE), ("TDARR_URL", TDARR)];
    let st = state_over(&t.pool, journal.clone(), &services, &out);
    let app = routes::router(st.clone());
    let acts = acts_runtime(&st);
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let bridge = st.engines.processor("bridge").unwrap().clone();
    let worker = st.engines.processor("tdarr").unwrap().clone();
    // One whole pass of each: the ledger is in the table. The worker's libraries and flows are
    // in memory.
    let read = processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    assert_eq!(read.detail, "12 runs");
    processing::pass(&t.pool, &worker, processing::Read::Whole)
        .await
        .unwrap();

    let damsel_path = format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}");
    let kingdom_path = format!("{KINGDOM_FOLDER}/{KINGDOM_FILE}");
    let options_of = |title: &str, file: &str| {
        format!(
            "/api/v1/processing/options?title={title}&file={}",
            encode_component(file)
        )
    };
    let option = |answer: &serde_json::Value, flow: &str| {
        answer["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["flow"] == flow)
            .cloned()
            .unwrap_or_else(|| panic!("{flow} is among the options"))
    };
    let read_only = "Send a file to a flow is read-only on Bridge.";

    // The options, while Singularr may only read the bridge. The path is the server's: the
    // title's folder as its manager names it, then the file's name.
    let options = get_ok(&app, &options_of("movie-763215", DAMSEL_FILE)).await;
    assert_eq!(options["title"], "movie-763215");
    assert_eq!(
        options["file"],
        json!({"name": DAMSEL_FILE, "path": damsel_path, "size": 4_618_100_950_i64})
    );
    assert_eq!(
        options["service"],
        json!({"id": "bridge", "name": "Bridge", "access": "read", "offers": true})
    );
    assert_eq!(
        (&options["canSend"], &options["why"]),
        (&json!(false), &json!("Read-only"))
    );
    // The bridge was asked with a GET for that very path.
    let asked = recorded.calls_sent();
    let asked = asked.last().unwrap();
    assert_eq!(
        (asked.method, asked.url.as_str()),
        (
            Method::Get,
            format!("{BRIDGE}/stage?path={}", encode_component(&damsel_path)).as_str()
        )
    );
    // The flows that fit the file and have runs first (most runs first), then the ones that
    // fit, then the ones that do not: this file is a 1080p HEVC file.
    let order: Vec<&str> = options["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["flow"].as_str().unwrap())
        .collect();
    assert_eq!(
        order,
        vec![
            "audio",
            "encode",
            "av1",
            "shrink",
            "dual-encode",
            "dual-audio",
            "strip",
            "hevc",
            "downscale"
        ]
    );
    let hevc = option(&options, "hevc");
    assert_eq!(
        (&hevc["fits"], &hevc["unfit"], &hevc["label"]),
        (
            &json!(false),
            &json!("Already HEVC"),
            &json!("Convert to HEVC")
        )
    );
    // What the bridge says it would do, whatever Singularr thinks of the fit.
    assert_eq!(
        (
            &hevc["mode"],
            &hevc["wouldSend"],
            &hevc["reason"],
            &hevc["openRun"],
            &hevc["queue"]
        ),
        (
            &json!("hevc"),
            &json!(true),
            &json!(null),
            &json!(null),
            &json!("/media/processing/queue/movies/hevc_1080p")
        )
    );
    // The worker library whose folder holds that queue, and the flow it runs, with its steps.
    assert_eq!(
        (&hevc["worker"]["service"], &hevc["worker"]["library"]),
        (
            &json!("tdarr"),
            &json!({"id": "BridgeMovHEVC_1080", "name": "Movies - Bridge HEVC 1080p"})
        )
    );
    let flow = &hevc["worker"]["flow"];
    assert_eq!(
        (&flow["id"], &flow["name"]),
        (
            &json!("bridge_movie_hevc_1080_v1"),
            &json!("Bridge Movie HEVC 1080p (SHH)")
        )
    );
    assert_eq!(flow["steps"].as_array().map(Vec::len), Some(6));
    assert!(
        flow["about"]
            .as_str()
            .is_some_and(|a| a.starts_with("Codec conversion")),
        "{flow}"
    );
    // Its runs so far, in numbers.
    assert_eq!(
        (&hevc["runs"], &hevc["lastRun"]),
        (&json!(8), &json!("2026-11-23T14:55:00Z"))
    );
    assert!(hevc["savedPercent"].is_number() && hevc["medianSeconds"].is_number());
    let downscale = option(&options, "downscale");
    assert_eq!(
        (&downscale["fits"], &downscale["unfit"]),
        (&json!(false), &json!("Needs a 4K file"))
    );
    assert_eq!(
        downscale["worker"]["library"]["name"],
        "Movies - Bridge 4K Downscale"
    );
    let audio = option(&options, "audio");
    assert_eq!(
        (&audio["fits"], &audio["unfit"], &audio["runs"]),
        (&json!(true), &json!(null), &json!(2))
    );
    assert_eq!(
        audio["worker"]["library"]["name"],
        "Movies - Bridge 1080p Audio"
    );
    // A queue no worker library holds, and a flow without a queue folder.
    let av1 = option(&options, "av1");
    assert_eq!(
        (&av1["fits"], &av1["worker"], &av1["runs"], &av1["lastRun"]),
        (&json!(true), &json!(null), &json!(0), &json!(null))
    );
    assert_eq!(av1["queue"], "/media/processing/queue/movies/av1_1080p");
    let strip = option(&options, "strip");
    assert_eq!(
        (&strip["wouldSend"], &strip["queue"], &strip["worker"]),
        (&json!(true), &json!(null), &json!(null))
    );

    // What cannot be asked about: no title, no such title, no such file of it, and a file
    // is never named by a path.
    for (path, expected) in [
        (
            "/api/v1/processing/options".to_string(),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/processing/options?title=movie-763215".to_string(),
            StatusCode::BAD_REQUEST,
        ),
        (options_of("damsel", DAMSEL_FILE), StatusCode::BAD_REQUEST),
        (options_of("movie-1", DAMSEL_FILE), StatusCode::NOT_FOUND),
        (
            options_of("movie-763215", "another.mkv"),
            StatusCode::NOT_FOUND,
        ),
        (
            options_of("movie-763215", &damsel_path),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("{}&service=tdarr2", options_of("movie-763215", DAMSEL_FILE)),
            StatusCode::NOT_FOUND,
        ),
        // A worker offers no flow a person chooses: no file is sent through it.
        (
            format!("{}&service=tdarr", options_of("movie-763215", DAMSEL_FILE)),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, content_type, problem) = call(&app, "GET", &path, &session, None).await;
        assert_eq!(status, expected, "{path}: {problem}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{path}"
        );
    }

    // Sending, while the access is `read`: refused with the same sentence, and nothing left
    // for the bridge, not even a question.
    let send_damsel =
        json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio"}).to_string();
    let runs = "/api/v1/processing/runs";
    let before = recorded.calls_sent().len();
    let (status, content_type, refused) =
        call(&app, "POST", runs, &session, Some(&send_damsel)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(
        (&refused["code"], &refused["detail"]),
        (&json!("singularr.not_allowed"), &json!(read_only))
    );
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");
    assert_eq!(staged_calls(&recorded), 0);
    // A key granted every area but `processing` does not send, and nobody does unsigned.
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let admin = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "admin".into(),
            grants: all_but(&[Area::Processing]),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", admin.secret);
    let (status, _, by_key) = call(
        &app,
        "POST",
        runs,
        &[("authorization", bearer.as_str())],
        Some(&send_damsel),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{by_key}");
    assert_eq!(by_key["code"], "singularr.forbidden");
    let (status, _, _) = call(&app, "POST", runs, &[], Some(&send_damsel)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The owner allows acting on the bridge.
    let (status, _, allowed) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(r#"{"access": "act"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{allowed}");
    let options = get_ok(&app, &options_of("movie-763215", DAMSEL_FILE)).await;
    assert_eq!(
        (
            &options["canSend"],
            &options["why"],
            &options["service"]["access"]
        ),
        (&json!(true), &json!(null), &json!("act"))
    );

    // What cannot be sent: a title or a file that is not there, a flow neither the bridge nor
    // the controller has, a body with a path in it.
    for (body, expected) in [
        (
            json!({"title": "movie-1", "file": DAMSEL_FILE, "flow": "audio"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"title": "movie-763215", "file": "another.mkv", "flow": "audio"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "uhd-audio"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "uhd-audio", "service": "bridge"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio", "path": damsel_path}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio", "service": "tdarr2"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio", "service": "tdarr"}),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({"title": "movie-763215", "flow": "audio"}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, _, problem) =
            call(&app, "POST", runs, &session, Some(&body.to_string())).await;
        assert_eq!(status, expected, "{body}: {problem}");
    }
    assert_eq!(staged_calls(&recorded), 0, "none of these left");

    // A good send: the bridge takes the file and names its job; the job is asked for by id
    // and the run is stored before the answer.
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        201,
        &fixture("bridge_stage_staged.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids=20261123T160500Z-0a1b2c3d"),
        200,
        &fixture("bridge_jobs_by_id.json"),
    );
    let (status, _, sent) = send_click(&app, &send_damsel).await;
    assert_eq!(status, StatusCode::CREATED, "{sent}");
    assert_eq!(
        (
            &sent["sent"],
            &sent["service"],
            &sent["flow"],
            &sent["mode"]
        ),
        (
            &json!(true),
            &json!("bridge"),
            &json!("audio"),
            &json!("audio")
        )
    );
    let run = &sent["run"];
    assert_eq!(
        (&run["id"], &run["state"], &run["flow"], &run["flowLabel"]),
        (
            &json!("bridge:20261123T160500Z-0a1b2c3d"),
            &json!("staged"),
            &json!("audio"),
            &json!("Rebuild audio")
        )
    );
    assert_eq!(
        run["trigger"],
        json!({"kind": "api", "label": "Singularr", "raw": "api:marquee"})
    );
    assert_eq!(
        (&run["title"]["id"], &run["source"]["path"]),
        (&json!("movie-763215"), &json!(damsel_path))
    );
    assert_eq!(
        run["inWorker"]["library"]["name"],
        "Movies - Bridge 1080p Audio"
    );
    // What left for the bridge: one POST with the path the server worked out, the flow and
    // who asks. No key is configured, so none is sent.
    assert_eq!(staged_calls(&recorded), 1);
    let calls = recorded.calls_sent();
    let stage = calls
        .iter()
        .rfind(|c| c.method == Method::Post && c.url.starts_with(BRIDGE))
        .unwrap();
    assert_eq!(stage.url, format!("{BRIDGE}/stage"));
    let Sent::Json(text) = &stage.body else {
        panic!("{:?}", stage.body)
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text).unwrap(),
        json!({"path": damsel_path, "flow": "audio", "requested_by": "singularr"})
    );
    assert!(
        !stage
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("authorization"))
    );
    // The run is in the table, linked to its title, and on the pages at once.
    let stored = processing_store::one(&t.pool, "bridge:20261123T160500Z-0a1b2c3d")
        .await
        .unwrap()
        .expect("the run was stored before the answer");
    assert_eq!(
        (
            stored.title_id,
            stored.state.as_str(),
            stored.trigger.as_str()
        ),
        (Some(damsel), "staged", "api:marquee")
    );
    let page = get_ok(&app, "/api/v1/processing").await;
    assert!(
        page["open"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "bridge:20261123T160500Z-0a1b2c3d"),
        "the run is among the open ones"
    );
    // The journal has it: about the title, by the person, with the file, the flow, the mode,
    // the service and the job.
    let journaled = get_ok(&app, "/api/v1/journal?kind=processing.sent").await;
    let events = journaled["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{journaled}");
    assert_eq!(
        (
            &events[0]["kind"],
            &events[0]["code"],
            &events[0]["summary"]
        ),
        (
            &json!("processing.sent"),
            &json!("processing_sent"),
            &json!(format!(
                "Accepted by Bridge for Rebuild audio: {DAMSEL_FILE}"
            ))
        )
    );
    assert_eq!(
        events[0]["actor"],
        json!({"kind": "user", "id": "owner@example.com", "name": "owner@example.com"})
    );
    assert_eq!(
        events[0]["subject"],
        json!({"type": "title", "id": "movie-763215", "label": "Damsel"})
    );
    let body = &events[0]["body"];
    assert_eq!(
        (
            &body["file"],
            &body["flow"],
            &body["mode"],
            &body["service"],
            &body["job"],
            &body["run"]
        ),
        (
            &json!(DAMSEL_FILE),
            &json!("audio"),
            &json!("audio"),
            &json!("bridge"),
            &json!("20261123T160500Z-0a1b2c3d"),
            &json!("bridge:20261123T160500Z-0a1b2c3d")
        )
    );

    // A bridge that takes the file and names no job (a flow without a queue): still sent,
    // with no run to show yet.
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        202,
        r#"{"staged": true, "flow": "strip", "mode": "strip"}"#,
    );
    let send_strip =
        json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "strip"}).to_string();
    let (status, _, sent) = send_click(&app, &send_strip).await;
    assert_eq!(status, StatusCode::CREATED, "{sent}");
    assert_eq!(
        (&sent["sent"], &sent["mode"], &sent["run"]),
        (&json!(true), &json!("strip"), &json!(null))
    );

    // The file is with the bridge already: the answer names the open run when the table
    // holds one for the job the bridge names, and says there is none to open when that job
    // is over (its file still lies in a queue).
    let already =
        |job: &str| json!({"staged": false, "reason": "already_staged", "job": job}).to_string();
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        409,
        &already("20261123T160500Z-0a1b2c3d"),
    );
    let (status, _, taken) = send_click(&app, &send_damsel).await;
    assert_eq!(status, StatusCode::CONFLICT, "{taken}");
    assert_eq!(
        (&taken["code"], &taken["detail"]),
        (
            &json!("singularr.already_staged"),
            &json!("Bridge already has this file in run bridge:20261123T160500Z-0a1b2c3d.")
        )
    );
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        409,
        &already("20261111T150853Z-4cec4841"),
    );
    let (status, _, taken) = send_click(&app, &send_damsel).await;
    assert_eq!(status, StatusCode::CONFLICT, "{taken}");
    assert_eq!(taken["detail"], "Bridge already has this file in a queue.");
    // The options say the same, flow by flow: a file that lies in a queue is taken for no
    // flow that has a queue, each names the job, and the run is given where it is open.
    let kingdom_stage = format!("{BRIDGE}/stage?path={}", encode_component(&kingdom_path));
    let in_queue = |job: &str| {
        let taken = |flow: &str| {
            json!({"flow": flow, "mode": flow, "would_stage": false,
                   "queue": format!("/media/processing/queue/movies/{flow}_1080p"),
                   "queue_path": null, "reason": "already_staged", "job": job})
        };
        json!({"path": kingdom_path, "exists": true, "flows": [
            taken("audio"), taken("hevc"),
            {"flow": "strip", "mode": "strip", "would_stage": true, "queue": null,
             "queue_path": null, "reason": null, "job": null}
        ]})
        .to_string()
    };
    recorded.answer(
        Method::Get,
        &kingdom_stage,
        200,
        &in_queue("20261115T001015Z-cb34e7ec"),
    );
    let options = get_ok(&app, &options_of("movie-1495", KINGDOM_FILE)).await;
    assert_eq!(options["file"]["path"], json!(kingdom_path));
    assert_eq!(options["canSend"], true);
    for flow in ["audio", "hevc"] {
        let taken = option(&options, flow);
        assert_eq!(
            (&taken["wouldSend"], &taken["reason"], &taken["openRun"]),
            (
                &json!(false),
                &json!("already_staged"),
                &json!("bridge:20261115T001015Z-cb34e7ec")
            ),
            "{flow}"
        );
    }
    // The queue folder alone places the file with its worker library.
    assert_eq!(
        option(&options, "audio")["worker"]["library"]["name"],
        "Movies - Bridge 1080p Audio"
    );
    let strip = option(&options, "strip");
    assert_eq!(
        (&strip["wouldSend"], &strip["openRun"]),
        (&json!(true), &json!(null))
    );
    // A flow the bridge said nothing about has no word of its.
    let av1 = option(&options, "av1");
    assert_eq!(
        (&av1["wouldSend"], &av1["mode"], &av1["reason"]),
        (&json!(null), &json!(null), &json!(null))
    );
    recorded.answer(
        Method::Get,
        &kingdom_stage,
        200,
        &in_queue("20261111T150853Z-4cec4841"),
    );
    let options = get_ok(&app, &options_of("movie-1495", KINGDOM_FILE)).await;
    let taken = option(&options, "audio");
    assert_eq!(
        (&taken["wouldSend"], &taken["reason"], &taken["openRun"]),
        (&json!(false), &json!("already_staged"), &json!(null)),
        "a job that is over is no run to open"
    );

    // The bridge refuses: its own words. It fails: a problem of the service. It gives no clear
    // answer: said so. The call is not made again.
    let send_kingdom =
        json!({"title": "movie-1495", "file": KINGDOM_FILE, "flow": "hevc"}).to_string();
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        422,
        r#"{"staged": false, "reason": "refused", "detail": "bridgeq: no such queue"}"#,
    );
    let (status, _, refused) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        (&refused["code"], &refused["detail"]),
        (
            &json!("singularr.refused"),
            &json!("Bridge refused the file: bridgeq: no such queue")
        )
    );
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        422,
        r#"{"staged": false, "reason": "outside_roots"}"#,
    );
    let (status, _, refused) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused["detail"], "Bridge refused the file: outside_roots");
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        404,
        r#"{"staged": false, "reason": "not_found"}"#,
    );
    let (status, _, gone) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        500,
        r#"{"staged": false, "reason": "error", "detail": "ledger locked"}"#,
    );
    let (status, _, failed) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{failed}");
    assert_eq!(failed["code"], "singularr.upstream");
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        401,
        r#"{"staged": false, "reason": "unauthorized"}"#,
    );
    let (status, _, unkeyed) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{unkeyed}");
    let unclear = "Bridge gave no clear answer and may have taken the file.";
    let before = staged_calls(&recorded);
    recorded.fail(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        singularr::core::outbound::TIMED_OUT,
    );
    let (status, _, timed_out) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{timed_out}");
    assert_eq!(
        (
            &timed_out["code"],
            &timed_out["title"],
            &timed_out["detail"]
        ),
        (
            &json!("singularr.unconfirmed"),
            &json!("Unconfirmed"),
            &json!(unclear)
        )
    );
    assert_eq!(staged_calls(&recorded), before + 1, "asked once, not again");
    // A send of the file and the flow while that act is unconfirmed is that act: no second call.
    let (status, _, joined) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{joined}");
    assert_eq!(
        (&joined["detail"], &joined["act"]),
        (&json!(unclear), &timed_out["act"])
    );
    assert_eq!(staged_calls(&recorded), before + 1);
    // The owner marks it not sent: the file and the flow are free again.
    let not_sent = |act: &serde_json::Value| format!("/api/v1/acts/{act}/not-sent");
    let (status, _, _) = call(&app, "POST", &not_sent(&timed_out["act"]), &session, None).await;
    assert_eq!(status, StatusCode::OK);
    // The bridge's own word that it gave up waiting reads the same.
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        504,
        r#"{"staged": false, "reason": "timeout"}"#,
    );
    let (status, _, gave_up) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(gave_up["detail"], unclear);
    let (status, _, _) = call(&app, "POST", &not_sent(&gave_up["act"]), &session, None).await;
    assert_eq!(status, StatusCode::OK);
    // A connection that broke after the call went out reads the same. So does a 502 without the
    // bridge's own words. Each is asked once.
    let before = staged_calls(&recorded);
    recorded.fail(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        "connection reset by peer",
    );
    let (status, _, broke) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{broke}");
    assert_eq!(broke["code"], "singularr.unconfirmed");
    let (status, _, _) = call(&app, "POST", &not_sent(&broke["act"]), &session, None).await;
    assert_eq!(status, StatusCode::OK);
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        502,
        "<html>Bad Gateway</html>",
    );
    let (status, _, gateway) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{gateway}");
    assert_eq!(gateway["detail"], unclear);
    let (status, _, _) = call(&app, "POST", &not_sent(&gateway["act"]), &session, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(staged_calls(&recorded), before + 2);
    // None of these is a send: the journal has the one a read confirmed. The send whose bridge
    // named no job waits for its run.
    let journaled = get_ok(&app, "/api/v1/journal?kind=processing.sent").await;
    assert_eq!(journaled["events"].as_array().unwrap().len(), 1);

    // A space belongs to the basename. Never silently ask for the other file.
    let before = recorded.calls_sent().len();
    let spaced = format!(" {KINGDOM_FILE}");
    let (status, _, error) = call(
        &app,
        "GET",
        &options_of("movie-1495", &spaced),
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    let ask = json!({"title":"movie-1495","file":spaced,"flow":"hevc"}).to_string();
    let (status, _, error) = send_click(&app, &ask).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(recorded.calls_sent().len(), before);

    // No bridge read or send can choose the first of two files with one basename.
    let duplicate: i64 = sqlx::query_scalar(
        "INSERT INTO copies SELECT (jsonb_populate_record(NULL::copies, to_jsonb(c) ||
             jsonb_build_object('id', nextval(pg_get_serial_sequence('copies', 'id')),
                 'engine_file_id', -9102, 'relative_path', 'other/' || c.relative_path))).*
         FROM copies c WHERE c.title_id = $1 AND c.relative_path = $2 RETURNING id",
    )
    .bind(kingdom)
    .bind(KINGDOM_FILE)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let before = recorded.calls_sent().len();
    let options = options_of("movie-1495", KINGDOM_FILE);
    let (status, _, error) = call(&app, "GET", &options, &session, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    let (status, _, error) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(recorded.calls_sent().len(), before);
    sqlx::query("DELETE FROM copies WHERE id=$1")
        .bind(duplicate)
        .execute(&t.pool)
        .await
        .unwrap();

    // A mark in Singularr holds the bridge even without a tag in the manager.
    let mark = "/api/v1/processing/protections/movie-1495";
    let (status, _, _) = call(&app, "PUT", mark, &session, Some("{}")).await;
    assert_eq!(status, StatusCode::OK);
    let options = get_ok(&app, &options_of("movie-1495", KINGDOM_FILE)).await;
    assert_eq!(options["canSend"], false);
    assert_eq!(options["why"], "Protected from processing");
    let before = staged_calls(&recorded);
    let (status, _, denied) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied["detail"], "Protected from processing.");
    assert_eq!(staged_calls(&recorded), before);
    let (status, _, _) = call(&app, "DELETE", mark, &session, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A title its owner protects in its manager is never sent, whatever the bridge would do
    // with the file: the tag is the bridge adapter's to name.
    let tag = bridge
        .protecting_tag()
        .expect("the bridge has a protecting tag");
    sqlx::query("UPDATE title_engines SET tags = $2 WHERE title_id = $1")
        .bind(kingdom)
        .bind(vec![tag.to_string()])
        .execute(&t.pool)
        .await
        .unwrap();
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        201,
        &fixture("bridge_stage_staged.json"),
    );
    recorded.answer(
        Method::Get,
        &kingdom_stage,
        200,
        &fixture("bridge_stage_movie_live.json"),
    );
    let protected = "Protected by tag bridge-keep";
    let options = get_ok(&app, &options_of("movie-1495", KINGDOM_FILE)).await;
    assert_eq!(
        (&options["canSend"], &options["why"]),
        (&json!(false), &json!(protected))
    );
    // Every option keeps its other facts.
    let hevc = option(&options, "hevc");
    assert_eq!(
        (&hevc["wouldSend"], &hevc["mode"], &hevc["runs"]),
        (&json!(true), &json!("hevc"), &json!(8))
    );
    assert_eq!(
        hevc["worker"]["library"]["name"],
        "Movies - Bridge HEVC 1080p"
    );
    let before = recorded.calls_sent().len();
    let (status, _, kept) = send_click(&app, &send_kingdom).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{kept}");
    assert_eq!(
        (&kept["code"], &kept["detail"]),
        (
            &json!("singularr.not_allowed"),
            &json!(format!("{protected}."))
        )
    );
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");
    // The other title is not protected by it.
    let options = get_ok(&app, &options_of("movie-763215", DAMSEL_FILE)).await;
    assert_eq!(options["canSend"], true);

    // A bridge without the routes tells it in its health, by saying nothing. It is asked for
    // nothing new. The options hold what Singularr knows itself. A send is refused here. Its acts
    // are delivered by a process over that bridge.
    acts.stop().await;
    let old = Recorded::new();
    record_processing(&old, "bridge_health.json");
    let old_out = outbound(old.clone());
    let old_st = state_over(&t.pool, journal.clone(), &services, &old_out);
    assert_eq!(old_st.engines.access.load(&t.pool).await.unwrap(), 1);
    let old_app = routes::router(old_st.clone());
    let old_acts = acts_runtime(&old_st);
    let options = get_ok(&old_app, &options_of("movie-763215", DAMSEL_FILE)).await;
    assert_eq!(
        options["service"],
        json!({"id": "bridge", "name": "Bridge", "access": "act", "offers": false})
    );
    assert_eq!(
        (&options["canSend"], &options["why"]),
        (&json!(false), &json!("Sending not supported by Bridge"))
    );
    let hevc = option(&options, "hevc");
    assert_eq!(
        (
            &hevc["fits"],
            &hevc["wouldSend"],
            &hevc["mode"],
            &hevc["queue"],
            &hevc["worker"],
            &hevc["runs"]
        ),
        (
            &json!(false),
            &json!(null),
            &json!(null),
            &json!(null),
            &json!(null),
            &json!(8)
        )
    );
    // Without the bridge's word, the open run that was staged from the file is the table's.
    assert_eq!(hevc["openRun"], "bridge:20261123T160500Z-0a1b2c3d");
    let (status, _, not_offered) = send_click(&old_app, &send_damsel).await;
    assert_eq!(status, StatusCode::CONFLICT, "{not_offered}");
    assert_eq!(
        (&not_offered["code"], &not_offered["detail"]),
        (
            &json!("singularr.not_offered"),
            &json!("Sending not supported by Bridge.")
        )
    );
    assert!(
        old.methods_seen().iter().all(|m| *m == Method::Get),
        "a bridge without the routes is only read"
    );
    assert!(
        old.urls_seen()
            .iter()
            .all(|u| !u.contains("/stage") && !u.contains("/jobs")),
        "{:?}",
        old.urls_seen()
    );

    // The line holds where every call leaves, not only in the route: with the access taken
    // back, the send itself is refused on the way out and nothing reaches the bridge.
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/bridge",
        &session,
        Some(r#"{"access": "read"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let before = recorded.calls_sent().len();
    let direct = processing::send(&bridge, &damsel_path, "audio").await;
    assert!(
        matches!(
            direct,
            Err(singularr::engines::EngineError::Outbound(
                singularr::core::outbound::OutboundError::NotAllowed { .. }
            ))
        ),
        "{direct:?}"
    );
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");
    old_acts.stop().await;
    t.drop_db().await;
}

/// A bridge lists its newest jobs and no more than 2,000 at once. Where it can be asked for
/// more, an old open run is followed by its id, and a whole read that came back full reads
/// on into the older jobs.
#[tokio::test]
async fn open_runs_are_followed_by_id_and_a_full_listing_is_read_on() {
    let Some(t) = TestDb::new("follow").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/health"),
        200,
        &fixture("bridge_health_live.json"),
    );
    let ledger = fixture("bridge_history.json");
    recorded.answer(Method::Get, &format!("{BRIDGE}/history.json"), 200, &ledger);
    let st = state_on(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE)],
        recorded.clone(),
    );
    let bridge = st.engines.processor("bridge").unwrap().clone();
    let mut reader = processing::Reader::new(bridge.clone());
    let start = std::time::Instant::now();
    let minute = Duration::from_secs(60);
    let by_id = |recorded: &Recorded| -> Vec<String> {
        recorded
            .urls_seen()
            .iter()
            .filter_map(|u| u.split_once("/jobs?ids=").map(|(_, ids)| ids.to_string()))
            .collect()
    };
    let state_of = |job: &'static str| {
        let pool = t.pool.clone();
        async move {
            processing_store::one(&pool, &format!("bridge:{job}"))
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{job} is stored"))
        }
    };

    // The whole read carries both open runs: nothing is asked for by id.
    let first = reader.pass(&t.pool, start).await.unwrap();
    assert_eq!(first.detail, "12 runs");
    assert_eq!((first.report.open, first.report.followed), (2, 0));
    assert!(by_id(&recorded).is_empty());

    // Newer jobs push the two open runs out of the newest jobs (five here, as if the ledger
    // were long), and the bridge closes one of them. The newest read does not carry them, so
    // the bridge is asked for them by id, the oldest first, and the run closes in this pass.
    let all: serde_json::Value = serde_json::from_str(&ledger).unwrap();
    let mut newest = all.clone();
    newest["jobs"].as_array_mut().unwrap().truncate(5);
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json?limit=60"),
        200,
        &newest.to_string(),
    );
    let mut closed = all["jobs"][6].clone();
    assert_eq!(closed["id"], "20261115T001015Z-cb34e7ec");
    closed["state"] = json!("failed");
    closed["updated"] = json!("2026-11-23T16:20:00Z");
    closed["events"].as_array_mut().unwrap().push(json!({
        "ts": "2026-11-23T16:20:00Z", "event": "failed", "state": "failed",
        "actor": "bridge-api", "error": "the worker gave up"
    }));
    let still_open = all["jobs"][7].clone();
    assert_eq!(still_open["id"], "20261111T214740Z-e90af04d");
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids="),
        200,
        &json!({"jobs": [closed, still_open], "missing": []}).to_string(),
    );
    let followed = reader.pass(&t.pool, start + minute).await.unwrap();
    assert_eq!(
        (
            followed.report.read,
            followed.report.listed,
            followed.report.followed,
            followed.report.added,
            followed.report.updated
        ),
        (processing::Read::Newest, 5, 2, 0, 1)
    );
    assert_eq!(followed.detail, "5 newest runs, 2 older open");
    assert_eq!(
        by_id(&recorded),
        vec!["20261111T214740Z-e90af04d,20261115T001015Z-cb34e7ec"]
    );
    let run = state_of("20261115T001015Z-cb34e7ec").await;
    assert_eq!(
        (run.state.as_str(), run.detail.as_deref()),
        ("failed", Some("the worker gave up"))
    );
    assert_eq!(
        run.finished_at,
        Some("2026-11-23T16:20:00Z".parse().unwrap())
    );
    assert_eq!(followed.ok.counts, json!({"runs": 12, "runs_open": 1}));
    // The run that is still open is asked for again with the next pass, alone. A job the
    // bridge has no record of any more stays as the table has it.
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids="),
        200,
        r#"{"jobs": [], "missing": ["20261111T214740Z-e90af04d"]}"#,
    );
    let again = reader.pass(&t.pool, start + 2 * minute).await.unwrap();
    assert_eq!(again.detail, "5 newest runs");
    assert_eq!(
        by_id(&recorded).last().unwrap(),
        "20261111T214740Z-e90af04d"
    );
    assert_eq!(state_of("20261111T214740Z-e90af04d").await.state, "staged");
    // A bridge that fails that question is not down: the pass says what it could not ask.
    recorded.answer(Method::Get, &format!("{BRIDGE}/jobs?ids="), 503, "");
    let partial = reader.pass(&t.pool, start + 3 * minute).await.unwrap();
    assert!(
        partial
            .detail
            .starts_with("5 newest runs; Open runs not read: "),
        "{}",
        partial.detail
    );
    assert!(partial.unread.is_some() && !partial.again);

    // A whole read that comes back full: the bridge has older jobs. It is asked for them
    // page by page, from the oldest job of the listing on, until it names no next page.
    let base: chrono::DateTime<chrono::Utc> = "2026-06-01T00:00:00Z".parse().unwrap();
    let id_of = |n: u32| {
        let at = base - chrono::Duration::minutes(i64::from(n));
        format!("{}-{n:08x}", at.format("%Y%m%dT%H%M%SZ"))
    };
    let job = |n: u32| {
        let at = (base - chrono::Duration::minutes(i64::from(n)))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        json!({
            "id": id_of(n), "created": at, "updated": at, "mode": "hevc",
            "trigger": "bridge_rules", "state": "promoted",
            "source": {"path": format!("/media/elsewhere/A Show/Season 01/A Show - S01E{:02} - {n}.mkv", n % 90 + 1), "size": 1000 + n}
        })
    };
    let listing: Vec<serde_json::Value> = (0..2000).map(job).collect();
    let long = Recorded::new();
    long.answer(
        Method::Get,
        &format!("{BRIDGE}/health"),
        200,
        &fixture("bridge_health_live.json"),
    );
    long.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json"),
        200,
        &json!({"jobs": listing}).to_string(),
    );
    long.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?before={}", id_of(1999)),
        200,
        &json!({"jobs": [job(2000), job(2001), job(2002)], "next": id_of(2002), "scanned": 3})
            .to_string(),
    );
    long.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?before={}", id_of(2002)),
        200,
        &json!({"jobs": [job(2003), job(2004)], "next": null, "scanned": 2}).to_string(),
    );
    long.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids="),
        200,
        r#"{"jobs": [], "missing": ["20261111T214740Z-e90af04d"]}"#,
    );
    let long_st = state_on(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE)],
        long.clone(),
    );
    let long_bridge = long_st.engines.processor("bridge").unwrap().clone();
    let whole = processing::pass(&t.pool, &long_bridge, processing::Read::Whole)
        .await
        .unwrap();
    assert_eq!(
        (
            whole.report.listed,
            whole.report.older,
            whole.report.rest,
            whole.report.added
        ),
        (2000, 5, processing::Rest::Nothing, 2005)
    );
    assert_eq!(whole.detail, "2,005 runs");
    assert_eq!(whole.unread, None);
    assert_eq!(
        processing_store::counts(&t.pool).await.unwrap().total,
        12 + 2005
    );
    let pages = |recorded: &Recorded| -> Vec<String> {
        recorded
            .urls_seen()
            .iter()
            .filter_map(|u| {
                u.split_once("/jobs?before=")
                    .map(|(_, rest)| rest.to_string())
            })
            .collect()
    };
    assert_eq!(
        pages(&long),
        vec![
            format!("{}&limit=2000", id_of(1999)),
            format!("{}&limit=2000", id_of(2002))
        ]
    );
    // The stored open run this read did not carry was asked for by id, and the bridge was
    // never asked for its jobs by state, which has it read its whole ledger.
    assert_eq!(by_id(&long), vec!["20261111T214740Z-e90af04d"]);
    assert!(long.urls_seen().iter().all(|u| !u.contains("state=")));
    assert!(long.methods_seen().iter().all(|m| *m == Method::Get));
    // An ordinary pass reads the newest alone and no page.
    let ordinary = processing::pass(&t.pool, &long_bridge, processing::Read::Newest)
        .await
        .unwrap();
    assert_eq!(ordinary.report.older, 0);
    assert_eq!(pages(&long).len(), 2);

    // A ledger longer than one whole read goes back to: ten pages, and the line says so.
    let endless = Recorded::new();
    endless.answer(
        Method::Get,
        &format!("{BRIDGE}/health"),
        200,
        &fixture("bridge_health_live.json"),
    );
    endless.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json"),
        200,
        &json!({"jobs": listing}).to_string(),
    );
    endless.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids="),
        200,
        r#"{"jobs": [], "missing": []}"#,
    );
    let older = |page: u32| format!("20000101T0000{page:02}Z-00000000");
    endless.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?before={}", id_of(1999)),
        200,
        &json!({"jobs": [], "next": older(0)}).to_string(),
    );
    for page in 0..12 {
        endless.answer(
            Method::Get,
            &format!("{BRIDGE}/jobs?before={}", older(page)),
            200,
            &json!({"jobs": [], "next": older(page + 1)}).to_string(),
        );
    }
    let endless_st = state_on(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE)],
        endless.clone(),
    );
    let endless_bridge = endless_st.engines.processor("bridge").unwrap().clone();
    let capped = processing::pass(&t.pool, &endless_bridge, processing::Read::Whole)
        .await
        .unwrap();
    assert_eq!(capped.report.rest, processing::Rest::Left);
    assert_eq!(capped.detail, "2,000 newest runs");
    assert_eq!(pages(&endless).len(), processing::OLDER_PAGES);

    // A bridge that cannot be asked for more than its listing: as before, and said so.
    let short = Recorded::new();
    short.answer(
        Method::Get,
        &format!("{BRIDGE}/health"),
        200,
        &fixture("bridge_health.json"),
    );
    short.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json"),
        200,
        &json!({"jobs": listing}).to_string(),
    );
    let short_st = state_on(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE)],
        short.clone(),
    );
    let short_bridge = short_st.engines.processor("bridge").unwrap().clone();
    let full = processing::pass(&t.pool, &short_bridge, processing::Read::Whole)
        .await
        .unwrap();
    assert_eq!(full.report.rest, processing::Rest::NotGiven);
    assert_eq!(full.detail, "2,000 newest runs");
    assert!(
        short.urls_seen().iter().all(|u| !u.contains("/jobs")),
        "{:?}",
        short.urls_seen()
    );
    t.drop_db().await;
}

/// A worker that runs a flow works on a copy of the file in its own cache folder, so the file
/// it reports is not the path the run waits at. The run is joined to it by the footprint of
/// the file: the worker names it, and the worker's record of the waiting file carries it.
/// The worker's answers here are the ones saved while that happened.
#[tokio::test]
async fn a_run_is_working_while_a_worker_runs_a_flow_on_a_copy_of_its_file() {
    let Some(t) = TestDb::new("footprint").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_processing(&recorded, "bridge_health.json");
    // The bridge's job: staged days ago, waiting at its queue path.
    let queue = "/media/processing/queue/movies/audio_4k/Tron (1982) {tmdb-97}/Tron (1982) {imdb-tt0084827} [Remux-2160p Proper][DV HDR10][TrueHD Atmos 7.1][HEVC]-TRiToN.mkv";
    let job = json!({
        "id": "20261120T100000Z-0f0e0d0c", "created": "2026-11-20T10:00:00Z",
        "updated": "2026-11-20T10:00:05Z", "mode": "uhd-audio", "trigger": "tag:bridge-audio",
        "state": "staged", "queue_path": queue,
        "source": {
            "path": "/media/4kmovies/Tron (1982) {tmdb-97}/Tron (1982) {imdb-tt0084827} [Remux-2160p Proper][DV HDR10][TrueHD Atmos 7.1][HEVC]-TRiToN.mkv",
            "size": 48_307_947_000_i64
        },
        "events": [{"ts": "2026-11-20T10:00:05Z", "event": "staged", "actor": "bridgeq"}]
    });
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json"),
        200,
        &json!({"jobs": [job]}).to_string(),
    );
    // The worker as it answered then: its nodes with the busy worker, and its record of the
    // file at that queue path.
    let nodes_at = format!("{TDARR}/api/v2/get-nodes");
    let busy_nodes = fixture("tdarr_nodes_busy_live.json");
    recorded.answer(Method::Get, &nodes_at, 200, &busy_nodes);
    recorded.answer_body(
        Method::Post,
        &format!("{TDARR}/api/v2/cruddb"),
        "audio_4k/Tron (1982)",
        200,
        &fixture("tdarr_file_working_live.json"),
    );
    let env = [("BRIDGE_URL", BRIDGE), ("TDARR_URL", TDARR)];
    let st = state_on(&t.pool, journal.clone(), &env, recorded.clone());
    let bridge = st.engines.processor("bridge").unwrap().clone();
    let read = processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    assert_eq!((read.report.listed, read.report.open), (1, 1));
    let run_id = "bridge:20261120T100000Z-0f0e0d0c";
    let total = |app: &axum::Router, state: &'static str| {
        let app = app.clone();
        async move {
            get_ok(&app, &format!("/api/v1/processing/runs?state={state}")).await["total"]
                .as_i64()
                .unwrap()
        }
    };

    // The worker is on its own copy of the file, and the run is its run all the same: the
    // run is working with the worker's progress, the counts say so, and it is not stuck.
    let app = routes::router(st.clone());
    let page = get_ok(&app, "/api/v1/processing").await;
    assert_eq!(page["workers"].as_array().unwrap().len(), 1);
    let worker = &page["workers"][0];
    assert_ne!(worker["file"], json!(queue));
    assert!(
        worker["file"]
            .as_str()
            .unwrap()
            .starts_with("/media/transcode/"),
        "{worker}"
    );
    assert_eq!(
        (
            &worker["service"],
            &worker["status"],
            &worker["kind"],
            &worker["run"]
        ),
        (
            &json!("tdarr"),
            &json!("Movie Finalizer (Audio)"),
            &json!("transcodegpu"),
            &json!(run_id)
        )
    );
    assert_eq!(
        (
            &page["counts"]["open"],
            &page["counts"]["working"],
            &page["counts"]["waiting"],
            &page["counts"]["stuck"]
        ),
        (&json!(1), &json!(1), &json!(0), &json!(0))
    );
    let run = &page["open"][0];
    assert_eq!(
        (&run["id"], &run["state"], &run["stuck"], &run["stuckWhy"]),
        (
            &json!(run_id),
            &json!("working"),
            &json!(false),
            &json!(null)
        )
    );
    let mut on_it = worker.clone();
    on_it.as_object_mut().unwrap().remove("run");
    assert_eq!(run["worker"], on_it, "the worker's entry, without `run`");
    assert_eq!(
        (
            &run["inWorker"]["service"],
            &run["inWorker"]["state"],
            &run["inWorker"]["words"]
        ),
        (
            &json!("tdarr"),
            &json!("working"),
            &json!("Movie Finalizer (Audio)")
        )
    );
    assert_eq!(total(&app, "working").await, 1);
    assert_eq!(total(&app, "staged").await, 0);
    assert_eq!(total(&app, "stuck").await, 0);
    // The reports the worker keeps of the jobs it ran on the file, by the footprint its busy
    // worker names, newest first, and one report's text, asked on its own. These answers are
    // shaped after the worker's API description: no real one was recorded yet.
    let report_name = "QEdffjm()3.09.00()transcode()d99SYzi()1795471357941.txt";
    let older = "QEdffjm()3.09.00()healthcheck()h1()1795400000000.txt";
    recorded.answer(
        Method::Post,
        &format!("{TDARR}/api/v2/list-footprintId-reports"),
        200,
        &json!([older, report_name]).to_string(),
    );
    recorded.answer(
        Method::Post,
        &format!("{TDARR}/api/v2/read-job-file"),
        200,
        r#"{"text": "Worker started", "isJobRunning": true, "jobReportExists": true}"#,
    );
    let one = get_ok(&app, &format!("/api/v1/processing/runs/{run_id}")).await;
    assert_eq!(
        (&one["state"], &one["worker"], &one["inWorker"]["state"]),
        (&json!("working"), &on_it, &json!("working"))
    );
    assert_eq!(
        (&one["reports"]["service"], &one["reports"]["footprint"]),
        (&json!("tdarr"), &json!("QEdffjm"))
    );
    let listed: Vec<&str> = one["reports"]["reports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, [report_name, older]);
    assert_eq!(
        (
            &one["reports"]["reports"][0]["job"],
            &one["reports"]["reports"][0]["kind"]
        ),
        (&json!("d99SYzi"), &json!("transcode"))
    );
    let text = get_ok(
        &app,
        &format!(
            "/api/v1/processing/runs/{run_id}/reports/{}",
            singularr::core::outbound::encode_component(report_name)
        ),
    )
    .await;
    assert_eq!(
        (
            &text["id"],
            &text["text"],
            &text["running"],
            &text["exists"]
        ),
        (
            &json!(report_name),
            &json!("Worker started"),
            &json!(true),
            &json!(true)
        )
    );
    let asked = recorded
        .calls_sent()
        .into_iter()
        .rfind(|c| c.url.ends_with("/api/v2/read-job-file"))
        .unwrap();
    assert!(
        matches!(&asked.body, Sent::Json(body) if body.contains("\"jobId\":\"d99SYzi\"")),
        "{:?}",
        asked.body
    );
    // A report the worker does not list for this file is not asked for.
    let session = [("x-auth-request-email", "owner@example.com")];
    let (status, _, _) = call(
        &app,
        "GET",
        &format!("/api/v1/processing/runs/{run_id}/reports/other.txt"),
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A worker that names another footprint, and one that reports no job at all, leave the
    // run waiting, whatever the name of the file they are on: what the worker's record says
    // of the run's file stands, and the run is stuck. What the services say is kept a few
    // seconds, so each case asks them through a state of its own.
    let mut another: serde_json::Value = serde_json::from_str(&busy_nodes).unwrap();
    another["TNUn37R"]["workers"]["yearly-yak"]["job"]["footprintId"] = json!("AnOther");
    let mut jobless = another.clone();
    jobless["TNUn37R"]["workers"]["yearly-yak"]
        .as_object_mut()
        .unwrap()
        .remove("job");
    for (case, nodes) in [("another footprint", another), ("no job", jobless)] {
        recorded.answer(Method::Get, &nodes_at, 200, &nodes.to_string());
        let app = routes::router(state_on(&t.pool, journal.clone(), &env, recorded.clone()));
        let page = get_ok(&app, "/api/v1/processing").await;
        let worker = &page["workers"][0];
        assert_eq!(
            (&worker["status"], &worker["run"]),
            (&json!("Movie Finalizer (Audio)"), &json!(null)),
            "{case}"
        );
        assert_eq!(
            (
                &page["counts"]["working"],
                &page["counts"]["waiting"],
                &page["counts"]["stuck"]
            ),
            (&json!(0), &json!(1), &json!(1)),
            "{case}"
        );
        let run = &page["open"][0];
        assert_eq!(
            (&run["state"], &run["worker"], &run["stuck"]),
            (&json!("staged"), &json!(null), &json!(true)),
            "{case}"
        );
        assert_eq!(
            (&run["inWorker"]["state"], &run["inWorker"]["words"]),
            (&json!("done"), &json!("Transcode success")),
            "{case}"
        );
        assert_eq!(total(&app, "working").await, 0, "{case}");
        assert_eq!(total(&app, "staged").await, 1, "{case}");
        assert_eq!(total(&app, "stuck").await, 1, "{case}");
    }
    // Nothing but GET reached a service, but for the worker's reads of its own records and of
    // its reports.
    let reads = ["cruddb", "list-footprintId-reports", "read-job-file"]
        .map(|path| format!("{TDARR}/api/v2/{path}"));
    assert!(
        recorded
            .calls_sent()
            .iter()
            .all(|c| c.method == Method::Get || reads.contains(&c.url))
    );
    t.drop_db().await;
}
