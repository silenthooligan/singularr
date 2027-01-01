//! The outbox, the job runtime and the journal: one send per key, confirmation by read, the sweep.
use super::*;

/// A pass this process does not run is forgotten at start: its failing row would keep its
/// integration down for good. While a pass fails, the integration's last success is that pass's.
#[tokio::test]
async fn a_pass_this_process_does_not_run_is_forgotten_at_start() {
    let Some(t) = TestDb::new("stale_pass").await else {
        return;
    };
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[("RADARR_API_KEY", "a-key")]);
    let passes = st.engines.passes(true);
    for pass in ["titles", "queue", "history"] {
        assert!(passes.contains(&("radarr".to_string(), pass)), "{passes:?}");
    }
    assert!(
        st.engines.passes(false).is_empty(),
        "with the sync off no loop runs"
    );
    let ok = || {
        Ok(PassOk::new(
            Duration::from_millis(5),
            serde_json::json!({ "titles": 1 }),
        ))
    };
    st.engines
        .report(&t.pool, &journal, "radarr", "titles", ok())
        .await
        .unwrap();
    st.engines
        .report(
            &t.pool,
            &journal,
            "radarr",
            "retired",
            Err("gone for good".into()),
        )
        .await
        .unwrap();
    let radarr = |all: Vec<_>| {
        all.into_iter()
            .find(|s: &singularr::engines::model::EngineStatus| s.engine == "radarr")
            .unwrap()
    };
    let down = radarr(statuses(&t.pool, &st.engines).await.unwrap());
    assert!(!down.ok);
    assert_eq!(down.last_error.as_deref(), Some("gone for good"));
    assert_eq!(down.last_ok_at, None, "the failing pass never succeeded");

    // At start the row of the pass no loop runs goes. The titles pass alone is left.
    assert_eq!(
        st.engines.forget_other_passes(&t.pool, true).await.unwrap(),
        1
    );
    let up = radarr(statuses(&t.pool, &st.engines).await.unwrap());
    assert!(up.ok && up.last_error.is_none(), "{up:?}");
    assert!(up.last_ok_at.is_some());
    t.drop_db().await;
}

