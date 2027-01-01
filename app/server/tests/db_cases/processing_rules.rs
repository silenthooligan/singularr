//! Processing rules: their pass as a job, the claim before a send, the cursor, the sends' migrations.
use super::*;

/// The passes of the processing services, the processing rules and the intents are jobs of the
/// runtime (B9c). A service's pass and the rules are listed with the ids and intervals of their
/// loops. The intents are not. A whole read writes `ledger.whole_at`. A pass looks for stuck runs
/// when `stuck.at` is 300 s old or missing. A process that holds no libraries and flows of a worker
/// reads them with its first pass, though a whole read stands. The rules' first pass marks where
/// the journal stands in `rules.cursor`.
#[tokio::test]
async fn the_processing_and_intents_passes_run_as_jobs() {
    let Some(t) = TestDb::new("sync_jobs_processing").await else {
        return;
    };
    let recorded = Recorded::new();
    record_processing(&recorded, "bridge_health_live.json");
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("BRIDGE_URL", BRIDGE),
            ("TDARR_URL", TDARR),
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
        ],
        recorded.clone(),
    );
    // The worker's whole read stands from before this process. Its first pass reads the newest
    // jobs alone. It reads the worker's libraries and flows all the same.
    let whole_before = chrono::Utc::now() - chrono::Duration::minutes(5);
    let mut conn = t.pool.acquire().await.unwrap();
    claims::mark(&mut conn, "tdarr", "ledger.whole_at", whole_before)
        .await
        .unwrap();
    drop(conn);
    let worker = st.engines.processor("tdarr").unwrap().clone();
    assert!(worker.setup().is_none());
    let (jobs, sync) = start_sync_jobs(&st).await;
    let run = |key: &'static str| {
        let pool = t.pool.clone();
        async move {
            let ended = runtime::run_and_wait(&pool, key, serde_json::json!({}))
                .await
                .unwrap()
                .unwrap();
            assert!(ended.ok(), "{key}: {ended:?}");
            ended
        }
    };
    for key in [
        "bridge:processing",
        "tdarr:processing",
        "singularr:processing-rules",
        "singularr:intents",
    ] {
        run(key).await;
    }
    assert!(pass_rows(&t.pool).await.contains(&(
        "bridge".to_string(),
        "processing".to_string(),
        true
    )));
    assert!(
        claims::marked_at(&t.pool, "bridge", "ledger.whole_at")
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        worker.setup().map(|s| s.flows.len()),
        Some(4),
        "the first pass of the process read the worker's libraries and flows"
    );
    assert_eq!(
        claims::marked_at(&t.pool, "tdarr", "ledger.whole_at")
            .await
            .unwrap(),
        Some(whole_before),
        "the whole read still stands: the pass read the newest jobs"
    );
    // The pass looked for stuck runs: the bridge's old staged runs, each journaled once.
    let looked = claims::marked_at(&t.pool, "bridge", "stuck.at")
        .await
        .unwrap()
        .expect("the pass looked for stuck runs");
    let stuck = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM events WHERE kind = 'processing_stuck'",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let journaled = stuck().await;
    assert!(journaled > 0);
    // Within 300 s the next pass does not look again.
    run("bridge:processing").await;
    assert_eq!(
        claims::marked_at(&t.pool, "bridge", "stuck.at")
            .await
            .unwrap(),
        Some(looked)
    );
    assert_eq!(stuck().await, journaled);
    let cursor: Option<i64> = singularr::processing::store::rules_cursor(&t.pool)
        .await
        .unwrap();
    assert!(cursor.is_some());
    let marker: serde_json::Value =
        sqlx::query_scalar("SELECT value FROM markers WHERE name = 'rules.cursor'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(marker, serde_json::json!({"id": cursor.unwrap()}));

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
        .filter(|(id, _)| !id.starts_with("folder:"))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("bridge:processing".to_string(), 60),
            ("singularr:processing-rules".to_string(), 60),
            ("tdarr:processing".to_string(), 60),
        ]
    );
    jobs.stop().await;
    sync.stop();
    t.drop_db().await;
}

