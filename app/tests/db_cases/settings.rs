//! Settings, configuration and setup: the migrations, the first-run setup and the Plex connection.
use super::*;

#[tokio::test]
async fn migrations_apply_and_the_database_reports_ready() {
    let Some(t) = TestDb::new("migrate").await else {
        return;
    };
    assert!(db::pending_migrations(&t.pool).await.unwrap().is_empty());
    assert!((db::ready_check(t.pool.clone()))().await.is_ok());
    let protected: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
         WHERE n.nspname='public' AND p.proname IN ('request_sessions_from_account','request_intents_from_session','reconfirm_requested_episode')
           AND p.prosecdef AND 'search_path=pg_catalog, public, pg_temp'=ANY(p.proconfig)",
    ).fetch_one(&t.pool).await.unwrap();
    assert_eq!(protected, 3);
    // Running them again changes nothing.
    db::migrate(&t.pool).await.unwrap();
    // Libraries come from the configuration and the engines, never from a seed.
    let libraries = catalog::libraries(&t.pool).await.unwrap();
    assert!(libraries.is_empty());
    t.drop_db().await;
}

#[tokio::test]
async fn an_existing_installation_upgrades_to_completed_setup() {
    let Some(t) = TestDb::bare("setup_upgrade").await else {
        return;
    };
    // Apply the exact pre-setup migrations to an otherwise empty installation. Neither
    // connector rows nor recent owner activity are needed to recognize its database.
    let prior = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            db::MIGRATOR
                .iter()
                .filter(|m| (1..=38).contains(&m.version))
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    prior.run(&t.pool).await.unwrap();
    let pending = db::pending_migrations(&t.pool).await.unwrap();
    assert!(pending.iter().any(|m| m.starts_with("0 setup lifecycle")));
    db::migrate(&t.pool).await.unwrap();
    db::migrate(&t.pool).await.unwrap();
    let app = routes::router(state_on(&t.pool, Journal::new(), &[], Recorded::new()));
    let owner = [("x-auth-request-email", "owner@example.com")];
    let (status, _, body) = call(&app, "GET", "/api/v1/setup", &owner, None).await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, serde_json::json!({"step":"complete"}))
    );
    t.drop_db().await;
}