/// The jobs of the runtime read no integration. Run once each, they leave the pass rows (B4) as
/// they were. The passes the loops report on stay the same. `forget_other_passes` keeps the same
/// rows. `GET /api/v1/jobs` lists the folder scans from their schedules with the ids and the
/// intervals of their loops. The index and the dispatcher are not listed. A listed scan runs now
/// with `POST /api/v1/jobs/{id}/run`.
#[tokio::test]
async fn the_runtimes_jobs_leave_the_pass_rows_alone() {
    let Some(t) = TestDb::new("jobs_passes").await else {
        return;
    };
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[("RADARR_API_KEY", "a-key")]);
    let ok = PassOk::new(Duration::from_millis(5), serde_json::json!({ "titles": 1 }));
    st.engines
        .report(&t.pool, &journal, "radarr", "titles", Ok(ok))
        .await
        .unwrap();
    let before = pass_rows(&t.pool).await;
    assert_eq!(
        before,
        vec![("radarr".to_string(), "titles".to_string(), true)]
    );
    let passes = st.engines.passes(true);

    let schedules = runtime_jobs::schedules(&st.config, &st.settings, None);
    assert!(
        schedules.iter().all(|s| s.integration.is_none()),
        "{schedules:?}"
    );
    // The guide catalog's job has its own tests (`guides_db.rs`). This start has no handler for
    // it: its schedule is not written.
    let schedules: Vec<_> = schedules
        .into_iter()
        .filter(|s| s.kind != singularr::guides::KIND)
        .collect();
    let jobs = start_jobs(&st).await;
    for s in &schedules {
        let ended = runtime::run_and_wait(&t.pool, &s.key, serde_json::json!({}))
            .await
            .unwrap();
        assert!(ended.is_some(), "{} ran", s.key);
    }

    let app = routes::router(st.clone());
    let owner: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, panel) = call(&app, "GET", "/api/v1/jobs", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{panel}");
    let listed: Vec<(String, u64)> = panel["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| {
            (
                j["id"].as_str().unwrap().to_string(),
                j["every"].as_u64().unwrap(),
            )
        })
        .filter(|(id, _)| id.starts_with("folder:") || id.starts_with("singularr:"))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("folder:home-movies".to_string(), 21_600),
            ("folder:music".to_string(), 21_600)
        ]
    );
    let music = panel["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == "folder:music")
        .unwrap();
    assert_eq!(music["label"], "Music library scan");
    assert!(music["lastResult"].is_string(), "{music}");
    assert_eq!(music["runs"], 1);
    let (status, _, _) = call(&app, "POST", "/api/v1/jobs/folder:music/run", &owner, None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    for unknown in ["singularr:index", "folder:movie-folders"] {
        let (status, _, _) = call(
            &app,
            "POST",
            &format!("/api/v1/jobs/{unknown}/run"),
            &owner,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    }
    jobs.stop().await;

    assert_eq!(pass_rows(&t.pool).await, before, "no job wrote a pass row");
    assert_eq!(st.engines.passes(true), passes);
    assert_eq!(
        st.engines.forget_other_passes(&t.pool, true).await.unwrap(),
        0
    );
    assert_eq!(pass_rows(&t.pool).await, before);
    t.drop_db().await;
}

/// A bridge retry is for the chosen catalog row even when the title,
/// filename and flow would otherwise be identical.
#[tokio::test]
async fn selected_copy_is_part_of_the_bridge_request() {
    let Some(t) = TestDb::new("acts_selected_copy").await else {
        return;
    };
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &Journal::new(), &recorded).await;
    let acts = acts_runtime(&st);
    let app = routes::router(st.clone());
    let copy: i64 = sqlx::query_scalar("SELECT id FROM copies WHERE engine_file_id=18475")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let headers = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "chosen-copy"),
    ];
    let runs = "/api/v1/processing/runs";
    let mut body =
        serde_json::json!({"title":"movie-763215","file":DAMSEL_FILE,"flow":"audio","copyId":copy});
    // A second catalog row names the same source through a dot and
    // redundant separators. A bridge must refuse it before staging.
    let duplicate: i64 = sqlx::query_scalar(
        "INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
           relative_path,release_name,name_source,parsed,held,size_bytes)
         SELECT title_id,library_id,engine,engine_title_id,999991,'.//' || relative_path,
           release_name,name_source,parsed,held,size_bytes FROM copies WHERE id=$1 RETURNING id",
    )
    .bind(copy)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let (status, _, refused) = call(&app, "POST", runs, &headers, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(staged_calls(&recorded), 0);
    sqlx::query("DELETE FROM copies WHERE id=$1")
        .bind(duplicate)
        .execute(&t.pool)
        .await
        .unwrap();
    let (status, _, first) = call(&app, "POST", runs, &headers, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let (status, _, repeat) = call(&app, "POST", runs, &headers, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::CREATED, "{repeat}");
    assert_eq!(first["act"], repeat["act"]);
    body["copyId"] = serde_json::json!(copy + 1);
    let (status, _, mismatch) = call(&app, "POST", runs, &headers, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{mismatch}");
    assert_eq!(mismatch["code"], "singularr.idempotency_mismatch");
    assert_eq!(staged_calls(&recorded), 1);
    acts.stop().await;
    t.drop_db().await;
}

/// An act's key is its request: two posts with one key send once. The key with another request
/// is refused. A double click without a key sends once. `GET /api/v1/acts/{id}` reads the act,
/// for the owner alone.
#[tokio::test]
async fn two_posts_with_one_key_send_once() {
    let Some(t) = TestDb::new("acts_key").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &journal, &recorded).await;
    let acts = acts_runtime(&st);
    let app = routes::router(st.clone());
    let runs = "/api/v1/processing/runs";
    let damsel = json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio"}).to_string();
    let keyed = |key: &'static str| {
        [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key),
        ]
    };
    let (status, _, first) = call(&app, "POST", runs, &keyed("k-1"), Some(&damsel)).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let (status, _, second) = call(&app, "POST", runs, &keyed("k-1"), Some(&damsel)).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    assert_eq!(second["act"], first["act"]);
    assert_eq!(second["run"]["id"], "bridge:20261123T160500Z-0a1b2c3d");
    assert_eq!(staged_calls(&recorded), 1, "one send");
    // The key with another request.
    let strip = json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "strip"}).to_string();
    let (status, _, refused) = call(&app, "POST", runs, &keyed("k-1"), Some(&strip)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        (&refused["code"], &refused["act"]),
        (&json!("singularr.idempotency_mismatch"), &first["act"])
    );
    assert_eq!(staged_calls(&recorded), 1);
    // The act as it stands.
    let act = get_ok(&app, &format!("/api/v1/acts/{}", first["act"])).await;
    assert_eq!(
        (
            &act["state"],
            &act["integration"],
            &act["action"],
            &act["actor"],
            &act["attempts"]
        ),
        (
            &json!("confirmed"),
            &json!("bridge"),
            &json!("send"),
            &json!("user:owner@example.com"),
            &json!(1)
        )
    );
    assert_eq!(
        (&act["request"]["path"], &act["request"]["flow"]),
        (
            &json!(format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}")),
            &json!("audio")
        )
    );
    assert_eq!(
        act["result"]["confirmed"]["run"],
        "bridge:20261123T160500Z-0a1b2c3d"
    );
    // A double click without a key: one act, one send.
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, x) = call(&app, "POST", runs, &session, Some(&damsel)).await;
    assert_eq!(status, StatusCode::CREATED, "{x}");
    let (status, _, y) = call(&app, "POST", runs, &session, Some(&damsel)).await;
    assert_eq!(status, StatusCode::CREATED, "{y}");
    assert_ne!(x["act"], first["act"]);
    assert_eq!(x["act"], y["act"]);
    assert_eq!(staged_calls(&recorded), 2);
    // A key that is no key.
    let (status, _, bad) = call(&app, "POST", runs, &keyed("two words"), Some(&damsel)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    // An act is read by the owner and the keys that hold its area: a key granted every area
    // but `processing` reads no send.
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
    let (status, _, _) = call(
        &app,
        "GET",
        &format!("/api/v1/acts/{}", first["act"]),
        &[("authorization", bearer.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "GET", "/api/v1/acts/999999", &session, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    acts.stop().await;
    t.drop_db().await;
}

/// A send whose answer is lost ends confirmed by its read: the run it opened shows. A send that
/// timed out is unknown: a second send of the file and the flow is that act. The owner marks it
/// not sent: it fails. The file is free for a new send.
#[tokio::test]
async fn an_unconfirmed_send_ends_confirmed_by_its_read_or_failed_by_the_owner() {
    let Some(t) = TestDb::new("acts_unknown").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &journal, &recorded).await;
    let acts = acts_runtime(&st);
    let app = routes::router(st.clone());
    let stage = format!("{BRIDGE}/stage");
    let damsel_path = format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}");
    let damsel = json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio"}).to_string();
    // The answer is lost: no clear answer.
    recorded.fail_once(Method::Post, &stage, "connection reset by peer");
    let lost_key = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "send-lost"),
    ];
    let (status, _, lost) = call(
        &app,
        "POST",
        "/api/v1/processing/runs",
        &lost_key,
        Some(&damsel),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    assert_eq!(lost["code"], "singularr.unconfirmed");
    let act = lost["act"].as_i64().expect("the problem names its act");
    let read = |id: i64| {
        let app = app.clone();
        async move { get_ok(&app, &format!("/api/v1/acts/{id}")).await }
    };
    assert_eq!(read(act).await["state"], "unknown");
    // The run the send opened shows: the next read confirms it. The send is journaled.
    sqlx::query(
        "INSERT INTO processing_runs
             (id, integration, job_id, flow, trigger_text, state, created_at, source_path, raw)
         VALUES ('bridge:j-lost', 'bridge', 'j-lost', 'audio', 'api:singularr', 'staged', now(),
                 $1, '{}')",
    )
    .bind(&damsel_path)
    .execute(&t.pool)
    .await
    .unwrap();
    // The first read's job runs at once: it may find the run before this read does, while it
    // reads or before it starts. Either way a read confirms the act.
    let line = st.outbox().confirm(act, 1, 2).await.unwrap();
    assert!(
        matches!(
            line.as_str(),
            "Confirmed" | "Settled meanwhile" | "Already confirmed"
        ),
        "{line}"
    );
    let confirmed = read(act).await;
    assert_eq!(
        (
            &confirmed["state"],
            &confirmed["result"]["confirmed"]["run"]
        ),
        (&json!("confirmed"), &json!("bridge:j-lost"))
    );
    let journaled = get_ok(&app, "/api/v1/journal?kind=processing.sent").await;
    assert_eq!(journaled["events"][0]["body"]["run"], "bridge:j-lost");
    assert_eq!(staged_calls(&recorded), 1);
    // The send again under its key, its run open now: that act, nothing sent again.
    let (status, _, replay) = call(
        &app,
        "POST",
        "/api/v1/processing/runs",
        &lost_key,
        Some(&damsel),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{replay}");
    assert_eq!(replay["act"], json!(act));
    assert_eq!(staged_calls(&recorded), 1);

    // A timeout: unknown. A second send of the file and the flow is that act: no second call.
    let kingdom = json!({"title": "movie-1495", "file": KINGDOM_FILE, "flow": "hevc"}).to_string();
    recorded.fail(Method::Post, &stage, singularr::core::outbound::TIMED_OUT);
    let (status, _, timed_out) = send_click(&app, &kingdom).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{timed_out}");
    let (status, _, again) = send_click(&app, &kingdom).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{again}");
    assert_eq!(again["act"], timed_out["act"]);
    assert_eq!(staged_calls(&recorded), 2);
    // The owner marks it not sent: it fails. Only an unconfirmed act takes that word.
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let not_sent = format!("/api/v1/acts/{}/not-sent", timed_out["act"]);
    let (status, _, marked) = call(&app, "POST", &not_sent, &session, None).await;
    assert_eq!(status, StatusCode::OK, "{marked}");
    assert_eq!(
        (&marked["state"], &marked["errorClass"], &marked["error"]),
        (&json!("failed"), &json!("by_hand"), &json!("Not sent"))
    );
    let (status, _, twice) = call(&app, "POST", &not_sent, &session, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{twice}");
    // The file is free: a new send goes through.
    recorded.answer_once(
        Method::Post,
        &stage,
        201,
        &fixture("bridge_stage_staged.json"),
        &[],
    );
    let (status, _, sent) = send_click(&app, &kingdom).await;
    assert_eq!(status, StatusCode::CREATED, "{sent}");
    assert_ne!(sent["act"], timed_out["act"]);
    assert_eq!(staged_calls(&recorded), 3);
    acts.stop().await;
    t.drop_db().await;
}

/// An act goes out only while Singularr may still do it: one whose action's access was taken
/// back while it waited fails before anything is sent. A pending act is cancelled before a worker
/// takes it. A rule's claim of a cancelled act frees its file.
#[tokio::test]
async fn an_act_is_refused_when_its_access_changed_or_cancelled_while_pending() {
    let Some(t) = TestDb::new("acts_refused").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    use singularr::processing::rules::{NewLog, RuleBody, RuleConditions};
    use singularr::processing::sends::{self, RuleSend};
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &journal, &recorded).await;
    let outbox = st.outbox();
    let damsel =
        singularr::catalog::store::title_refs(&t.pool, &[title_with_tmdb(&t.pool, 763215).await])
            .await
            .unwrap()
            .remove(0);
    let damsel_path = format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}");
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let act = outbox
        .enqueue(
            &mut tx,
            sends::by_hand(
                "bridge",
                &damsel,
                &damsel_path,
                "audio",
                "user:owner@example.com",
                "api:user:owner@example.com:c-1".to_string(),
            ),
        )
        .await
        .unwrap()
        .into_act();
    tx.commit().await.unwrap();
    // The access is taken back before a worker takes the act.
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "bridge",
            Access::Read,
        )
        .await
        .unwrap();
    deliver_acts(&st).await;
    let refused = singularr::core::outbox::act(&t.pool, act.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            refused.state.as_str(),
            refused.error_class.as_deref(),
            refused.attempts
        ),
        ("failed", Some("access"), 0)
    );
    assert_eq!(staged_calls(&recorded), 0, "nothing left for the bridge");
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    // A rule's claim and its act, pending: the owner cancels it.
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "bridge",
            Access::Act,
        )
        .await
        .unwrap();
    let mut conn = t.pool.acquire().await.unwrap();
    let rule = processing_store::insert_rule(
        &mut conn,
        &RuleBody {
            name: "Opus audio".to_string(),
            enabled: true,
            when: "request".to_string(),
            at_once: None,
            conditions: RuleConditions {
                file: serde_json::from_value(json!({"audio_codec": ["Opus"]})).unwrap(),
                ..RuleConditions::default()
            },
            service: "bridge".to_string(),
            flow: "audio".to_string(),
        },
        "user:owner@example.com",
    )
    .await
    .unwrap();
    drop(conn);
    let entry = NewLog {
        claimed: false,
        import_identity: None,
        rule_id: rule.id,
        rule_version: rule.version,
        event_id: None,
        title_id: Some(damsel.id),
        copy_id: Some(7),
        path: damsel_path.clone(),
        service: "bridge".to_string(),
        flow: "audio".to_string(),
        outcome: "sending",
        detail: None,
        evidence: None,
        run_id: None,
    };
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let claim = processing_store::claim_send(tx.conn(), &entry)
        .await
        .unwrap()
        .unwrap();
    let pending = outbox
        .enqueue(
            &mut tx,
            sends::by_rule(RuleSend {
                rule: rule.id,
                copy: 7,
                claim,
                service: "bridge",
                title: &damsel,
                path: &damsel_path,
                flow: "audio",
                event: None,
            }),
        )
        .await
        .unwrap()
        .into_act();
    processing_store::name_act(tx.conn(), claim, pending.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let cancel = format!("/api/v1/acts/{}/cancel", pending.id);
    let (status, _, cancelled) = call(&app, "POST", &cancel, &session, None).await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["state"], "cancelled");
    let (status, _, twice) = call(&app, "POST", &cancel, &session, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{twice}");
    let freed = processing_store::rule_log(&t.pool, rule.id, 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        (freed.outcome.as_str(), freed.detail.as_deref()),
        ("held", Some("Canceled"))
    );
    assert!(
        processing_store::sent_paths(&t.pool, std::slice::from_ref(&damsel_path))
            .await
            .unwrap()
            .is_empty(),
        "the file is free"
    );
    deliver_acts(&st).await;
    assert_eq!(staged_calls(&recorded), 0, "a cancelled act is never sent");
    t.drop_db().await;
}