/// A rule claims a file and enqueues its send's act in one commit: a row in `sending` that names
/// its act and has no detail. One claim holds a file, by any rule. A claim counts as sent: a run
/// after a restart or a lost lease never sends the file again. The rule's log asks for a look
/// while the act is unknown. A run that the claim's send could have opened confirms the act and
/// settles the claim as sent: a run of the claim's flow, started through the bridge's route by
/// Singularr and made from 60 s before the act to a day after it.
#[tokio::test]
async fn the_processing_rules_claim_a_file_before_they_send_it() {
    let Some(t) = TestDb::new("rules_claims").await else {
        return;
    };
    use singularr::processing::rules::{NewLog, RuleBody, RuleConditions};
    use singularr::processing::sends::{self, RuleSend};
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[("BRIDGE_URL", BRIDGE)]);
    let mut conn = t.pool.acquire().await.unwrap();
    let rule = processing_store::insert_rule(
        &mut conn,
        &RuleBody {
            name: "Opus audio".to_string(),
            enabled: true,
            when: "import".to_string(),
            at_once: None,
            conditions: RuleConditions {
                file: serde_json::from_value(serde_json::json!({"audio_codec": ["Opus"]})).unwrap(),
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
    let path = "/movies/A Movie (2020)/A Movie.mkv".to_string();
    let entry = NewLog {
        claimed: false,
        import_identity: None,
        rule_id: rule.id,
        rule_version: rule.version,
        event_id: None,
        title_id: None,
        copy_id: Some(1),
        path: path.clone(),
        service: "bridge".to_string(),
        flow: "audio".to_string(),
        outcome: "sending",
        detail: None,
        evidence: Some("audio is Opus".to_string()),
        run_id: None,
    };
    let title = singularr::catalog::store::TitleRef {
        id: 1,
        kind: "movie".to_string(),
        tmdb_id: None,
        title: "A Movie".to_string(),
        year: Some(2020),
    };
    let outbox = st.outbox();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let claim = processing_store::claim_send(tx.conn(), &entry)
        .await
        .unwrap()
        .expect("the file is free");
    let act = outbox
        .enqueue(
            &mut tx,
            sends::by_rule(RuleSend {
                rule: rule.id,
                copy: 1,
                claim,
                service: "bridge",
                title: &title,
                path: &path,
                flow: "audio",
                event: None,
            }),
        )
        .await
        .unwrap()
        .into_act();
    processing_store::name_act(tx.conn(), claim, act.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        (act.state.as_str(), act.idempotency_key.clone()),
        ("pending", format!("rule:{}:1:{claim}", rule.id))
    );
    // A second claim of the file, by any rule, does not take it.
    let mut tx = journal.begin(&t.pool).await.unwrap();
    assert_eq!(
        processing_store::claim_send(tx.conn(), &entry)
            .await
            .unwrap(),
        None
    );
    drop(tx);
    // The claim counts as sent: a pass after a restart skips the file.
    assert_eq!(
        processing_store::sent_paths(&t.pool, std::slice::from_ref(&path))
            .await
            .unwrap(),
        vec![path.clone()]
    );
    let app = routes::router(st.clone());
    let owner: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let newest = || {
        let app = app.clone();
        let at = format!("/api/v1/processing/rules/{}/log", rule.id);
        async move {
            let (status, _, page) = call(&app, "GET", &at, &owner, None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            page["entries"][0].clone()
        }
    };
    // No look while the act is pending.
    let row = newest().await;
    assert_eq!(
        (
            &row["outcome"],
            &row["attention"],
            &row["detail"],
            &row["act"]
        ),
        (
            &serde_json::json!("sending"),
            &serde_json::json!(false),
            &serde_json::Value::Null,
            &serde_json::json!(act.id)
        ),
        "{row}"
    );
    // Unknown, made three minutes ago: a look.
    sqlx::query(
        "UPDATE acts SET state = 'unknown', created_at = now() - interval '3 minutes'
         WHERE id = $1",
    )
    .bind(act.id)
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(newest().await["attention"], true);
    // Runs of the service whose source is the file. Each that the act's send could not have
    // opened leaves it Unconfirmed: one made long before the act, one of another flow, one the
    // bridge started on a tag, one made two days later.
    let run = |id: &'static str, flow: &'static str, trigger: &'static str, ago: f64| {
        let pool = t.pool.clone();
        let path = path.clone();
        async move {
            sqlx::query(
                "INSERT INTO processing_runs
                     (id, integration, job_id, flow, trigger_text, state, created_at,
                      source_path, raw)
                 VALUES ('bridge:' || $1, 'bridge', $1, $2, $3, 'staged',
                         now() - make_interval(secs => $4), $5, '{}')",
            )
            .bind(id)
            .bind(flow)
            .bind(trigger)
            .bind(ago)
            .bind(&path)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    for (id, flow, trigger, ago) in [
        ("j-before", "audio", "api:singularr", 600.0),
        ("j-other-flow", "hevc", "api:singularr", 60.0),
        ("j-tag", "audio", "tag:bridge-audio", 60.0),
        ("j-late", "audio", "api:singularr", -172_800.0),
    ] {
        run(id, flow, trigger, ago).await;
        assert_eq!(
            sends::confirm_by_runs(&outbox, &t.pool, "bridge")
                .await
                .unwrap(),
            0,
            "{id}"
        );
        let row = newest().await;
        assert_eq!(
            (&row["outcome"], &row["attention"]),
            (&serde_json::json!("sending"), &serde_json::json!(true)),
            "{id}: {row}"
        );
    }
    // A run of the claim's flow that Singularr's send started, 30 s after the act: the act's.
    run("j-after", "audio", "api:singularr", 150.0).await;
    assert_eq!(
        sends::confirm_by_runs(&outbox, &t.pool, "bridge")
            .await
            .unwrap(),
        1
    );
    let row = newest().await;
    assert_eq!(
        (&row["outcome"], &row["run"], &row["attention"]),
        (
            &serde_json::json!("sent"),
            &serde_json::json!("bridge:j-after"),
            &serde_json::json!(false)
        ),
        "{row}"
    );
    let confirmed = singularr::core::outbox::act(&t.pool, act.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (confirmed.state.as_str(), sends::confirmed_run(&confirmed)),
        ("confirmed", Some("bridge:j-after"))
    );
    // The confirmed send is journaled in the rule's name.
    let by_rule = core_store::find_events(
        &t.pool,
        &["processing_sent".to_string()],
        &[format!("rule:{}", rule.id)],
        None,
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(by_rule.len(), 1);
    assert_eq!(by_rule[0].body["run"], "bridge:j-after");
    t.drop_db().await;
}

/// A rule's send that gets no clear answer keeps its claim: a connection that broke after the
/// call went out, a 502 without the bridge's own words. The file is not sent again. The
/// processing pass confirms the act and settles the claim once the bridge shows the run the send
/// opened. A send by hand of the file and the flow is that unknown act until the owner marks it
/// not sent. That frees the file. A refusal in the bridge's own words frees the file too. A pass
/// after one that was cut short writes no second entry and no second act for the claim it made.
#[tokio::test]
async fn a_send_without_a_clear_answer_keeps_its_claim() {
    let Some(t) = TestDb::new("rules_unclear").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::journal::event;
    use singularr::core::outbound::Access;
    use singularr::processing::rules::{self, NewLog, RuleBody, RuleConditions};
    use singularr::processing::sends::{self, RuleSend};
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_processing(&recorded, "bridge_health_live.json");
    let stage = format!("{BRIDGE}/stage");
    recorded.answer(
        Method::Post,
        &stage,
        201,
        &fixture("bridge_stage_staged.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids=20261123T160500Z-0a1b2c3d"),
        200,
        &fixture("bridge_jobs_by_id.json"),
    );
    let out = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &[("BRIDGE_URL", BRIDGE)], &out);
    let policy = ActivePolicy::builtin().policy;
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let bridge = st.engines.processor("bridge").unwrap().clone();
    processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    let owner = "user:owner@example.com";
    st.engines
        .access
        .set(&t.pool, &journal, owner, "bridge", Access::Act)
        .await
        .unwrap();
    let acts = acts_runtime(&st);
    let outbox = st.outbox();
    let body = |when: &str| RuleBody {
        name: format!("Atmos audio on {when}"),
        enabled: true,
        when: when.to_string(),
        at_once: None,
        conditions: RuleConditions {
            file: serde_json::from_value(json!({"audio_codec": ["Eac3"], "atmos": true})).unwrap(),
            ..RuleConditions::default()
        },
        service: "bridge".to_string(),
        flow: "audio".to_string(),
    };
    let mut conn = t.pool.acquire().await.unwrap();
    let asked = processing_store::insert_rule(&mut conn, &body("request"), owner)
        .await
        .unwrap();
    drop(conn);
    let run = || {
        let (pool, journal, engines, policy, asked, outbox) = (
            t.pool.clone(),
            journal.clone(),
            st.engines.clone(),
            policy.clone(),
            asked.clone(),
            outbox.clone(),
        );
        async move {
            let ran = rules::request_run(
                &pool,
                &journal,
                &engines,
                &policy,
                &asked,
                true,
                &outbox,
                "user:owner",
            )
            .await
            .unwrap();
            acts_rest(&pool).await;
            ran
        }
    };
    let newest = |rule: i64| {
        let pool = t.pool.clone();
        async move {
            processing_store::rule_log(&pool, rule, 1)
                .await
                .unwrap()
                .remove(0)
        }
    };
    let clear = || {
        let pool = t.pool.clone();
        async move {
            for sql in [
                "DELETE FROM processing_rule_log",
                "DELETE FROM jobs WHERE queue IN ('acts', 'acts.read')",
                "DELETE FROM acts",
            ] {
                sqlx::query(sql).execute(&pool).await.unwrap();
            }
        }
    };

    // The connection breaks after the call went out: no clear answer, the claim stays.
    recorded.fail_once(Method::Post, &stage, "connection reset by peer");
    let ran = run().await;
    assert_eq!((ran.matched, ran.logged, ran.sent), (1, 1, 1));
    assert_eq!(staged_calls(&recorded), 1);
    let row = newest(asked.id).await;
    assert_eq!(
        (row.outcome.as_str(), row.detail.as_deref(), row.attention),
        ("sending", Some(rules::NO_CLEAR_ANSWER), true)
    );
    // The claim holds the file: the next run sends nothing.
    let again = run().await;
    assert_eq!((again.matched, again.logged, again.sent), (1, 0, 0));
    assert_eq!(staged_calls(&recorded), 1);

    // A 502 without the bridge's own words: the same.
    clear().await;
    recorded.answer_once(Method::Post, &stage, 502, "<html>Bad Gateway</html>", &[]);
    let ran = run().await;
    assert_eq!((ran.logged, ran.sent), (1, 1));
    assert_eq!(staged_calls(&recorded), 2);
    let claimed = newest(asked.id).await;
    assert_eq!(
        (claimed.outcome.as_str(), claimed.detail.as_deref()),
        ("sending", Some(rules::NO_CLEAR_ANSWER))
    );
    let kingdom_path = claimed.path.clone();
    // The run the send opened, made after the act: the processing pass confirms it and settles
    // the claim as sent.
    sqlx::query(
        "INSERT INTO processing_runs
             (id, integration, job_id, flow, trigger_text, state, created_at, source_path, raw)
         VALUES ('bridge:j-after', 'bridge', 'j-after', 'audio', 'api:singularr', 'staged', now(),
                 $1, '{}')",
    )
    .bind(&kingdom_path)
    .execute(&t.pool)
    .await
    .unwrap();
    processing::pass(&t.pool, &bridge, processing::Read::Newest)
        .await
        .unwrap();
    assert_eq!(
        sends::confirm_by_runs(&outbox, &t.pool, "bridge")
            .await
            .unwrap(),
        1
    );
    let settled = newest(asked.id).await;
    assert_eq!(
        (
            settled.outcome.as_str(),
            settled.run_id.as_deref(),
            settled.detail.as_deref()
        ),
        ("sent", Some("bridge:j-after"), None)
    );
    sqlx::query("DELETE FROM processing_runs WHERE id = 'bridge:j-after'")
        .execute(&t.pool)
        .await
        .unwrap();

    // A send by hand of the file and the flow while the rule's act is unknown is that act: no
    // second call. The owner marks it not sent: the claim frees the file. A send by hand then
    // goes through.
    clear().await;
    recorded.fail_once(Method::Post, &stage, "connection reset by peer");
    run().await;
    let unclear = newest(asked.id).await;
    assert_eq!(unclear.outcome, "sending");
    let app = routes::router(st.clone());
    let by_hand = json!({"title": "movie-1495", "file": KINGDOM_FILE, "flow": "audio"}).to_string();
    let (status, _, joined) = send_click(&app, &by_hand).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{joined}");
    assert_eq!(joined["act"], json!(unclear.act_id.unwrap()));
    assert_eq!(staged_calls(&recorded), 3);
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let not_sent = format!("/api/v1/acts/{}/not-sent", unclear.act_id.unwrap());
    let (status, _, marked) = call(&app, "POST", &not_sent, &session, None).await;
    assert_eq!(status, StatusCode::OK, "{marked}");
    assert_eq!(
        (&marked["state"], &marked["errorClass"]),
        (&json!("failed"), &json!("by_hand"))
    );
    let freed = newest(asked.id).await;
    assert_eq!(
        (
            freed.outcome.as_str(),
            freed.detail.as_deref(),
            freed.attention
        ),
        ("failed", Some("Not sent"), false)
    );
    let (status, _, sent) = send_click(&app, &by_hand).await;
    assert_eq!(status, StatusCode::CREATED, "{sent}");
    assert_eq!(sent["run"]["id"], "bridge:20261123T160500Z-0a1b2c3d");
    assert_eq!(staged_calls(&recorded), 4);

    // A refusal in the bridge's own words frees the file: the next run sends it.
    clear().await;
    recorded.answer_once(
        Method::Post,
        &stage,
        422,
        r#"{"staged": false, "reason": "refused", "detail": "bridgeq: busy"}"#,
        &[],
    );
    let ran = run().await;
    assert_eq!((ran.logged, ran.sent), (1, 1));
    let refused = newest(asked.id).await;
    assert_eq!(
        (refused.outcome.as_str(), refused.detail.as_deref()),
        ("refused", Some("bridgeq: busy"))
    );
    assert_eq!(run().await.sent, 1);
    let resent = newest(asked.id).await;
    assert_eq!(
        (resent.outcome.as_str(), resent.run_id.as_deref()),
        ("sent", Some("bridge:20261123T160500Z-0a1b2c3d"))
    );
    assert_eq!(staged_calls(&recorded), 6);

    // No connection before the call reached the bridge: the claim fails in Singularr's words.
    // The connection's own error, which names a host and a path, stays on the act.
    clear().await;
    recorded.fail_once(Method::Post, &stage, singularr::core::outbound::UNREACHABLE);
    run().await;
    let unreached = newest(asked.id).await;
    assert_eq!(
        (unreached.outcome.as_str(), unreached.detail.as_deref()),
        ("failed", Some("Not sent"))
    );
    let act = singularr::core::outbox::act(&t.pool, unreached.act_id.unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(act.error.unwrap().contains("did not answer"));
    assert_eq!(staged_calls(&recorded), 7);

    // A pass after one that was cut short reads the same import again. The claim of the same
    // rule and import is that pass's entry: no second entry, no second act. Its act is sent once.
    clear().await;
    let mut conn = t.pool.acquire().await.unwrap();
    let on_import = processing_store::insert_rule(&mut conn, &body("import"), owner)
        .await
        .unwrap();
    drop(conn);
    let pass = || rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox);
    pass().await.unwrap();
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
    let imported: i64 = sqlx::query_scalar("SELECT max(id) FROM events WHERE kind = 'copy_added'")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let cut_short = NewLog {
        claimed: false,
        import_identity: None,
        rule_id: on_import.id,
        rule_version: on_import.version,
        event_id: Some(imported),
        title_id: None,
        copy_id: Some(kingdom),
        path: kingdom_path.clone(),
        service: "bridge".to_string(),
        flow: "audio".to_string(),
        outcome: "sending",
        detail: None,
        evidence: None,
        run_id: None,
    };
    let title =
        singularr::catalog::store::title_refs(&t.pool, &[title_with_tmdb(&t.pool, 1495).await])
            .await
            .unwrap()
            .remove(0);
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let claim = processing_store::claim_send(tx.conn(), &cut_short)
        .await
        .unwrap()
        .expect("the file is free");
    let act = outbox
        .enqueue(
            &mut tx,
            sends::by_rule(RuleSend {
                rule: on_import.id,
                copy: kingdom,
                claim,
                service: "bridge",
                title: &title,
                path: &kingdom_path,
                flow: "audio",
                event: Some(imported),
            }),
        )
        .await
        .unwrap()
        .into_act();
    processing_store::name_act(tx.conn(), claim, act.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let passed = pass().await.unwrap();
    assert_eq!((passed.imports, passed.logged, passed.sent), (1, 0, 0));
    acts_rest(&t.pool).await;
    let log = processing_store::rule_log(&t.pool, on_import.id, 10)
        .await
        .unwrap();
    assert_eq!(
        log.iter().map(|e| e.outcome.as_str()).collect::<Vec<_>>(),
        vec!["sent"]
    );
    let acts_of_file: i64 =
        sqlx::query_scalar("SELECT count(*) FROM acts WHERE request->>'path' = $1")
            .bind(&kingdom_path)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(acts_of_file, 1);
    assert_eq!(staged_calls(&recorded), 8);
    acts.stop().await;
    t.drop_db().await;
}

#[tokio::test]
async fn import_rules_use_the_committed_version_and_fence_every_cursor_change() {
    use serde_json::json;
    use singularr::core::journal::{Fence, event};
    use singularr::processing::rules::{self, RuleBody, RuleConditions};

    struct Lost;
    #[async_trait::async_trait]
    impl Fence for Lost {
        async fn check(&self, _: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
            Err(sqlx::Error::Protocol("test lease expired".into()))
        }
    }

    let Some(t) = TestDb::new("import_fence").await else {
        return;
    };
    let journal = Journal::new();
    let lost = journal.fenced(Arc::new(Lost));
    let st = sending_bridge(&t, &journal, &Recorded::new()).await;
    let policy = ActivePolicy::builtin().policy;
    let outbox = st.outbox();
    let denied = || rules::import_pass(&t.pool, &lost, &st.engines, &policy, true, &outbox);
    let pass = || rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox);
    let cursor = || processing_store::rules_cursor(&t.pool);

    assert!(denied().await.is_err());
    assert_eq!(cursor().await.unwrap(), None);
    pass().await.unwrap();
    let first = cursor().await.unwrap();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let unrelated = tx
        .append_one(event(
            "setting_changed",
            "setting",
            "units",
            "user:owner",
            json!({}),
        ))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(denied().await.is_err());
    assert_eq!(cursor().await.unwrap(), first);
    pass().await.unwrap();
    assert_eq!(cursor().await.unwrap(), Some(unrelated.id));

    let copy: i64 = sqlx::query_scalar("SELECT id FROM copies WHERE relative_path=$1")
        .bind(KINGDOM_FILE)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let imported = tx
        .append_one(event("copy_added", "copy", copy, "sync:radarr", json!({})))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(
        denied().await.is_err(),
        "a no-rule cursor still needs its lease"
    );
    assert_eq!(cursor().await.unwrap(), Some(unrelated.id));

    let mut conn = t.pool.acquire().await.unwrap();
    let rule = processing_store::insert_rule(
        &mut conn,
        &RuleBody {
            name: "Import protection".into(),
            enabled: true,
            when: "import".into(),
            at_once: None,
            service: "bridge".into(),
            flow: "audio".into(),
            conditions: RuleConditions {
                file: serde_json::from_value(json!({"audio_codec":["Eac3"],"atmos":true})).unwrap(),
                ..Default::default()
            },
        },
        "user:owner",
    )
    .await
    .unwrap();
    drop(conn);
    assert!(
        denied().await.is_err(),
        "an expired lease rolls back the send, claim, receipt and cursor"
    );
    assert_eq!(cursor().await.unwrap(), Some(unrelated.id));
    let acts = || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM acts").fetch_one(&t.pool);
    assert_eq!(acts().await.unwrap(), 0);
    assert!(
        processing_store::rule_log(&t.pool, rule.id, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // The scanner reaches an uncommitted edit. PostgreSQL must evaluate the committed
    // version, and two callers reading the same import interval must write one receipt.
    let mut edit = t.pool.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *edit)
        .await
        .unwrap();
    sqlx::query("UPDATE processing_rules SET enabled=false,version=version+1 WHERE id=$1")
        .bind(rule.id)
        .execute(&mut *edit)
        .await
        .unwrap();
    let finish_edit = async {
        tokio::time::timeout(Duration::from_secs(10),async {
            loop {
                let blocked:bool=sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))"
                ).bind(blocker).fetch_one(&t.pool).await.unwrap();
                if blocked { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("import reader waits for the edited rule");
        edit.commit().await.unwrap();
    };
    let (a, b, ()) = tokio::join!(pass(), pass(), finish_edit);
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(
        (a.imports + b.imports, a.logged + b.logged, a.sent + b.sent),
        (1, 1, 0)
    );
    assert_eq!(cursor().await.unwrap(), Some(imported.id));
    assert_eq!(acts().await.unwrap(), 0);
    let log = processing_store::rule_log(&t.pool, rule.id, 10)
        .await
        .unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(
        (
            log[0].rule_version,
            log[0].event_id,
            log[0].outcome.as_str()
        ),
        (rule.version + 1, Some(imported.id), "shadow")
    );
    t.drop_db().await;
}

/// The processing rules never send one file twice across a restart: a pass read again after one
/// that was cut short makes no second claim and no second act. A process that stops before the
/// send leaves the act to the next one. That one sends it once. A job of a settled act sends
/// nothing.
/// A send whose lease ran out is unknown, never pending: it is not sent again.
#[tokio::test]
async fn the_rules_never_send_one_file_twice_across_a_restart() {
    let Some(t) = TestDb::new("acts_restart").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::journal::event;
    use singularr::processing::rules::{self, RuleBody, RuleConditions};
    use singularr::processing::sends;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &journal, &recorded).await;
    let outbox = st.outbox();
    let policy = ActivePolicy::builtin().policy;
    let mut conn = t.pool.acquire().await.unwrap();
    let rule = processing_store::insert_rule(
        &mut conn,
        &RuleBody {
            name: "Atmos audio".to_string(),
            enabled: true,
            when: "import".to_string(),
            at_once: None,
            conditions: RuleConditions {
                file: serde_json::from_value(json!({"audio_codec": ["Eac3"], "atmos": true}))
                    .unwrap(),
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
    let pass = || rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox);
    pass().await.unwrap();
    let before: i64 = sqlx::query_scalar("SELECT max(id) FROM events")
        .fetch_one(&t.pool)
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
    // The pass claims the file and queues its send. No worker of the acts queue runs yet.
    let first = pass().await.unwrap();
    assert_eq!((first.imports, first.logged, first.sent), (1, 1, 1));
    // The pass is read again, as one cut short before its cursor moved leaves it.
    sqlx::query(
        "UPDATE markers SET value = jsonb_build_object('id', $1::bigint)
         WHERE scope = 'singularr' AND name = 'rules.cursor'",
    )
    .bind(before)
    .execute(&t.pool)
    .await
    .unwrap();
    let again = pass().await.unwrap();
    assert_eq!((again.imports, again.logged, again.sent), (1, 0, 0));
    let acts_count = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM acts")
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(acts_count().await, 1);
    assert_eq!(staged_calls(&recorded), 0);
    // The next process sends it, once.
    let acts = acts_runtime(&st);
    acts_rest(&t.pool).await;
    acts.stop().await;
    assert_eq!(staged_calls(&recorded), 1);
    let log = processing_store::rule_log(&t.pool, rule.id, 10)
        .await
        .unwrap();
    assert_eq!(
        log.iter()
            .map(|e| (e.outcome.as_str(), e.run_id.as_deref()))
            .collect::<Vec<_>>(),
        vec![("sent", Some("bridge:20261123T160500Z-0a1b2c3d"))]
    );
    // Another start finds a job of the settled act: it sends nothing.
    let settled = log[0].act_id.unwrap();
    sqlx::query(
        "INSERT INTO jobs (kind, queue, payload, idempotency_key)
         VALUES ('act.send', 'acts', jsonb_build_object('act', $1::bigint), 'act:stale')",
    )
    .bind(settled)
    .execute(&t.pool)
    .await
    .unwrap();
    // A send by hand whose run lost its lease while it was sending: its job's lease ran out.
    let damsel =
        singularr::catalog::store::title_refs(&t.pool, &[title_with_tmdb(&t.pool, 763215).await])
            .await
            .unwrap()
            .remove(0);
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let lost = outbox
        .enqueue(
            &mut tx,
            sends::by_hand(
                "bridge",
                &damsel,
                &format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}"),
                "audio",
                "user:owner@example.com",
                "api:user:owner@example.com:lost".to_string(),
            ),
        )
        .await
        .unwrap()
        .into_act();
    tx.commit().await.unwrap();
    sqlx::query("UPDATE acts SET state = 'sending', attempts = 1, sent_at = now() WHERE id = $1")
        .bind(lost.id)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE jobs SET state = 'running', attempts = 1, locked_by = 'gone',
                locked_until = now() - interval '1 second', started_at = now()
         WHERE kind = 'act.send' AND (payload->>'act')::bigint = $1",
    )
    .bind(lost.id)
    .execute(&t.pool)
    .await
    .unwrap();
    let acts = acts_runtime(&st);
    acts_rest(&t.pool).await;
    acts.stop().await;
    let after = singularr::core::outbox::act(&t.pool, lost.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            after.state.as_str(),
            after.error_class.as_deref(),
            after.attempts
        ),
        ("unknown", Some("unrecorded"), 1)
    );
    assert_eq!(staged_calls(&recorded), 1, "neither act was sent again");
    t.drop_db().await;
}

/// A rule's claim of a file and the act of its send, pending: what the rules pass leaves before a
/// worker takes the act. The rule, the claim and the act.
async fn claimed_send(
    t: &TestDb,
    journal: &Journal,
    st: &AppState,
    path: &str,
) -> (i64, i64, singularr::core::outbox::Act) {
    use serde_json::json;
    use singularr::processing::rules::{NewLog, RuleBody, RuleConditions};
    use singularr::processing::sends::{self, RuleSend};
    let damsel =
        singularr::catalog::store::title_refs(&t.pool, &[title_with_tmdb(&t.pool, 763215).await])
            .await
            .unwrap()
            .remove(0);
    let mut conn = t.pool.acquire().await.unwrap();
    let rule = processing_store::insert_rule(
        &mut conn,
        &RuleBody {
            name: "Opus audio".to_string(),
            enabled: true,
            when: "import".to_string(),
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
        path: path.to_string(),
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
    let act = st
        .outbox()
        .enqueue(
            &mut tx,
            sends::by_rule(RuleSend {
                rule: rule.id,
                copy: 7,
                claim,
                service: "bridge",
                title: &damsel,
                path,
                flow: "audio",
                event: None,
            }),
        )
        .await
        .unwrap()
        .into_act();
    processing_store::name_act(tx.conn(), claim, act.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    (rule.id, claim, act)
}

/// With the sync off no send goes out. Every start delivers the sends all the same: a rule's act
/// left pending when the sync was turned off fails before anything is sent. Its claim is held.
/// The file is free. The job of its send ends well.
#[tokio::test]
async fn a_send_pending_when_the_sync_is_turned_off_fails_and_frees_its_file() {
    let Some(t) = TestDb::new("acts_sync_off").await else {
        return;
    };
    use singularr::processing::sends;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &journal, &recorded).await;
    let path = format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}");
    let (rule, _, act) = claimed_send(&t, &journal, &st, &path).await;
    // The next start runs without the sync: no processing pass, no rules.
    let off = state_over(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE), ("SINGULARR_SYNC_ENABLED", "false")],
        &outbound(recorded.clone()),
    );
    assert!(!off.config.sync.enabled);
    off.engines.access.load(&t.pool).await.unwrap();
    let jobs = start_jobs(&off).await;
    acts_rest(&t.pool).await;
    jobs.stop().await;
    let failed = singularr::core::outbox::act(&t.pool, act.id)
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
        (
            "failed",
            Some(sends::NO_SYNC),
            Some("Integration sync is off"),
            0
        )
    );
    assert_eq!(staged_calls(&recorded), 0, "nothing went out");
    let log = processing_store::rule_log(&t.pool, rule, 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        (log.outcome.as_str(), log.detail.as_deref(), log.attention),
        ("held", Some("Integration sync is off"), false)
    );
    assert!(
        processing_store::sent_paths(&t.pool, std::slice::from_ref(&path))
            .await
            .unwrap()
            .is_empty(),
        "the file is free"
    );
    let job: String = sqlx::query_scalar(
        "SELECT state FROM jobs WHERE kind = 'act.send' AND (payload->>'act')::bigint = $1",
    )
    .bind(act.id)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(job, "done");
    t.drop_db().await;
}

/// A read confirms an unconfirmed send only by a run of its own file, flow and trigger. A run of
/// the file in another flow leaves it unconfirmed. So does one the service started on its own.
#[tokio::test]
async fn a_read_that_sees_a_run_of_another_flow_or_trigger_leaves_the_send_unconfirmed() {
    let Some(t) = TestDb::new("acts_other_run").await else {
        return;
    };
    use serde_json::json;
    use singularr::processing::sends;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &journal, &recorded).await;
    let acts = acts_runtime(&st);
    let app = routes::router(st.clone());
    let path = format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}");
    recorded.fail_once(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        "connection reset by peer",
    );
    let damsel = json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio"}).to_string();
    let (status, _, lost) = send_click(&app, &damsel).await;
    acts.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    let act = lost["act"].as_i64().unwrap();
    let run = |id: &str, flow: &str, trigger: &str| {
        sqlx::query(
            "INSERT INTO processing_runs
                 (id, integration, job_id, flow, trigger_text, state, created_at, source_path, raw)
             VALUES ($1, 'bridge', $1, $2, $3, 'staged', now(), $4, '{}')",
        )
        .bind(id.to_string())
        .bind(flow.to_string())
        .bind(trigger.to_string())
        .bind(path.clone())
        .execute(&t.pool)
    };
    run("bridge:j-hevc", "hevc", "api:singularr").await.unwrap();
    run("bridge:j-tag", "audio", "tag:bridge-audio")
        .await
        .unwrap();
    let outbox = st.outbox();
    assert_eq!(
        outbox.confirm(act, 1, 2).await.unwrap(),
        "Not seen yet: read 2 of 6"
    );
    assert_eq!(
        sends::confirm_by_runs(&outbox, &t.pool, "bridge")
            .await
            .unwrap(),
        0
    );
    let state = |id: i64| {
        let pool = t.pool.clone();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
        }
    };
    assert_eq!(state(act).await.state, "unknown");
    // The run of its own flow and trigger confirms it.
    run("bridge:j-own", "audio", "api:singularr").await.unwrap();
    assert_eq!(
        sends::confirm_by_runs(&outbox, &t.pool, "bridge")
            .await
            .unwrap(),
        1
    );
    let confirmed = state(act).await;
    assert_eq!(
        (confirmed.state.as_str(), sends::confirmed_run(&confirmed)),
        ("confirmed", Some("bridge:j-own"))
    );
    t.drop_db().await;
}

