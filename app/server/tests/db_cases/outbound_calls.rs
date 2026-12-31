//! The way out: a failed send or read names no host or path.
use super::*;

/// A send that fails says why in a line a person reads: the bridge's refusal in its own words on
/// one line, every other failure one sentence. A connection's error, which names a host and a
/// path, stays on the act and in the log.
#[tokio::test]
async fn a_send_that_fails_names_no_host_or_path() {
    let Some(t) = TestDb::new("sendwords").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::{UNREACHABLE, encode_component};
    let journal = Journal::new();
    let recorded = Recorded::new();
    ledger_catalog(&t.pool, &journal, &recorded).await;
    record_processing(&recorded, "hush_health_live.json");
    recorded.answer(
        Method::Get,
        &format!("{HUSH}/stage?path="),
        200,
        &fixture("hush_stage_movie_live.json"),
    );
    let out = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &[("HUSH_URL", HUSH)], &out);
    let app = routes::router(st.clone());
    let acts = acts_runtime(&st);
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let bridge = st.engines.processor("hush").unwrap().clone();
    processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    let (status, _, allowed) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/hush",
        &session,
        Some(r#"{"access": "act"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{allowed}");
    let send = json!({"title": "movie-1495", "file": KINGDOM_FILE, "flow": "hevc"}).to_string();
    let stage = format!("{HUSH}/stage");

    // A refusal: the bridge's own words, on one line.
    recorded.answer_once(
        Method::Post,
        &stage,
        422,
        r#"{"staged": false, "reason": "refused", "detail": "hushq:\n  no such\tqueue"}"#,
        &[],
    );
    let (status, _, refused) = send_click(&app, &send).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        refused["detail"],
        "HUSH refused the file: hushq: no such queue"
    );

    // No connection: one sentence. The act keeps the connection's own error.
    recorded.fail_once(Method::Post, &stage, UNREACHABLE);
    let (status, _, unreached) = send_click(&app, &send).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{unreached}");
    assert_eq!(unreached["detail"], "Could not reach HUSH.");
    let act = singularr::core::outbox::act(&t.pool, unreached["act"].as_i64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(act.error_class.as_deref(), Some("error"));
    assert!(act.error.unwrap().contains("10.0.0.60"));

    // The options of the file while the bridge does not answer: said so, in short.
    recorded.fail(Method::Get, &format!("{HUSH}/stage?path="), UNREACHABLE);
    let options = get_ok(
        &app,
        &format!(
            "/api/v1/processing/options?title=movie-1495&file={}",
            encode_component(KINGDOM_FILE)
        ),
    )
    .await;
    assert_eq!(
        (&options["canSend"], &options["why"]),
        (&json!(false), &json!("No answer from HUSH"))
    );
    acts.stop().await;
    t.drop_db().await;
}

/// A failed read of a manager outside an act says why in short on the lines a person reads: an
/// integration's test and the Lab's parse. The error, which names a host, a status and a path,
/// goes to the log.
#[tokio::test]
async fn a_failed_read_of_a_manager_names_no_host_or_path() {
    let Some(t) = TestDb::new("readwords").await else {
        return;
    };
    use serde_json::json;
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "/api/v3/system/status",
        401,
        "untrusted-manager-response",
    );
    recorded.fail(
        Method::Get,
        "/api/v3/parse",
        singularr::core::outbound::UNREACHABLE,
    );
    let out = outbound(recorded.clone());
    let st = state_over(&t.pool, Journal::new(), &[("RADARR_API_KEY", "k")], &out);
    let app = routes::router(st);
    let owner: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let test = "/api/v1/integrations/radarr/test";
    let (status, _, tested) = call(&app, "POST", test, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{tested}");
    assert!(!tested.to_string().contains("untrusted-manager-response"));
    assert_eq!(
        (&tested["ok"], &tested["detail"]),
        (&json!(false), &json!("Unauthorized"))
    );
    let (status, _, parsed) = call(
        &app,
        "POST",
        "/api/v1/releases/shadow/parse",
        &owner,
        Some(r#"{"name": "Damsel.2024.1080p.WEB-DL-FLUX", "arr": "radarr"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{parsed}");
    assert_eq!(parsed["detail"], "Could not reach radarr.");
    t.drop_db().await;
}