/// Migration 0029 turns each claim of 0028 in `sending` into an unconfirmed act that holds the
/// open key of its file and flow. The claim names the act. A settled row names none. The claim's
/// job and 0028's index of the claims by service are gone.
#[tokio::test]
async fn the_outbox_migration_turns_a_sending_claim_into_an_unconfirmed_act() {
    let Some(t) = TestDb::bare("m0029").await else {
        return;
    };
    use serde_json::json;
    db::MIGRATOR
        .run_to(28, &t.pool)
        .await
        .expect("the migrations before 0029 apply");
    let pending = db::pending_migrations(&t.pool).await.unwrap();
    assert!(pending[0].starts_with("29 "), "{pending:?}");
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('tmdb:movie:763215', 'movie', 763215, 'Damsel', 'damsel', 2024) RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let rule: i64 = sqlx::query_scalar(
        "INSERT INTO processing_rules (name, enabled, run_on, service, flow, created_by, updated_by)
         VALUES ('Opus audio', true, 'import', 'bridge', 'audio', 'user:o', 'user:o') RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let row = |path: &'static str, outcome: &'static str| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO processing_rule_log
                 (rule_id, rule_version, at, event_id, title_id, copy_id, path, service, flow,
                  outcome, detail, job_id)
             VALUES ($1, 1, '2026-11-24T10:00:00Z', 41, $2, 7, $3, 'bridge', 'audio', $4,
                     CASE WHEN $4 = 'sending' THEN 'No clear answer' END, 12)
             RETURNING id",
        )
        .bind(rule)
        .bind(title)
        .bind(path)
        .bind(outcome)
        .fetch_one(&t.pool)
    };
    let claim = row("/movies/Damsel (2024)/Damsel.mkv", "sending")
        .await
        .unwrap();
    let sent = row("/movies/Damsel (2024)/Damsel.2160p.mkv", "sent")
        .await
        .unwrap();

    db::migrate(&t.pool).await.expect("0029 applies");
    assert!(db::pending_migrations(&t.pool).await.unwrap().is_empty());
    let named = |id: i64| {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT act_id FROM processing_rule_log WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let act_id = named(claim).await.expect("the claim names its act");
    assert_eq!(named(sent).await, None);
    let act = singularr::core::outbox::act(&t.pool, act_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            act.integration.as_str(),
            act.action.as_str(),
            act.state.as_str(),
            act.attempts,
            act.error.as_deref(),
            act.error_class.as_deref(),
        ),
        (
            "bridge",
            "send",
            "unknown",
            1,
            Some("No clear answer"),
            Some("unknown")
        )
    );
    assert_eq!(act.idempotency_key, format!("rule:{rule}:7:{claim}"));
    assert_eq!(
        act.open_key.as_deref(),
        Some("send:bridge:/movies/Damsel (2024)/Damsel.mkv:audio")
    );
    assert_eq!(
        (act.actor, act.caused_by),
        (format!("rule:{rule}"), Some(41))
    );
    assert_eq!(
        (act.subject_type.as_deref(), act.subject_id),
        (Some("title"), Some(title.to_string()))
    );
    assert_eq!(
        act.request,
        json!({
            "path": "/movies/Damsel (2024)/Damsel.mkv",
            "flow": "audio",
            "title": {"id": title, "kind": "movie", "tmdb_id": 763215, "title": "Damsel",
                      "year": 2024}
        })
    );
    assert_eq!(act.sent_at, Some(act.created_at));
    // Its hash is the request's text alone, as the column says of a converted act.
    let own: bool = sqlx::query_scalar(
        "SELECT request_hash = encode(sha256(convert_to(request::text, 'UTF8')), 'hex')
         FROM acts WHERE id = $1",
    )
    .bind(act_id)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert!(own);
    // The act holds the file and the flow: a second act of them is refused by the index.
    let second = sqlx::query(
        "INSERT INTO acts (integration, kind, action, idempotency_key, open_key, request_hash,
                           request, actor)
         VALUES ('bridge', 'bridge', 'send', 'api:x:k', $1, 'h', '{}', 'user:o')",
    )
    .bind(act.open_key.as_deref())
    .execute(&t.pool)
    .await;
    let code = second
        .as_ref()
        .err()
        .and_then(|e| e.as_database_error())
        .and_then(|e| e.code())
        .map(|c| c.to_string());
    assert_eq!(
        code.as_deref(),
        Some("23505"),
        "the open key holds: {second:?}"
    );
    let gone: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM information_schema.columns
                 WHERE table_name = 'processing_rule_log' AND column_name = 'job_id'),
                (SELECT count(*) FROM pg_indexes WHERE indexname = 'processing_rule_log_sending')",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(gone, (0, 0));
    t.drop_db().await;
}