/// A send by hand of a file whose rule's act is sent is an act of its own: a sent act holds the
/// file and the flow no more. The service refuses the second copy itself. The rule's act and its
/// claim stay as they were until a read confirms the act.
#[tokio::test]
async fn a_send_by_hand_while_the_rule_s_act_is_sent_is_an_act_of_its_own() {
    let Some(t) = TestDb::new("acts_hand_sent").await else {
        return;
    };
    use serde_json::json;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = sending_bridge(&t, &journal, &recorded).await;
    let path = format!("{DAMSEL_FOLDER}/{DAMSEL_FILE}");
    let (rule, _, ruled) = claimed_send(&t, &journal, &st, &path).await;
    // The rule's act goes out: the bridge takes the file. Its read waits.
    assert_eq!(st.outbox().send(ruled.id).await.unwrap(), "Sent");
    sqlx::query("UPDATE jobs SET run_at = now() + interval '1 hour' WHERE kind = 'act.confirm'")
        .execute(&t.pool)
        .await
        .unwrap();
    // The owner sends the file to the flow by hand: the bridge has it in a run.
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        409,
        &json!({"staged": false, "reason": "already_staged", "job": "20261123T160500Z-0a1b2c3d"})
            .to_string(),
    );
    let acts = acts_runtime(&st);
    let app = routes::router(st.clone());
    let damsel = json!({"title": "movie-763215", "file": DAMSEL_FILE, "flow": "audio"}).to_string();
    let (status, _, refused) = send_click(&app, &damsel).await;
    acts.stop().await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "singularr.already_staged");
    assert_ne!(refused["act"], json!(ruled.id), "an act of its own");
    assert_eq!(staged_calls(&recorded), 2);
    let act = |id: i64| {
        let pool = t.pool.clone();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
        }
    };
    assert_eq!(act(ruled.id).await.state, "sent");
    let log = || {
        let pool = t.pool.clone();
        async move {
            processing_store::rule_log(&pool, rule, 1)
                .await
                .unwrap()
                .remove(0)
        }
    };
    let claim = log().await;
    assert_eq!(
        (claim.outcome.as_str(), claim.attention),
        ("sending", false)
    );
    // Its read confirms it: the claim is sent.
    deliver_acts(&st).await;
    assert_eq!(act(ruled.id).await.state, "confirmed");
    let claim = log().await;
    assert_eq!(
        (claim.outcome.as_str(), claim.run_id.as_deref()),
        ("sent", Some("bridge:20261123T160500Z-0a1b2c3d"))
    );
    t.drop_db().await;
}