#[tokio::test]
async fn owner_setup_survives_restarts_and_competing_tabs() {
    use serde_json::json;
    let Some(t) = TestDb::new("setup_api").await else {
        return;
    };
    let config = [("RADARR_API_KEY", "fixture"), ("SONARR_API_KEY", "fixture")];
    let app_state = || state_on(&t.pool, Journal::new(), &config, Recorded::new());
    let state = app_state();
    let (key, _) = granted(&state, "Setup test", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(state);
    let other = routes::router(app_state());
    let route = "/api/v1/setup";
    let owner = [("x-auth-request-email", "owner@example.com")];
    let bearer = [("authorization", key.as_str())];
    let body = |step: &str| json!({"step":step});
    let transition = |from: &str, step: &str| json!({"from":from,"step":step}).to_string();
    let a = transition("path", "server");
    let b = transition("path", "integrations");
    for (method, payload) in [("GET", None), ("PATCH", Some(a.as_str()))] {
        assert_eq!(
            call(&app, method, route, &[], payload).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&app, method, route, &bearer, payload).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let (_, _, first) = call(&app, "GET", route, &owner, None).await;
    assert_eq!(first, body("path"));
    for invalid in [
        json!({"step":"review"}),
        json!({"from":"path","step":"server","managementPath":null}),
        json!({"from":"path","step":"unknown"}),
        json!({"from":"path","step":"people","reset":true}),
    ] {
        assert_eq!(
            call(&app, "PATCH", route, &owner, Some(&invalid.to_string()))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    // Independent journals model separate server processes sharing the same PostgreSQL row.
    let (a_reply, b_reply) = tokio::join!(
        call(&app, "PATCH", route, &owner, Some(&a)),
        call(&other, "PATCH", route, &owner, Some(&b))
    );
    let (success, conflict, winner, retry) = if a_reply.0 == StatusCode::OK {
        (a_reply, b_reply, "server", a)
    } else {
        (b_reply, a_reply, "integrations", b)
    };
    assert_eq!((success.0, success.2), (StatusCode::OK, body(winner)));
    assert_eq!(
        (conflict.0, conflict.2),
        (StatusCode::CONFLICT, body(winner))
    );
    assert_eq!(
        call(&app, "PATCH", route, &owner, Some(&retry)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        actors_of(&t.pool, "setup_step_changed").await,
        ["user:owner@example.com"]
    );
    db::migrate(&t.pool).await.unwrap();
    let restarted = routes::router(app_state());
    assert_eq!(
        call(&restarted, "GET", route, &owner, None).await.2,
        body(winner)
    );
    for (from, step) in [
        (winner, "libraries"),
        ("libraries", "path"),
        ("path", "people"),
        ("people", "review"),
        ("review", "complete"),
    ] {
        let (status, _, got) = call(
            &restarted,
            "PATCH",
            route,
            &owner,
            Some(&transition(from, step)),
        )
        .await;
        assert_eq!((status, got), (StatusCode::OK, body(step)));
    }
    for (from, step) in [("complete", "path"), ("review", "server")] {
        let (status, _, got) =
            call(&app, "PATCH", route, &owner, Some(&transition(from, step))).await;
        assert_eq!((status, got), (StatusCode::CONFLICT, body("complete")));
    }
    assert_eq!(
        call(
            &app,
            "PATCH",
            route,
            &owner,
            Some(&transition("review", "complete"))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(actors_of(&t.pool, "setup_step_changed").await.len(), 6);
    t.drop_db().await;
}

#[tokio::test]
async fn plex_connection_acknowledges_only_the_revision_still_current() {
    use singularr::api::state::ConnectionUpdates;
    use tokio::sync::watch;
    let Some(t) = TestDb::new("plex_apply").await else {
        return;
    };
    let key = "12".repeat(32);
    let config = [("SINGULARR_CONNECTION_KEY", key.as_str())];
    let owner = [("x-auth-request-email", "owner@example.com")];
    let route = "/api/v1/integrations/plex/connection";
    let retiring = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(t.pool.connect_options().as_ref().clone());
    let first = state_with(&retiring, Journal::new(), &config);
    let other = routes::router(state_with(&t.pool, Journal::new(), &config));
    let (requested, mut observed) = watch::channel(0);
    let (applied, _) = watch::channel(0);
    let updates = Arc::new(ConnectionUpdates {
        bootstrap: first.config.clone(),
        pool: t.pool.clone(),
        requested,
        applied: applied.clone(),
    });
    let slow = routes::router(first.with_connection_updates(updates));
    let initial = r#"{"revision":0,"url":"http://plex-home","token":"test-secret-one"}"#;
    let replace = r#"{"revision":1,"url":"http://plex-home","token":"test-secret-two"}"#;
    let (saved, winning) = tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(call(&slow, "PUT", route, &owner, Some(initial)), async {
            observed.wait_for(|v| *v == 1).await.unwrap();
            let reply = call(&other, "PUT", route, &owner, Some(replace)).await;
            retiring.close().await;
            applied.send_replace(2);
            reply
        })
    })
    .await
    .unwrap();
    assert_eq!(winning.0, StatusCode::OK);
    assert_eq!(winning.2["revision"], 2);
    assert_eq!(saved.0, StatusCode::CONFLICT);
    assert_eq!(saved.2, winning.2);

    // The same fence applies to retaining an existing token, which does not increment the revision.
    applied.send_replace(1);
    let keep = r#"{"revision":2,"url":"http://plex-home"}"#;
    let (unchanged, removed) = tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(call(&slow, "PUT", route, &owner, Some(keep)), async {
            observed.wait_for(|v| *v == 2).await.unwrap();
            let reply = call(&other, "DELETE", route, &owner, Some(r#"{"revision":2}"#)).await;
            applied.send_replace(3);
            reply
        })
    })
    .await
    .unwrap();
    assert_eq!(removed.0, StatusCode::OK);
    assert_eq!(removed.2["revision"], 3);
    assert_eq!(unchanged.0, StatusCode::CONFLICT);
    assert_eq!(unchanged.2, removed.2);
    t.drop_db().await;
}

#[tokio::test]
async fn plex_connection_projections_withhold_embedded_credentials_everywhere() {
    let Some(t) = TestDb::new("plex_redaction").await else {
        return;
    };
    let owner = [("x-auth-request-email", "owner@example.com")];
    let token = "example-secret-pinned";
    for url in [
        format!("http://plex-home:32400/?x={token}"),
        format!("http://plex-home:32400/#{token}"),
        format!("http://owner:{token}@plex-home:32400"),
        format!("http://plex-home:32400/proxy/{token}"),
    ] {
        let st = state_with(
            &t.pool,
            Journal::new(),
            &[("PLEX_URL", &url), ("PLEX_TOKEN", token)],
        );
        assert!(!st.config.to_string().contains(token));
        let allow = singularr::engines::service::allowlist(&st.config).unwrap();
        assert!(
            !allow
                .hosts()
                .any(|(address, rule)| address.contains(token) || rule.label == "plex")
        );
        assert!(st.engines.plex_server().is_none());
        assert!(!st.config.integration("plex").unwrap().configured());
        let app = routes::router(st);
        for path in [
            "/api/v1/integrations/plex/connection",
            "/api/v1/integrations",
            "/api/v1/integrations/plex",
        ] {
            let (status, _, v) = call(&app, "GET", path, &owner, None).await;
            assert_eq!(status, StatusCode::OK);
            assert!(!v.to_string().contains(token));
            if path.ends_with("/connection") {
                assert!(v["url"].is_null());
                assert_eq!(v["tokenSet"], true);
                assert_eq!(v["configured"], false);
                assert_eq!(v["editable"], false);
            } else if path.ends_with("/plex") {
                let field = v["settings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["key"] == "integrations.plex.address")
                    .unwrap();
                assert!(v["address"].is_null() && field["value"].is_null());
            } else {
                let plex = v["integrations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|e| e["id"] == "plex")
                    .unwrap();
                assert!(plex["address"].is_null());
            }
        }
    }
    t.drop_db().await;
}

#[tokio::test]
async fn plex_connection_owner_cas_seals_rotates_and_recovers_after_restart() {
    use serde_json::json;
    use singularr::engines::connection;
    let Some(t) = TestDb::new("plex_store").await else {
        return;
    };
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let path = dir.to_str().unwrap();
    let transport = Recorded::new();
    let make = |extra: &[(&str, &str)]| {
        let mut env = vec![("SINGULARR_DATA_DIR", path)];
        env.extend_from_slice(extra);
        state_on(&t.pool, Journal::new(), &env, transport.clone())
    };
    let first = make(&[]);
    let other = make(&[]);
    let (key, _) = granted(
        &first,
        "Plex connection check",
        vec![Grant::whole(Area::All)],
    )
    .await;
    let one = routes::router(first.clone());
    let two = routes::router(other.clone());
    let route = "/api/v1/integrations/plex/connection";
    let owner = [("x-auth-request-email", "owner@example.com")];
    let bearer = [("authorization", key.as_str())];
    let url = "http://media.example.test:32400/plex";
    let initial_token = "synthetic-start-only";
    let save = |rev: i64, url: &str, token: &str| {
        json!({"revision":rev,"url":url,"token":token}).to_string()
    };
    let init = save(0, url, initial_token);
    for (method, body) in [
        ("GET", None),
        ("PUT", Some(init.as_str())),
        ("DELETE", Some(r#"{"revision":0}"#)),
    ] {
        assert_eq!(
            call(&one, method, route, &[], body).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&one, method, route, &bearer, body).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let no_connection = json!({"integrationId":"plex","source":"none","url":null,"tokenSet":false,"configured":false,"editable":true,"revision":0});
    assert_eq!(
        call(&one, "GET", route, &owner, None).await.2,
        no_connection
    );
    assert!(!dir.join("connection.key").exists());

    for invalid in [
        "ftp://media.example.test",
        "http://user:pass@plex",
        "http://media.example.test/?token=synthetic",
        "http://media.example.test/#fragment",
        "http://169.254.169.254",
        "http://[::ffff:169.254.169.254]",
        "https://api.themoviedb.org",
        "http://metadata.google.internal",
        RADARR,
    ] {
        let reply = call(
            &one,
            "PUT",
            route,
            &owner,
            Some(&save(0, invalid, initial_token)),
        )
        .await;
        assert_eq!(reply.0, StatusCode::UNPROCESSABLE_ENTITY, "{invalid}");
        assert!(reply.2["errors"]["url"].is_string());
        assert!(!reply.2.to_string().contains(initial_token));
    }
    let malformed = json!({"revision":initial_token,"url":url,"token":initial_token}).to_string();
    let reply = call(&one, "PUT", route, &owner, Some(&malformed)).await;
    assert_eq!(reply.0, StatusCode::BAD_REQUEST);
    assert!(!reply.2.to_string().contains(initial_token));
    for invalid in [
        json!({"revision":0,"url":url}),
        json!({"revision":0,"url":url,"token":"  "}),
    ] {
        let reply = call(&one, "PUT", route, &owner, Some(&invalid.to_string())).await;
        assert_eq!(reply.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(reply.2["errors"]["token"].is_string());
    }
    // A failure after the storage update must not leave an unjournaled connection behind.
    sqlx::raw_sql("CREATE FUNCTION test_plex_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF NEW.kind='plex_connection_changed' THEN RAISE EXCEPTION 'fixture failure'; END IF; RETURN NEW;
                 END $$; CREATE TRIGGER test_plex_failure BEFORE INSERT ON events FOR EACH ROW EXECUTE FUNCTION test_plex_failure();")
        .execute(&t.pool).await.unwrap();
    assert_eq!(
        call(&one, "PUT", route, &owner, Some(&init)).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        call(&two, "GET", route, &owner, None).await.2,
        no_connection
    );
    sqlx::query("DROP TRIGGER test_plex_failure ON events")
        .execute(&t.pool)
        .await
        .unwrap();
    let accepted = call(&one, "PUT", route, &owner, Some(&init)).await;
    assert_eq!(accepted.0, StatusCode::OK, "{}", accepted.2);
    assert_eq!(
        accepted.2,
        json!({"integrationId":"plex","source":"saved","url":url,"tokenSet":true,"configured":true,"editable":true,"revision":1})
    );
    assert_eq!(
        call(&two, "PUT", route, &owner, Some(&init)).await.0,
        StatusCode::CONFLICT
    );
    let disk = || {
        sqlx::query_scalar::<_, Vec<u8>>("SELECT sealed_token FROM plex_connection WHERE singleton")
            .fetch_one(&t.pool)
    };
    let sealed = disk().await.unwrap();
    assert!(
        !sealed
            .windows(initial_token.len())
            .any(|w| w == initial_token.as_bytes())
    );
    // A fresh process opens the original file and gets exactly the credential the winner saved.
    let restart = make(&[]);
    let resolved = connection::resolve(&t.pool, restart.bootstrap_config())
        .await
        .unwrap();
    assert_eq!(
        resolved.server.unwrap().secret.as_deref(),
        Some(initial_token)
    );
    let keep = json!({"url":format!("{url}/"),"revision":1}).to_string();
    assert_eq!(
        call(&two, "PUT", route, &owner, Some(&keep)).await.2,
        accepted.2
    );
    let moved = json!({"url":"https://elsewhere.example.test","revision":1}).to_string();
    assert_eq!(
        call(&two, "PUT", route, &owner, Some(&moved)).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let a = save(1, url, "synthetic-rotate-a");
    let b = save(1, url, "synthetic-rotate-b");
    let (a_reply, b_reply) = tokio::join!(
        call(&one, "PUT", route, &owner, Some(&a)),
        call(&two, "PUT", route, &owner, Some(&b))
    );
    let (win, lose, winner) = if a_reply.0 == StatusCode::OK {
        (a_reply, b_reply, "synthetic-rotate-a")
    } else {
        (b_reply, a_reply, "synthetic-rotate-b")
    };
    assert_eq!((win.0, lose.0), (StatusCode::OK, StatusCode::CONFLICT));
    assert_eq!(win.2, lose.2);
    assert_eq!(win.2["revision"], 2);
    let rotated = connection::resolve(&t.pool, restart.bootstrap_config())
        .await
        .unwrap();
    assert_eq!(rotated.server.unwrap().secret.as_deref(), Some(winner));
    assert_ne!(disk().await.unwrap(), sealed);

    for pin in [
        ("PLEX_URL", "http://pinned.example.test"),
        ("PLEX_TOKEN", "fixture-deployment-token"),
    ] {
        let pinned = make(&[pin]);
        assert!(
            connection::resolve(&t.pool, pinned.bootstrap_config())
                .await
                .unwrap()
                .server
                .is_none()
        );
        let pinned = routes::router(pinned);
        let view = call(&pinned, "GET", route, &owner, None).await.2;
        assert_eq!(view["source"], "deployment");
        assert_eq!(view["editable"], false);
        assert_eq!(view["configured"], false);
        assert_eq!(view["tokenSet"], pin.0 == "PLEX_TOKEN");
        assert!(!view.to_string().contains("fixture-deployment-token"));
        assert_eq!(
            call(&pinned, "PUT", route, &owner, Some(&a)).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(&pinned, "DELETE", route, &owner, Some(r#"{"revision":2}"#))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }

    let file_dir = dir.join("connection.toml");
    std::fs::write(
        &file_dir,
        "[[integration]]\nid='screen-room'\ntype='plex'\n",
    )
    .unwrap();
    let file = make(&[("SINGULARR_INSTANCE", file_dir.to_str().unwrap())]);
    let explicit = connection::resolve(&t.pool, file.bootstrap_config())
        .await
        .unwrap();
    assert_eq!(explicit.view.integration_id, "screen-room");
    assert!(!explicit.view.editable);
    assert!(explicit.server.is_none());
    assert_eq!(
        call(
            &routes::router(file),
            "DELETE",
            route,
            &owner,
            Some(r#"{"revision":2}"#)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    std::fs::remove_file(file_dir).unwrap();

    let key_path = dir.join("connection.key");
    let backup = dir.join("backup");
    std::fs::rename(&key_path, &backup).unwrap();
    assert!(
        connection::resolve(&t.pool, restart.bootstrap_config())
            .await
            .is_err()
    );
    assert_eq!(call(&two, "GET", route, &owner, None).await.2, win.2);
    assert_eq!(
        call(
            &two,
            "PUT",
            route,
            &owner,
            Some(&save(2, url, "synthetic-recovery"))
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(!key_path.exists());
    std::fs::rename(&backup, &key_path).unwrap();
    assert_eq!(
        connection::resolve(&t.pool, restart.bootstrap_config())
            .await
            .unwrap()
            .server
            .unwrap()
            .secret
            .as_deref(),
        Some(winner)
    );
    let wrong_key = "02".repeat(32);
    assert!(
        connection::resolve(
            &t.pool,
            make(&[("SINGULARR_CONNECTION_KEY", wrong_key.as_str())]).bootstrap_config()
        )
        .await
        .is_err()
    );

    assert_eq!(
        call(&one, "DELETE", route, &owner, Some(r#"{"revision":1}"#))
            .await
            .0,
        StatusCode::CONFLICT
    );
    // Clear an inaccessible credential intentionally, without creating or decrypting a key.
    std::fs::remove_file(&key_path).unwrap();
    let removed = call(&two, "DELETE", route, &owner, Some(r#"{"revision":2}"#)).await;
    assert_eq!(removed.0, StatusCode::OK);
    assert_eq!(removed.2["source"], "none");
    assert_eq!(removed.2["revision"], 3);
    assert!(
        connection::resolve(&t.pool, restart.bootstrap_config())
            .await
            .unwrap()
            .server
            .is_none()
    );
    assert_eq!(
        call(&one, "PUT", route, &owner, Some(&a)).await.0,
        StatusCode::CONFLICT
    );
    let events: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT body FROM events WHERE kind='plex_connection_changed' ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        events,
        vec![
            json!({"revision":1,"configured":true}),
            json!({"revision":2,"configured":true}),
            json!({"revision":3,"configured":false})
        ]
    );
    assert!(transport.calls_sent().is_empty());
    assert!(!key_path.exists());
    let deployment_key = "11".repeat(32);
    let external = make(&[("SINGULARR_CONNECTION_KEY", deployment_key.as_str())]);
    assert_eq!(
        call(
            &routes::router(external.clone()),
            "PUT",
            route,
            &owner,
            Some(&save(3, url, "external-key-sample"))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(!key_path.exists());
    assert_eq!(
        connection::resolve(&t.pool, external.bootstrap_config())
            .await
            .unwrap()
            .server
            .unwrap()
            .secret
            .as_deref(),
        Some("external-key-sample")
    );
    std::fs::remove_dir(dir).unwrap();
    t.drop_db().await;
}

#[tokio::test]
async fn setup_management_path_and_its_step_are_one_transaction() {
    use serde_json::{Value, json};
    let Some(t) = TestDb::new("setup_choice").await else {
        return;
    };
    const KEY: &str = "general.managementPath";
    let make = |extra: &[(&str, &str)]| state_on(&t.pool, Journal::new(), extra, Recorded::new());
    let one = make(&[]);
    let two = make(&[]);
    let app = routes::router(one.clone());
    let other = routes::router(two.clone());
    let owner = [("x-auth-request-email", "owner@example.com")];
    let path = "/api/v1/setup";
    let native = r#"{"from":"path","step":"server","managementPath":"native"}"#;
    let connected = r#"{"from":"path","step":"server","managementPath":"connected"}"#;
    let skip = r#"{"from":"path","step":"server"}"#;
    let back = r#"{"from":"server","step":"path"}"#;
    let current = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT value FROM settings WHERE scope='instance' AND key='general.managementPath'",
        )
        .fetch_optional(&t.pool)
    };
    let events = || {
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM events WHERE kind='setting_changed' AND subject_id='general.managementPath'").fetch_one(&t.pool)
    };

    for (router, payload) in [
        (
            &app,
            r#"{"from":"path","step":"server","managementPath":"invalid"}"#,
        ),
        (
            &app,
            r#"{"from":"path","step":"path","managementPath":"native"}"#,
        ),
        (
            &app,
            r#"{"from":"review","step":"complete","managementPath":"native"}"#,
        ),
    ] {
        let (s, _, v) = call(router, "PATCH", path, &owner, Some(payload)).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
        assert!(v["errors"][KEY].is_string());
    }
    for settings in [
        vec![("SINGULARR_MANAGEMENT_PATH", "connected")],
        vec![("RADARR_API_KEY", "fixture")],
    ] {
        let pinned = routes::router(make(&settings));
        let (s, _, v) = call(&pinned, "PATCH", path, &owner, Some(native)).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
        assert!(v["errors"][KEY].is_string());
    }
    assert_eq!(current().await.unwrap(), None);
    assert_eq!(
        call(&app, "GET", path, &owner, None).await.2,
        json!({"step":"path"})
    );

    // Fail after setup and setting writes but before their common commit.
    sqlx::raw_sql("CREATE FUNCTION test_setup_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                     IF NEW.kind='setting_changed' THEN RAISE EXCEPTION 'fixture failure'; END IF; RETURN NEW;
                   END $$; CREATE TRIGGER test_setup_failure BEFORE INSERT ON events FOR EACH ROW EXECUTE FUNCTION test_setup_failure();")
        .execute(&t.pool).await.unwrap();
    let before = one.settings.value(KEY);
    let (status, _, failure) = call(&app, "PATCH", path, &owner, Some(connected)).await;
    assert_eq!(
        (status, &failure["code"]),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            &json!("singularr.database")
        )
    );
    assert_eq!(current().await.unwrap(), None);
    assert_eq!(one.settings.value(KEY), before);
    assert!(actors_of(&t.pool, "setup_step_changed").await.is_empty());
    assert_eq!(
        call(&app, "GET", path, &owner, None).await.2,
        json!({"step":"path"})
    );
    sqlx::query("DROP TRIGGER test_setup_failure ON events")
        .execute(&t.pool)
        .await
        .unwrap();

    let (a, b) = tokio::join!(
        call(&app, "PATCH", path, &owner, Some(native)),
        call(&other, "PATCH", path, &owner, Some(connected))
    );
    let (won, lost, winner, accepted, declined, cache) = if a.0 == StatusCode::OK {
        (a, b, "native", native, connected, &one.settings)
    } else {
        (b, a, "connected", connected, native, &two.settings)
    };
    assert_eq!((won.0, won.2), (StatusCode::OK, json!({"step":"server"})));
    assert_eq!(
        (lost.0, lost.2),
        (StatusCode::CONFLICT, json!({"step":"server"}))
    );
    assert_eq!(current().await.unwrap(), Some(json!(winner)));
    assert_eq!(cache.value(KEY), json!(winner));
    let losing = if winner == "native" { &other } else { &app };
    let pinned = routes::router(make(&[("SINGULARR_MANAGEMENT_PATH", "connected")]));
    for (router, expected, source) in [
        (losing, winner, "saved"),
        (&pinned, "connected", "environment"),
    ] {
        let (status, _, data) = call(router, "GET", "/api/v1/settings", &owner, None).await;
        assert_eq!(status, StatusCode::OK);
        let view: singularr::settings::model::SettingsView = serde_json::from_value(data).unwrap();
        let field = view
            .sections
            .iter()
            .flat_map(|s| &s.groups)
            .flat_map(|g| &g.fields)
            .find(|f| f.key == KEY)
            .unwrap();
        assert_eq!(
            (field.value.as_ref(), field.source.as_str()),
            (Some(&json!(expected)), source)
        );
    }
    assert_eq!(events().await.unwrap(), 1);
    for (payload, status) in [
        (accepted, StatusCode::OK),
        (declined, StatusCode::CONFLICT),
        (skip, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            call(&other, "PATCH", path, &owner, Some(payload)).await.0,
            status
        );
    }
    assert_eq!(events().await.unwrap(), 1);
    assert_eq!(actors_of(&t.pool, "setup_step_changed").await.len(), 1);
    assert_eq!(
        call(&other, "PATCH", path, &owner, Some(back)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "PATCH", path, &owner, Some(skip)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "PATCH", path, &owner, Some(skip)).await.0,
        StatusCode::OK
    );
    // The last step was accepted without a choice. Even an explicit request matching the
    // effective value is a different request. It cannot rewrite either row or publish a cache.
    assert_eq!(
        call(&other, "PATCH", path, &owner, Some(accepted)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(events().await.unwrap(), 1);
    assert_eq!(current().await.unwrap(), Some(json!(winner)));
    assert_eq!(
        call(&app, "PATCH", path, &owner, Some(back)).await.0,
        StatusCode::OK
    );
    let (keep, change) = tokio::join!(
        call(&app, "PATCH", path, &owner, Some(skip)),
        call(&other, "PATCH", path, &owner, Some(declined))
    );
    let (new_value, new_events) = if keep.0 == StatusCode::OK {
        assert_eq!(change.0, StatusCode::CONFLICT);
        (winner, 1)
    } else {
        assert_eq!((keep.0, change.0), (StatusCode::CONFLICT, StatusCode::OK));
        (
            if winner == "native" {
                "connected"
            } else {
                "native"
            },
            2,
        )
    };
    assert_eq!(current().await.unwrap(), Some(json!(new_value)));
    assert_eq!(events().await.unwrap(), new_events);
    t.drop_db().await;
}

/// A database that took a higher migration before a lower one was written (0010 before 0009)
/// takes the lower one at the next start.
#[tokio::test]
async fn a_migration_numbered_below_an_applied_one_is_still_applied() {
    let Some(t) = TestDb::new("order").await else {
        return;
    };
    sqlx::query(
        "ALTER TABLE downloads DROP COLUMN speed_bytes, DROP COLUMN eta_seconds,
             DROP COLUMN seeds, DROP COLUMN peers, DROP COLUMN indexer",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 9")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(db::pending_migrations(&t.pool).await.unwrap().len(), 1);
    db::migrate(&t.pool).await.unwrap();
    assert!(db::pending_migrations(&t.pool).await.unwrap().is_empty());
    let columns: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.columns
         WHERE table_name = 'downloads' AND column_name IN ('speed_bytes', 'indexer')",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(columns, 2);
    t.drop_db().await;
}