/// The sweep settles an act no job of its own moves, once it stood unchanged a while. A grab the
/// manager took whose read's job died is unconfirmed: the bell offers Mark not sent. A removal
/// whose send's job is gone fails before anything went out: a new removal of the download is an
/// act of its own. It is sent.
#[tokio::test]
async fn the_sweep_settles_an_act_no_job_moves() {
    let Some(t) = TestDb::new("acts_sweep").await else {
        return;
    };
    use serde_json::json;
    use singularr::acquire::acts;
    use singularr::core::outbox::{SWEEP_AFTER, SWEEP_MAX};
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
    let grab = json!({"guid": GRAB_GUID, "indexerId": 17}).to_string();
    let acts_running = acts_runtime(&st);
    let (status, _, grabbed) = call(
        &app,
        "POST",
        "/api/v1/titles/movie-763215/grab",
        &keyed("w-1"),
        Some(&grab),
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{grabbed}");
    let grab_id = grabbed["act_id"].as_i64().unwrap();
    // A removal of the refused download, left pending.
    let mut new = acts::remove(
        "radarr",
        "Radarr",
        None,
        acts::DownloadRef {
            hash: REFUSED_HASH,
            name: "The.Devil.Wears.Prada.2006.Open.Matte.BRRip.1080p.x264.DD5.1.gerald99",
        },
        1374604330,
        false,
        "user:owner@example.com",
    );
    new.key = "api:user:owner@example.com:w-2".to_string();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let removal = outbox.enqueue(&mut tx, new).await.unwrap().into_act();
    tx.commit().await.unwrap();
    // The grab's read and the removal's send died for good. Both stood unchanged a while.
    let ids = [grab_id, removal.id];
    sqlx::query(
        "UPDATE jobs SET state = 'dead', finished_at = now()
         WHERE state = 'queued' AND (payload->>'act')::bigint = ANY($1)",
    )
    .bind(&ids[..])
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE acts SET updated_at = now() - interval '11 minutes' WHERE id = ANY($1)")
        .bind(&ids[..])
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(outbox.sweep(SWEEP_AFTER, SWEEP_MAX).await.unwrap(), 2);
    let item = act_item(&app, grab_id).await;
    assert_eq!(
        (&item["tone"], &item["detail"]),
        (
            &json!("warn"),
            &json!(format!("Unconfirmed: Grab of {GRAB_NAME}"))
        )
    );
    let failed = singularr::core::outbox::act(&t.pool, removal.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            failed.state.as_str(),
            failed.error_class.as_deref(),
            failed.attempts
        ),
        ("failed", Some("stranded"), 0)
    );
    // Its download is free: a new removal is an act of its own. It is sent.
    let acts_running = acts_runtime(&st);
    let (status, _, again) = call(
        &app,
        "DELETE",
        &format!(
            "/api/v1/activity/queue/q-{}?blocklist=false",
            REFUSED_HASH.to_ascii_lowercase()
        ),
        &keyed("w-3"),
        None,
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_ne!(again["act_id"], json!(removal.id));
    let removals = acts_sent(&recorded)
        .iter()
        .filter(|(m, _, _)| *m == Method::Delete)
        .count();
    assert_eq!(removals, 1);
    t.drop_db().await;
}

/// An unclear change is being checked while its reads run: a second ask answers 409
/// `Unconfirmed, checking`. After its last read the answer sends the owner to its item. The owner
/// marks it done: it is confirmed by hand, journaled in the owner's name with what the worker took. Its key is free. Only an unknown act takes that word.
#[tokio::test]
async fn an_unclear_change_is_checked_then_marked_done_by_the_owner() {
    let Some(t) = TestDb::new("worker_checking").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = tdarr_worker(&t, &journal, &recorded).await;
    let app = routes::router(st.clone());
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let pause = "/api/v1/processing/workers/tdarr/nodes/TNUn37R/pause";
    let paused = json!({"paused": true}).to_string();
    recorded.fail_once(
        Method::Post,
        &format!("{TDARR}/api/v2/update-node"),
        "connection reset by peer",
    );
    let acts_running = acts_runtime(&st);
    let (status, _, unclear) = call(&app, "POST", pause, &session, Some(&paused)).await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{unclear}");
    let id = unclear["act"].as_i64().unwrap();
    // Its reads still to come: it is being checked.
    let (status, _, checking) = call(&app, "POST", pause, &session, Some(&paused)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{checking}");
    assert_eq!(
        (&checking["title"], &checking["detail"], &checking["act"]),
        (
            &json!("Unconfirmed, checking"),
            &json!("Pause of Tdarr-Node-5090 is being checked."),
            &json!(id)
        )
    );
    // Tdarr answers no read: after the last the act waits for the owner.
    recorded.fail(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        "connection reset by peer",
    );
    deliver_acts(&st).await;
    tdarr_as(
        &recorded,
        4,
        false,
        "d99SYzi",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    let unknown = singularr::core::outbox::act(&t.pool, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((unknown.state.as_str(), unknown.attempts), ("unknown", 1));
    let (status, _, waits) = call(&app, "POST", pause, &session, Some(&paused)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{waits}");
    assert_eq!(
        (&waits["title"], &waits["detail"]),
        (
            &json!("Unconfirmed"),
            &json!(
                "Pause of Tdarr-Node-5090 is unconfirmed: mark it done or not sent in Needs attention first."
            )
        )
    );
    // The owner saw it paused in Tdarr: Mark done.
    let done_at = format!("/api/v1/acts/{id}/done");
    let (status, _, done) = call(&app, "POST", &done_at, &session, None).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(
        (&done["state"], &done["errorClass"]),
        (&json!("confirmed"), &json!("done_by_hand"))
    );
    let (status, _, twice) = call(&app, "POST", &done_at, &session, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{twice}");
    assert_eq!(twice["title"], "Already sent");
    let page = get_ok(&app, "/api/v1/journal?kind=act.confirmed").await;
    assert!(
        page.to_string()
            .contains("Marked done on Tdarr: Pause of Tdarr-Node-5090"),
        "{page}"
    );
    let changed = get_ok(&app, "/api/v1/journal?kind=processing.worker").await;
    assert!(
        changed.to_string().contains("Tdarr-Node-5090 paused"),
        "{changed}"
    );
    // Its key is free: the next change is sent.
    let acts_running = acts_runtime(&st);
    let (status, _, resumed) = call(
        &app,
        "POST",
        pause,
        &session,
        Some(&json!({"paused": false}).to_string()),
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_ne!(resumed["act_id"], json!(id));
    t.drop_db().await;
}