/// Migration 0030: an open key holds through `sent`. The sends of B10a in `sent` give theirs up,
/// the bridge refusing a repeat itself. Every act names the kind of integration it is for.
#[tokio::test]
async fn the_act_keys_migration_frees_the_sent_sends_and_names_each_act_s_kind() {
    let Some(t) = TestDb::bare("m0030").await else {
        return;
    };
    db::MIGRATOR
        .run_to(29, &t.pool)
        .await
        .expect("the migrations before 0030 apply");
    let pending = db::pending_migrations(&t.pool).await.unwrap();
    assert!(pending[0].starts_with("30 "), "{pending:?}");
    let send = |key: &'static str, open: &'static str, state: &'static str| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO acts (integration, action, idempotency_key, open_key, request_hash,
                               request, actor, state)
             VALUES ('bridge', 'send', $1, $2, 'h', '{}', 'rule:1', $3) RETURNING id",
        )
        .bind(key)
        .bind(open)
        .bind(state)
        .fetch_one(&t.pool)
    };
    let sent = send("rule:1:7:1", "send:bridge:/a.mkv:audio", "sent")
        .await
        .unwrap();
    let waiting = send("rule:1:7:2", "send:bridge:/b.mkv:audio", "pending")
        .await
        .unwrap();
    db::migrate(&t.pool).await.expect("0030 applies");
    assert!(db::pending_migrations(&t.pool).await.unwrap().is_empty());
    let row = |id: i64| {
        let pool = t.pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, String)>(
                "SELECT open_key, kind FROM acts WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(row(sent).await, (None, "bridge".to_string()));
    assert_eq!(
        row(waiting).await,
        (
            Some("send:bridge:/b.mkv:audio".to_string()),
            "bridge".to_string()
        )
    );
    // A sent act holds its open key now: a second act with it is refused by the index.
    let act = |key: &'static str, open: &'static str, state: &'static str| {
        sqlx::query(
            "INSERT INTO acts (integration, kind, action, idempotency_key, open_key, request_hash,
                               request, actor, state)
             VALUES ('radarr', 'manager', 'grab', $1, $2, 'h', '{}', 'user:o', $3)",
        )
        .bind(key)
        .bind(open)
        .bind(state)
        .execute(&t.pool)
    };
    act("api:o:g-1", "grab:radarr:500:g:17", "sent")
        .await
        .unwrap();
    let second = act("api:o:g-2", "grab:radarr:500:g:17", "pending").await;
    let code = second
        .as_ref()
        .err()
        .and_then(|e| e.as_database_error())
        .and_then(|e| e.code())
        .map(|c| c.to_string());
    assert_eq!(code.as_deref(), Some("23505"), "{second:?}");
    // The key the sent send gave up is free.
    act("api:o:s-1", "send:bridge:/a.mkv:audio", "pending")
        .await
        .unwrap();
    t.drop_db().await;
}

/// Processing rules against the imports. An off rule records what it would have sent; an on
/// rule sends only while its service's access is `act`; a file is sent once; never a file of a
/// protected title, never one processing made. On request a rule takes the files it matches
/// now.
#[tokio::test]
async fn processing_rules_watch_imports_and_send_once() {
    let Some(t) = TestDb::new("rules").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::journal::event;
    use singularr::core::outbound::Access;
    use singularr::processing::rules::{self, RuleBody, RuleConditions};
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_processing(&recorded, "bridge_health_live.json");
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        201,
        &fixture("bridge_stage_staged.json"),
    );
    let out = outbound(recorded.clone());
    let services = [("BRIDGE_URL", BRIDGE), ("TDARR_URL", TDARR)];
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids=20261123T160500Z-0a1b2c3d"),
        200,
        &fixture("bridge_jobs_by_id.json"),
    );
    let st = state_over(&t.pool, journal.clone(), &services, &out);
    let policy = ActivePolicy::builtin().policy;
    let outbox = st.outbox();
    let pass = || rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox);
    // The first pass marks where the journal stands: the rules start with what comes after.
    assert_eq!(pass().await.unwrap(), rules::ImportPassed::default());

    let rule =
        |name: &str, enabled: bool, when: &str, file: serde_json::Value, flow: &str| RuleBody {
            name: name.to_string(),
            enabled,
            when: when.to_string(),
            at_once: None,
            conditions: RuleConditions {
                file: serde_json::from_value(file).unwrap(),
                ..RuleConditions::default()
            },
            service: "bridge".to_string(),
            flow: flow.to_string(),
        };
    let owner = "user:owner@example.com";
    let mut conn = t.pool.acquire().await.unwrap();
    let atmos = processing_store::insert_rule(
        &mut conn,
        &rule(
            "Atmos audio",
            true,
            "import",
            json!({"audio_codec": ["Eac3"], "atmos": true}),
            "audio",
        ),
        owner,
    )
    .await
    .unwrap();
    let watched = processing_store::insert_rule(
        &mut conn,
        &rule(
            "Every HEVC file",
            false,
            "import",
            json!({"video_codec": ["H265"]}),
            "hevc",
        ),
        owner,
    )
    .await
    .unwrap();
    let opus = processing_store::insert_rule(
        &mut conn,
        &rule(
            "Opus audio",
            true,
            "import",
            json!({"audio_codec": ["Opus"]}),
            "audio",
        ),
        owner,
    )
    .await
    .unwrap();
    drop(conn);
    assert_eq!(atmos.version, 1);
    let versions = processing_store::rule_versions(&t.pool, atmos.id)
        .await
        .unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].body["name"], "Atmos audio");

    // The imports: the catalog of the ledger's titles, read from their managers; then the
    // ledger, so the files processing made are known.
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let bridge = st.engines.processor("bridge").unwrap().clone();
    processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    let passed = pass().await.unwrap();
    assert_eq!((passed.imports, passed.logged, passed.sent), (3, 6, 0));
    assert_eq!(
        staged_calls(&recorded),
        0,
        "nothing is sent while the access is read"
    );
    let log = |id: i64| {
        let pool = t.pool.clone();
        async move { processing_store::rule_log(&pool, id, 50).await.unwrap() }
    };
    // The on rule could not send: its service is read-only.
    let held = log(atmos.id).await;
    assert_eq!(held.len(), 1);
    assert!(held[0].path.ends_with(KINGDOM_FILE), "{}", held[0].path);
    assert_eq!(
        (held[0].outcome.as_str(), held[0].detail.as_deref()),
        ("held", Some("Read-only"))
    );
    assert!(held[0].event_id.is_some() && held[0].evidence.is_some());
    // The off rule watches: what it would have sent, for every file it matches.
    let shadow = log(watched.id).await;
    assert_eq!(shadow.len(), 3);
    assert!(
        shadow
            .iter()
            .all(|e| e.outcome == "shadow" && e.detail.is_none())
    );
    // What processing made is never sent again.
    let made = log(opus.id).await;
    assert_eq!(made.len(), 2);
    assert!(
        made.iter()
            .all(|e| e.outcome == "skipped" && e.detail.as_deref() == Some("Processing result"))
    );

    // Write access, and the same file imported again: the on rule sends it, as itself.
    st.engines
        .access
        .set(&t.pool, &journal, owner, "bridge", Access::Act)
        .await
        .unwrap();
    let kingdom: i64 = sqlx::query_scalar("SELECT id FROM copies WHERE relative_path = $1")
        .bind(KINGDOM_FILE)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let import = |copy: i64| {
        let pool = t.pool.clone();
        let journal = journal.clone();
        async move {
            let mut tx = journal.begin(&pool).await.unwrap();
            tx.append_one(event("copy_added", "copy", copy, "sync:radarr", json!({})))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    };
    // The owner's own protection rules out the bridge, including a shadow match.
    use singularr::processing::protections;
    protections::set(&t.pool, &journal, "movie", 1495, None, owner)
        .await
        .unwrap();
    import(kingdom).await;
    assert_eq!(pass().await.unwrap().sent, 0);
    for id in [atmos.id, watched.id] {
        let entry = &log(id).await[0];
        assert_eq!(entry.outcome, "skipped");
        assert_eq!(entry.detail.as_deref(), Some(protections::PROTECTED));
    }
    assert_eq!(staged_calls(&recorded), 0);
    assert!(
        protections::clear(&t.pool, &journal, "movie", 1495, &[], owner)
            .await
            .unwrap()
    );
    import(kingdom).await;
    let sent = pass().await.unwrap();
    assert_eq!((sent.imports, sent.sent), (1, 1));
    deliver_acts(&st).await;
    assert_eq!(staged_calls(&recorded), 1);
    let staged = recorded
        .calls_sent()
        .into_iter()
        .rfind(|c| c.method == Method::Post && c.url.starts_with(BRIDGE))
        .unwrap();
    assert!(
        matches!(&staged.body, Sent::Json(body) if body.contains(KINGDOM_FILE)),
        "{:?}",
        staged.body
    );
    let newest = &log(atmos.id).await[0];
    assert_eq!(
        (newest.outcome.as_str(), newest.detail.as_deref()),
        ("sent", None)
    );
    // The send is a journal event in the rule's name; the off rule sent nothing.
    let by_rule = core_store::find_events(
        &t.pool,
        &["processing_sent".to_string()],
        &[format!("rule:{}", atmos.id)],
        None,
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(by_rule.len(), 1);
    assert_eq!(log(watched.id).await[0].outcome, "shadow");

    // Imported once more: a file is sent once.
    import(kingdom).await;
    assert_eq!(pass().await.unwrap().sent, 0);
    assert_eq!(staged_calls(&recorded), 1);
    let newest = &log(atmos.id).await[0];
    assert_eq!(
        (newest.outcome.as_str(), newest.detail.as_deref()),
        ("skipped", Some("Sent before"))
    );
    // A title its owner protects in its manager is never sent, whatever else holds.
    sqlx::query("UPDATE title_engines SET tags = '{bridge-keep}' WHERE path = $1")
        .bind(KINGDOM_FOLDER)
        .execute(&t.pool)
        .await
        .unwrap();
    import(kingdom).await;
    assert_eq!(pass().await.unwrap().sent, 0);
    let newest = &log(atmos.id).await[0];
    assert_eq!(
        (newest.outcome.as_str(), newest.detail.as_deref()),
        ("skipped", Some("Protected by tag bridge-keep"))
    );
    assert_eq!(staged_calls(&recorded), 1);
    let sent_once: i64 =
        sqlx::query_scalar("SELECT count(*) FROM processing_rule_log WHERE outcome = 'sent'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(sent_once, 1);

    // On request: the files the rule matches now, each decided like an import.
    let mut conn = t.pool.acquire().await.unwrap();
    let asked = processing_store::insert_rule(
        &mut conn,
        &rule(
            "Opus on request",
            true,
            "request",
            json!({"audio_codec": ["Opus"]}),
            "audio",
        ),
        owner,
    )
    .await
    .unwrap();
    drop(conn);
    let (count, sample) = rules::matching(&t.pool, &asked.conditions, &policy, 1)
        .await
        .unwrap();
    assert_eq!(count, 2);
    assert_eq!(sample.len(), 1);
    assert!(!sample[0].1.is_empty());
    let ran = rules::request_run(
        &t.pool,
        &journal,
        &st.engines,
        &policy,
        &asked,
        true,
        &outbox,
        "user:owner",
    )
    .await
    .unwrap();
    assert_eq!((ran.matched, ran.logged, ran.sent, ran.left), (2, 2, 0, 0));
    assert_eq!(ran.skipped["Processing result"], 2);
    // A rule on request is no import rule: the imports pass it by.
    import(kingdom).await;
    pass().await.unwrap();
    assert_eq!(log(asked.id).await.len(), 2);
    assert_eq!(staged_calls(&recorded), 1);
    // Files that remain held must not occupy the same first batch indefinitely.
    sqlx::query(
        "INSERT INTO copies SELECT (jsonb_populate_record(NULL::copies, to_jsonb(c) ||
             jsonb_build_object('id', nextval(pg_get_serial_sequence('copies', 'id')),
                 'engine_file_id', -9000-n, 'relative_path', 'batch-' || n || '.mkv'))).*
         FROM copies c CROSS JOIN generate_series(1, 103) n WHERE c.id = $1",
    )
    .bind(sample[0].0.copy)
    .execute(&t.pool)
    .await
    .unwrap();
    let run_batch = || {
        rules::request_run(
            &t.pool,
            &journal,
            &st.engines,
            &policy,
            &asked,
            false,
            &outbox,
            "user:owner",
        )
    };
    let first = run_batch().await.unwrap();
    assert_eq!((first.logged, first.sent, first.left), (100, 0, 5));
    assert_eq!(first.held["Integration sync is off"], 98);
    assert_eq!(first.skipped["Processing result"], 2);
    // A new copy after the sweep began belongs to the next sweep.
    sqlx::query(
        "INSERT INTO copies SELECT (jsonb_populate_record(NULL::copies, to_jsonb(c) ||
         jsonb_build_object('id', nextval(pg_get_serial_sequence('copies', 'id')),
             'engine_file_id', -8000, 'relative_path', 'added-after-sweep.mkv'))).*
         FROM copies c WHERE c.id = $1",
    )
    .bind(sample[0].0.copy)
    .execute(&t.pool)
    .await
    .unwrap();
    let second = run_batch().await.unwrap();
    assert_eq!(
        (second.matched, second.logged, second.sent, second.left),
        (first.matched, 5, 0, 0)
    );
    let covered: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT l.copy_id) FROM processing_rule_log l JOIN copies c ON c.id=l.copy_id
         WHERE l.rule_id=$1 AND c.engine_file_id < -9000",
    ).bind(asked.id).fetch_one(&t.pool).await.unwrap();
    assert_eq!(covered, 103);
    // A preview selected before an edit or a pause cannot enqueue or record work.
    sqlx::query("UPDATE processing_rules SET version=version+1 WHERE id=$1")
        .bind(asked.id)
        .execute(&t.pool)
        .await
        .unwrap();
    let old = run_batch().await.unwrap_err();
    assert!(matches!(old, rules::RequestRunError::Changed));
    let previous = serde_json::json!({"generation":1});
    let newer = serde_json::json!({"generation":2});
    let mut tx = t.pool.begin().await.unwrap();
    assert!(
        processing_store::advance_manual_batch(&mut tx, "test-overlap", None, &previous)
            .await
            .unwrap()
    );
    assert!(
        processing_store::advance_manual_batch(&mut tx, "test-overlap", Some(&previous), &newer)
            .await
            .unwrap()
    );
    assert!(
        !processing_store::advance_manual_batch(&mut tx, "test-overlap", Some(&previous), &newer)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    t.drop_db().await;
}

/// Protected files take log entries, never send slots. Stop at fifty claims and resume at the
/// next copy, even when the entire sweep fits on one catalog page.
#[tokio::test]
async fn manual_rule_counts_sends_after_protected_files() {
    let Some(t) = TestDb::new("manual_rule_limit").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    use singularr::processing::{protections, rules::RuleBody};

    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = state_on(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE), ("SINGULARR_SYNC_ENABLED", "true")],
        recorded.clone(),
    );
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let actor = "user:owner@example.com";
    st.engines
        .access
        .set(&t.pool, &journal, actor, "bridge", Access::Act)
        .await
        .unwrap();
    protections::set(&t.pool, &journal, "movie", 1495, None, actor)
        .await
        .unwrap();
    // Seed two distinct titles in a known copy order, then discard the three originals.
    for (file, start, end) in [(9100, 1_i32, 50_i32), (18475, 51, 151)] {
        sqlx::query(
            "INSERT INTO copies SELECT (jsonb_populate_record(NULL::copies, to_jsonb(c) ||
                 jsonb_build_object('id', nextval(pg_get_serial_sequence('copies', 'id')),
                     'engine_file_id', -n, 'relative_path', 'manual-' || n || '.mkv'))).*
             FROM copies c CROSS JOIN generate_series($1::int, $2::int) n
             WHERE c.engine_file_id = $3",
        )
        .bind(start)
        .bind(end)
        .bind(file)
        .execute(&t.pool)
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM copies WHERE engine_file_id > 0")
        .execute(&t.pool)
        .await
        .unwrap();
    let mut conn = t.pool.acquire().await.unwrap();
    let rule = processing_store::insert_rule(
        &mut conn,
        &RuleBody {
            name: "Manual check".to_string(),
            enabled: true,
            when: "request".to_string(),
            at_once: None,
            conditions: Default::default(),
            service: "bridge".to_string(),
            flow: "audio".to_string(),
        },
        "key:editor",
    )
    .await
    .unwrap();
    drop(conn);

    let app = routes::router(st);
    let path = format!("/api/v1/processing/rules/{}/run", rule.id);
    let owner = [("x-auth-request-email", "owner@example.com")];
    let (status, _, first) = call(&app, "POST", &path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["matched"], 151, "{first}");
    assert_eq!(first["sent"], 50, "{first}");
    assert_eq!(first["logged"], 100);
    assert_eq!(first["left"], 51);
    assert_eq!(first["skipped"], json!({(protections::PROTECTED): 50}));
    assert_eq!(first["held"], json!({}));
    let (status, _, second) = call(&app, "POST", &path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["matched"], 151);
    assert_eq!(second["logged"], 50);
    assert_eq!(second["sent"], 50);
    assert_eq!(second["left"], 1);
    assert_eq!(second["skipped"], json!({}));
    let (status, _, third) = call(&app, "POST", &path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{third}");
    assert_eq!(third["matched"], 151);
    assert_eq!(third["logged"], 1);
    assert_eq!(third["sent"], 1);
    assert_eq!(third["left"], 0);
    let claims: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT l.copy_id) FROM processing_rule_log l
         JOIN acts a ON a.id = l.act_id
         JOIN copies c ON c.id = l.copy_id
         WHERE l.rule_id=$1 AND l.rule_version=$2 AND a.actor=$3 AND c.engine_file_id <= -51
           AND a.idempotency_key LIKE 'rule:' || l.rule_id || ':' || l.copy_id || ':%'",
    )
    .bind(rule.id)
    .bind(rule.version)
    .bind(actor)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(claims, 101);
    let receipts: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT body FROM events WHERE kind='processing_rule_ran' AND subject_type='rule'
           AND subject_id=$1 AND actor=$2 ORDER BY id",
    )
    .bind(rule.id.to_string())
    .bind(actor)
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(receipts.len(), 3);
    for (mut receipt, answer) in receipts.into_iter().zip([first, second, third]) {
        assert_eq!(
            receipt.as_object_mut().unwrap().remove("version"),
            Some(json!(rule.version))
        );
        assert_eq!(receipt, answer);
    }
    assert_eq!(staged_calls(&recorded), 0);
    t.drop_db().await;
}

/// A rule that works through the library (#741): it starts as many files as its limit leaves,
/// waits while they are open, goes on where it stopped, rests after the last file, and begins
/// again. Two passes at the same moment never go over the limit. It logs what it starts alone, and
/// says why it starts nothing.
#[tokio::test]
async fn a_library_rule_keeps_to_its_limit_and_goes_on_by_itself() {
    let Some(t) = TestDb::new("library_rule").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    use singularr::processing::rules::{self, RuleBody};

    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = state_on(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE), ("SINGULARR_SYNC_ENABLED", "true")],
        recorded.clone(),
    );
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let actor = "user:owner@example.com";
    let allow = |access| {
        let (st, pool, journal) = (st.clone(), t.pool.clone(), journal.clone());
        async move {
            st.engines
                .access
                .set(&pool, &journal, actor, "bridge", access)
                .await
                .unwrap();
        }
    };
    let seed = |start: i32, end: i32| {
        let pool = t.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO copies SELECT (jsonb_populate_record(NULL::copies, to_jsonb(c) ||
                     jsonb_build_object('id', nextval(pg_get_serial_sequence('copies', 'id')),
                         'engine_file_id', -n, 'relative_path', 'library-' || n || '.mkv'))).*
                 FROM (SELECT * FROM copies ORDER BY engine_file_id DESC LIMIT 1) c
                 CROSS JOIN generate_series($1::int, $2::int) n",
            )
            .bind(start)
            .bind(end)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    seed(1, 5).await;
    sqlx::query("DELETE FROM copies WHERE engine_file_id > 0")
        .execute(&t.pool)
        .await
        .unwrap();

    let app = routes::router(st.clone());
    let owner = [("x-auth-request-email", "owner@example.com")];
    let body = |when: &str, at_once: serde_json::Value| {
        json!({"name": "Whole library", "enabled": false, "when": when, "atOnce": at_once,
               "conditions": {"file": {"video_codec": ["H264"]}}, "service": "bridge", "flow": "audio"})
    };
    let post = |b: serde_json::Value| {
        let app = app.clone();
        async move {
            call(
                &app,
                "POST",
                "/api/v1/processing/rules",
                &owner,
                Some(&b.to_string()),
            )
            .await
        }
    };
    for bad in [json!(0), json!(41)] {
        let (status, _, refused) = post(body("library", bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    }
    // Five when it says no number, and none for a rule of another moment.
    let (status, _, made) = post(body("library", json!(null))).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        (&made["atOnce"], &made["library"]["open"]),
        (&json!(5), &json!(0))
    );
    let (status, _, made) = post(body("import", json!(7))).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        (&made["atOnce"], &made["library"]),
        (&json!(null), &json!(null))
    );

    let mut conn = t.pool.acquire().await.unwrap();
    let rule = processing_store::insert_rule(
        &mut conn,
        &RuleBody {
            name: "Library".to_string(),
            enabled: true,
            when: rules::ON_LIBRARY.to_string(),
            at_once: Some(2),
            conditions: Default::default(),
            service: "bridge".to_string(),
            flow: "audio".to_string(),
        },
        actor,
    )
    .await
    .unwrap();
    drop(conn);
    let policy = crate::ActivePolicy::builtin().policy;
    let outbox = st.outbox();
    let pass = || rules::library_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox, None);
    let stands = || {
        let (app, path) = (app.clone(), format!("/api/v1/processing/rules/{}", rule.id));
        async move { call(&app, "GET", &path, &owner, None).await.2["library"].clone() }
    };
    // The oldest file open is done: its send answered long ago, and its run is not listed.
    let finish = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query(
                "UPDATE processing_rule_log SET outcome = 'sent', at = now() - interval '2 hours'
                 WHERE id = (SELECT min(id) FROM processing_rule_log
                              WHERE rule_id = $1 AND outcome = 'sending')",
            )
            .bind(rule.id)
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected()
        }
    };

    // Read-only: nothing starts, the reason is on the rule, and it is written once.
    allow(Access::Read).await;
    let marks = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, serde_json::Value>(
                "SELECT value FROM markers WHERE scope = 'processing' AND name = $1",
            )
            .bind(rules::library_marker(rule.id))
            .fetch_optional(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(pass().await.unwrap().queued, 0);
    assert_eq!(stands().await["waits"], "Read-only");
    let first = marks().await;
    assert_eq!(pass().await.unwrap().queued, 0);
    assert_eq!(marks().await, first);

    // Two of five start. While both are open nothing more does.
    allow(Access::Act).await;
    let passed = pass().await.unwrap();
    assert_eq!((passed.rules, passed.queued), (1, 2), "one rule is on");
    for _ in 0..3 {
        assert_eq!(pass().await.unwrap().queued, 0);
    }
    let at = stands().await;
    assert_eq!((&at["open"], &at["left"]), (&json!(2), &json!(3)), "{at}");
    assert_eq!((&at["waits"], &at["ended"]), (&json!(null), &json!(null)));
    let path = format!("/api/v1/processing/rules/{}/run", rule.id);
    let (status, _, asked) = call(&app, "POST", &path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    assert_eq!((&asked["sent"], &asked["left"]), (&json!(0), &json!(3)));

    // One is done: two passes at the same moment start one file between them.
    assert_eq!(finish().await, 1);
    let (a, b) = tokio::join!(pass(), pass());
    assert_eq!(a.unwrap().queued + b.unwrap().queued, 1);
    assert_eq!(stands().await["open"], 2);
    // The rest, one by one, until the round is over.
    while finish().await == 1 {
        assert!(pass().await.unwrap().queued <= 1);
    }
    let at = stands().await;
    assert_eq!((&at["open"], &at["left"]), (&json!(0), &json!(0)), "{at}");
    assert!(at["ended"].is_string(), "{at}");

    // A file that comes later waits for the next round, which starts by itself after a rest.
    seed(6, 6).await;
    assert_eq!(pass().await.unwrap().queued, 0);
    sqlx::query(
        r#"UPDATE markers SET value = jsonb_set(value, '{ended}', '"2026-01-01T00:00:00Z"')
           WHERE scope = 'processing' AND name = $1"#,
    )
    .bind(rules::library_marker(rule.id))
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(pass().await.unwrap().queued, 1);
    // Asked for, the round begins at once, within the limit.
    seed(7, 9).await;
    let (status, _, asked) = call(&app, "POST", &path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    assert_eq!(
        (&asked["sent"], &asked["left"]),
        (&json!(1), &json!(2)),
        "{asked}"
    );

    // Each file went once, and the log holds nothing else.
    let (rows, files): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT path) FROM processing_rule_log WHERE rule_id = $1",
    )
    .bind(rule.id)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!((rows, files), (7, 7));
    // Off, it is not read at all.
    sqlx::query("UPDATE processing_rules SET enabled = false WHERE id = $1")
        .bind(rule.id)
        .execute(&t.pool)
        .await
        .unwrap();
    while finish().await == 1 {}
    assert_eq!(pass().await.unwrap(), rules::LibraryPassed::default());
    assert_eq!(staged_calls(&recorded), 0);
    t.drop_db().await;
}

/// A report only changes the evidence. Sending still requires an enabled rule
/// and an unclaimed file, including when two workers race.
#[tokio::test]
async fn recent_demand_narrows_a_rule_and_never_sends_by_itself() {
    demand_wait_case("expiry").await;
}

#[tokio::test]
async fn demand_wait_respects_a_new_title_protection() {
    demand_wait_case("protect").await;
}

#[tokio::test]
async fn demand_wait_refuses_the_old_file_after_a_rename() {
    demand_wait_case("rename").await;
}

#[tokio::test]
async fn demand_wait_rechecks_the_window_after_a_competing_claim_rolls_back() {
    demand_wait_case("claim").await;
}

#[tokio::test]
async fn demand_wait_records_the_count_at_the_winning_claim() {
    demand_wait_case("growth").await;
}

async fn demand_wait_case(change: &'static str) {
    let Some(t) = TestDb::new(&format!("demand_{change}")).await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_processing(&recorded, "bridge_health_live.json");
    let st = state_on(
        &t.pool,
        journal.clone(),
        &[("BRIDGE_URL", BRIDGE), ("SINGULARR_SYNC_ENABLED", "true")],
        recorded.clone(),
    );
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let bridge = st.engines.processor("bridge").unwrap().clone();
    processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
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
    let app = routes::router(st.clone());
    let owner = [("x-auth-request-email", "owner@example.com")];
    let rules = "/api/v1/processing/rules";
    let app_ref = &app;
    let auth = &owner;
    let preview = |min: i32, atmos: bool| async move {
        call(
            app_ref,
            "POST",
            "/api/v1/processing/rules/preview",
            auth,
            Some(&json!({"conditions":{"minDemand":min,"file":{"atmos":atmos}}}).to_string()),
        )
        .await
    };
    assert_eq!(preview(0, true).await.0, StatusCode::BAD_REQUEST);
    let (status, _, empty) = preview(2, true).await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["count"], 0);
    let mut draft = json!({"name":"In demand","enabled":false,"when":"request","service":"bridge","flow":"audio",
        "conditions":{"minDemand":0,"file":{"atmos":true}}});
    assert_eq!(
        call(&app, "POST", rules, &owner, Some(&draft.to_string()))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    draft["conditions"]["minDemand"] = json!(2);
    let (status, _, created) = call(&app, "POST", rules, &owner, Some(&draft.to_string())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_i64().unwrap();
    let path = format!("{rules}/{id}");
    let run = format!("{path}/run");
    let log = format!("{path}/log");
    let send = || call(&app, "POST", &run, &owner, None);
    let stamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let stamp_ref = &stamp;
    let report = |delivery: String| async move {
        call(
            app_ref,
            "POST",
            "/api/v1/processing/demand",
            auth,
            Some(
                &json!({
                  "schemaVersion":1,"deliveryId":delivery,"title":"movie-1495",
                  "observedAt":stamp_ref
                })
                .to_string(),
            ),
        )
        .await
    };
    let first = uuid::Uuid::new_v4().to_string();
    assert_eq!(report(first.clone()).await.0, StatusCode::CREATED);
    assert_eq!(report(first).await.0, StatusCode::OK);
    assert_eq!(preview(2, true).await.2["count"], 0);
    assert_eq!(
        report(uuid::Uuid::new_v4().to_string()).await.0,
        StatusCode::CREATED
    );
    let found = preview(2, true).await.2;
    assert_eq!(found["count"], 1, "{found}");
    assert!(
        found["files"][0]["evidence"]
            .as_str()
            .unwrap()
            .contains("2 demand reports")
    );
    assert_eq!(preview(2, false).await.2["count"], 0);
    assert_eq!(preview(3, true).await.2["count"], 0);
    for change in [
        "UPDATE demand_events SET observed_at=now()-interval '168 hours'",
        "UPDATE demand_events SET observed_at=now()+interval '60 seconds'",
        "UPDATE demand_events SET title_key='show-1495'",
    ] {
        sqlx::query(change).execute(&t.pool).await.unwrap();
        assert_eq!(preview(2, true).await.2["count"], 0, "{change}");
        sqlx::query("UPDATE demand_events SET observed_at=now(), title_key='movie-1495'")
            .execute(&t.pool)
            .await
            .unwrap();
    }
    // A reported observation is not an import. The next import reads the
    // same evidence and logs a shadow decision for a rule that is off.
    use singularr::core::journal::event;
    use singularr::processing::rules;
    let mut watching = draft.clone();
    watching["when"] = json!("import");
    let (status, _, watch) = call(&app, "POST", rules, &owner, Some(&watching.to_string())).await;
    assert_eq!(status, StatusCode::CREATED, "{watch}");
    let outbox = st.outbox();
    let policy = ActivePolicy::builtin().policy;
    let pass = || rules::import_pass(&t.pool, &journal, &st.engines, &policy, true, &outbox);
    assert_eq!(pass().await.unwrap(), rules::ImportPassed::default());
    let copy: i64 = sqlx::query_scalar("SELECT id FROM copies WHERE relative_path=$1")
        .bind(KINGDOM_FILE)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    tx.append_one(event("copy_added", "copy", copy, "sync:radarr", json!({})))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let import = pass().await.unwrap();
    assert_eq!((import.imports, import.logged, import.sent), (1, 1, 0));
    let shadow = processing_store::rule_log(&t.pool, watch["id"].as_i64().unwrap(), 1)
        .await
        .unwrap();
    assert_eq!(shadow[0].outcome, "shadow");
    assert_eq!(
        shadow[0].evidence.as_deref(),
        found["files"][0]["evidence"].as_str()
    );
    let history = || call(&app, "GET", &log, &owner, None);
    assert_eq!(history().await.2["entries"], json!([]));
    let (status, _, paused) = send().await;
    assert_eq!(status, StatusCode::CONFLICT, "{paused}");
    assert_eq!(history().await.2["entries"], json!([]));
    draft["enabled"] = json!(true);
    let (status, _, saved) = call(&app, "PUT", &path, &owner, Some(&draft.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    // Wait for the first decision before a second transaction changes it.
    let mut edit = t.pool.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *edit)
        .await
        .unwrap();
    if matches!(change, "claim" | "growth") {
        sqlx::query(
            "INSERT INTO processing_rule_log
            (rule_id,rule_version,title_id,copy_id,path,service,flow,outcome)
            SELECT rule_id,rule_version,title_id,copy_id,path,service,flow,'sending'
            FROM processing_rule_log WHERE id=$1",
        )
        .bind(shadow[0].id)
        .execute(&mut *edit)
        .await
        .unwrap();
    } else {
        sqlx::query("SELECT id FROM copies WHERE id=$1 FOR UPDATE")
            .bind(copy)
            .execute(&mut *edit)
            .await
            .unwrap();
    }
    if matches!(change, "expiry" | "claim") {
        sqlx::query(
            "UPDATE demand_events SET observed_at=now()-interval '168 hours'+interval '3 seconds'",
        )
        .execute(&t.pool)
        .await
        .unwrap();
    }
    let change_during_wait = async {
        tokio::time::timeout(std::time::Duration::from_secs(10),async {
            loop {
                let waiting:bool=sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))"
                ).bind(blocker).fetch_one(&t.pool).await.unwrap();
                if waiting { break; }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.expect("the rule waits for the other transaction");
        if matches!(change, "expiry" | "claim") {
            sqlx::query("SELECT pg_sleep(GREATEST(0,extract(epoch FROM max(observed_at)+interval '168 hours'-clock_timestamp()))) FROM demand_events")
                .execute(&t.pool).await.unwrap();
            edit.rollback().await.unwrap();
        } else if change == "growth" {
            sqlx::query("INSERT INTO demand_events (delivery_id,sender,title_id,title_key,observed_at)
                         SELECT gen_random_uuid()::text,0,title_id,'movie-1495',now() FROM copies WHERE id=$1")
                .bind(copy).execute(&t.pool).await.unwrap();
            edit.rollback().await.unwrap();
        } else {
            if change == "protect" {
                singularr::processing::protections::set(
                    &t.pool,
                    &Journal::new(),
                    "movie",
                    1495,
                    None,
                    "owner",
                )
                .await
                .unwrap();
            } else {
                sqlx::query("UPDATE copies SET relative_path='renamed.mkv' WHERE id=$1")
                    .bind(copy)
                    .execute(&mut *edit)
                    .await
                    .unwrap();
            }
            edit.commit().await.unwrap();
        }
    };
    let ((status, _, decision), ()) = tokio::join!(send(), change_during_wait);
    assert_eq!(status, StatusCode::OK, "{change}: {decision}");
    if change == "growth" {
        assert_eq!(decision["sent"], 1, "{decision}");
        let latest = processing_store::rule_log(&t.pool, id, 1).await.unwrap();
        assert!(
            latest[0]
                .evidence
                .as_deref()
                .unwrap()
                .contains("3 demand reports")
        );
        t.drop_db().await;
        return;
    }
    assert_eq!(decision["sent"], 0, "{change}: {decision}");
    let blocked = history().await.2;
    assert_eq!(
        blocked["entries"][0]["outcome"], "skipped",
        "{change}: {blocked}"
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM processing_rule_log WHERE rule_id=$1 AND (act_id IS NOT NULL OR run_id IS NOT NULL OR outcome IN ('sending','queued'))")
       .bind(id).fetch_one(&t.pool).await.unwrap(),0);
    if change != "expiry" {
        t.drop_db().await;
        return;
    }
    sqlx::query("UPDATE demand_events SET observed_at=now()")
        .execute(&t.pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(send(), send());
    for status in [a.0, b.0] {
        assert!(matches!(status, StatusCode::OK | StatusCode::CONFLICT));
    }
    assert_eq!(
        a.2["sent"].as_i64().unwrap_or_default() + b.2["sent"].as_i64().unwrap_or_default(),
        1
    );
    let recent = history().await.2;
    assert!(
        recent["entries"][0]["evidence"]
            .as_str()
            .unwrap()
            .contains("2 demand reports")
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM processing_rule_log WHERE rule_id=$1 AND act_id IS NOT NULL"
        )
        .bind(id)
        .fetch_one(&t.pool)
        .await
        .unwrap(),
        1
    );
    t.drop_db().await;
}
