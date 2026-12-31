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
        services: watch::channel(0).0,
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
        // The Connected stack needs a configured Radarr or Sonarr.
        (&app, connected),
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

    // The path an earlier version let the owner save: the Connected stack with no manager. The
    // way back to Native stays open.
    sqlx::query(
        r#"INSERT INTO settings (scope, key, value, saved_by)
           VALUES ('instance', $1, '"connected"', 'user:owner@example.com')"#,
    )
    .bind(KEY)
    .execute(&t.pool)
    .await
    .unwrap();
    one.settings.reload(&t.pool).await.unwrap();
    two.settings.reload(&t.pool).await.unwrap();

    // Fail after setup and setting writes but before their common commit.
    sqlx::raw_sql("CREATE FUNCTION test_setup_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                     IF NEW.kind='setting_changed' THEN RAISE EXCEPTION 'fixture failure'; END IF; RETURN NEW;
                   END $$; CREATE TRIGGER test_setup_failure BEFORE INSERT ON events FOR EACH ROW EXECUTE FUNCTION test_setup_failure();")
        .execute(&t.pool).await.unwrap();
    let before = one.settings.value(KEY);
    assert_eq!(before, json!("connected"));
    let (status, _, failure) = call(&app, "PATCH", path, &owner, Some(native)).await;
    assert_eq!(
        (status, &failure["code"]),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            &json!("singularr.database")
        )
    );
    assert_eq!(current().await.unwrap(), Some(json!("connected")));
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

    // One tab switches to Native, the other leaves the step without a choice.
    let (a, b) = tokio::join!(
        call(&app, "PATCH", path, &owner, Some(native)),
        call(&other, "PATCH", path, &owner, Some(skip))
    );
    let (won, lost, switched, accepted, declined, cache) = if a.0 == StatusCode::OK {
        (a, b, true, native, skip, &one.settings)
    } else {
        (b, a, false, skip, native, &two.settings)
    };
    let winner = if switched { "native" } else { "connected" };
    let changes = i64::from(switched);
    assert_eq!((won.0, won.2), (StatusCode::OK, json!({"step":"server"})));
    assert_eq!(
        (lost.0, lost.2),
        (StatusCode::CONFLICT, json!({"step":"server"}))
    );
    assert_eq!(current().await.unwrap(), Some(json!(winner)));
    assert_eq!(cache.value(KEY), json!(winner));
    let losing = if switched { &other } else { &app };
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
    assert_eq!(events().await.unwrap(), changes);
    for (payload, status) in [
        (accepted, StatusCode::OK),
        (declined, StatusCode::CONFLICT),
        (connected, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            call(&other, "PATCH", path, &owner, Some(payload)).await.0,
            status
        );
    }
    assert_eq!(events().await.unwrap(), changes);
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
        call(&other, "PATCH", path, &owner, Some(native)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(events().await.unwrap(), changes);
    assert_eq!(current().await.unwrap(), Some(json!(winner)));
    assert_eq!(
        call(&app, "PATCH", path, &owner, Some(back)).await.0,
        StatusCode::OK
    );
    let (keep, change) = tokio::join!(
        call(&app, "PATCH", path, &owner, Some(skip)),
        call(&other, "PATCH", path, &owner, Some(native))
    );
    let (new_value, new_events) = if keep.0 == StatusCode::OK {
        assert_eq!(change.0, StatusCode::CONFLICT);
        (winner, changes)
    } else {
        assert_eq!((keep.0, change.0), (StatusCode::CONFLICT, StatusCode::OK));
        ("native", changes + i64::from(!switched))
    };
    assert_eq!(current().await.unwrap(), Some(json!(new_value)));
    assert_eq!(events().await.unwrap(), new_events);
    t.drop_db().await;
}

/// The Native path's setup walks a step for the download client and one for the indexers; the
/// Connected path keeps the managers' step. Each new step is checkpointed like the others, is
/// kept across a restart, and a step of either path can be left for one of the other.
#[tokio::test]
async fn native_setup_walks_the_download_client_and_indexer_steps() {
    use serde_json::json;
    let Some(t) = TestDb::new("setup_native_steps").await else {
        return;
    };
    let app = routes::router(state_on(&t.pool, Journal::new(), &[], Recorded::new()));
    let owner = [("x-auth-request-email", "owner@example.com")];
    let route = "/api/v1/setup";
    let change = |from: &str, step: &str| json!({"from":from,"step":step}).to_string();
    for (from, step) in [
        ("path", "server"),
        ("server", "downloads"),
        ("downloads", "indexers"),
        ("indexers", "libraries"),
        ("libraries", "indexers"),
        ("indexers", "integrations"),
        ("integrations", "downloads"),
    ] {
        let (status, _, got) = call(&app, "PATCH", route, &owner, Some(&change(from, step))).await;
        assert_eq!((status, got), (StatusCode::OK, json!({ "step": step })));
    }
    // The same change sent twice is a replay; one from a step left behind is a conflict.
    let replay = change("integrations", "downloads");
    assert_eq!(
        call(&app, "PATCH", route, &owner, Some(&replay)).await.0,
        StatusCode::OK
    );
    let (status, _, got) = call(
        &app,
        "PATCH",
        route,
        &owner,
        Some(&change("indexers", "libraries")),
    )
    .await;
    assert_eq!(
        (status, got),
        (StatusCode::CONFLICT, json!({"step":"downloads"}))
    );
    db::migrate(&t.pool).await.unwrap();
    let restarted = routes::router(state_on(&t.pool, Journal::new(), &[], Recorded::new()));
    assert_eq!(
        call(&restarted, "GET", route, &owner, None).await.2,
        json!({"step":"downloads"})
    );
    assert_eq!(actors_of(&t.pool, "setup_step_changed").await.len(), 7);
    t.drop_db().await;
}

/// The rollback of 0066 takes an installation left at a step of the Native path back to the
/// step the earlier version has there, and the migration applies again after it.
#[tokio::test]
async fn the_native_setup_steps_roll_back_to_the_integrations_step() {
    let Some(db) = TestDb::bare("setup_steps_rollback").await else {
        return;
    };
    let p = &db.pool;
    // By the type's name, at each run: a `'setup_step'::regtype` would be fixed in the statement
    // a connection keeps, and the rollback makes the type again under another id.
    let labels = || {
        sqlx::query_scalar::<_, String>(
            "SELECT e.enumlabel::text FROM pg_enum e JOIN pg_type t ON t.oid = e.enumtypid
             WHERE t.typname = 'setup_step' ORDER BY e.enumsortorder",
        )
        .fetch_all(p)
    };
    singularr::core::db::MIGRATOR.run_to(66, p).await.unwrap();
    assert_eq!(
        labels().await.unwrap(),
        [
            "path",
            "server",
            "downloads",
            "indexers",
            "integrations",
            "libraries",
            "people",
            "review",
            "complete"
        ]
    );
    sqlx::query("UPDATE setup_state SET step='indexers', previous_step='downloads'")
        .execute(p)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0066_setup_native_steps.sql"))
        .execute(p)
        .await
        .unwrap();
    let steps: (String, Option<String>) =
        sqlx::query_as("SELECT step::text, previous_step::text FROM setup_state")
            .fetch_one(p)
            .await
            .unwrap();
    assert_eq!(
        steps,
        ("integrations".to_string(), Some("integrations".to_string()))
    );
    assert_eq!(
        labels().await.unwrap(),
        [
            "path",
            "server",
            "integrations",
            "libraries",
            "people",
            "review",
            "complete"
        ]
    );
    singularr::core::db::MIGRATOR.run_to(66, p).await.unwrap();
    assert_eq!(labels().await.unwrap().len(), 9);
    db.drop_db().await;
}

/// Who set a notification channel's destination: a channel saved before takes its last writer,
/// and the rollback takes the column away.
#[tokio::test]
async fn a_saved_channel_s_destination_is_its_last_writer_s_and_rolls_back() {
    let Some(db) = TestDb::bare("notify_destination_by").await else {
        return;
    };
    let p = &db.pool;
    singularr::core::db::MIGRATOR.run_to(66, p).await.unwrap();
    sqlx::query(
        "INSERT INTO notification_channels (type, name, created_by, updated_by)
         VALUES ('webhook', 'Hook', 'user:owner@example.com', 'key:7:notifier'),
                ('ntfy', 'Phone', 'key:7:notifier', 'user:owner@example.com')",
    )
    .execute(p)
    .await
    .unwrap();
    singularr::core::db::MIGRATOR.run_to(69, p).await.unwrap();
    let by = || {
        sqlx::query_scalar::<_, String>(
            "SELECT destination_by FROM notification_channels ORDER BY id",
        )
        .fetch_all(p)
    };
    assert_eq!(
        by().await.unwrap(),
        ["key:7:notifier", "user:owner@example.com"]
    );
    sqlx::raw_sql(include_str!(
        "../../rollback/0069_notification_destination_by.sql"
    ))
    .execute(p)
    .await
    .unwrap();
    assert!(by().await.is_err(), "the column is gone");
    let names: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_channels")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(names, 2);
    singularr::core::db::MIGRATOR.run_to(69, p).await.unwrap();
    assert_eq!(by().await.unwrap().len(), 2);
    db.drop_db().await;
}

/// Who set a saved channel's destination, read from the journal: the newest add, or the newest
/// change that moved the destination (for a key, one that named an email's user or recipients, a
/// topic, a chat or a secret too); the last writer when the journal says nothing.
#[tokio::test]
async fn a_saved_channel_s_destination_is_whoever_last_set_it() {
    let Some(db) = TestDb::bare("notify_destination_journal").await else {
        return;
    };
    let p = &db.pool;
    singularr::core::db::MIGRATOR.run_to(66, p).await.unwrap();
    const OWNER: &str = "user:owner@example.com";
    const KEY: &str = "key:7:notifier";
    type Changes<'a> = &'a [(&'a str, &'a str, &'a [&'a str])];
    let channels: [(&str, &str, Changes); 7] = [
        // The owner's, a key renamed and enabled it: the owner's.
        (
            "ntfy",
            KEY,
            &[
                ("notification_channel_added", OWNER, &[]),
                ("notification_channel_changed", KEY, &["name", "enabled"]),
            ],
        ),
        // The owner's, a key moved its server: the key's.
        (
            "ntfy",
            KEY,
            &[
                ("notification_channel_added", OWNER, &[]),
                ("notification_channel_changed", KEY, &["settings.server"]),
            ],
        ),
        // A key's, the owner disabled it: the key's.
        (
            "webhook",
            OWNER,
            &[
                ("notification_channel_added", KEY, &[]),
                ("notification_channel_changed", OWNER, &["enabled"]),
            ],
        ),
        // The owner's, a key named new recipients: the key's.
        (
            "email",
            KEY,
            &[
                ("notification_channel_added", OWNER, &[]),
                ("notification_channel_changed", KEY, &["settings.to"]),
            ],
        ),
        // A key's, the owner named new recipients: still the key's.
        (
            "email",
            OWNER,
            &[
                ("notification_channel_added", KEY, &[]),
                ("notification_channel_changed", OWNER, &["settings.to"]),
            ],
        ),
        // The owner's, a key gave a bearer of its own: the key's.
        (
            "webhook",
            KEY,
            &[
                ("notification_channel_added", OWNER, &[]),
                ("notification_channel_changed", KEY, &["secret.secret"]),
            ],
        ),
        // The owner's, a key named another user to send as: the key's.
        (
            "email",
            KEY,
            &[
                ("notification_channel_added", OWNER, &[]),
                ("notification_channel_changed", KEY, &["settings.user"]),
            ],
        ),
    ];
    for (i, (kind, last_writer, changes)) in channels.iter().enumerate() {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO notification_channels (type, name, created_by, updated_by)
             VALUES ($1, $2, $3, $3) RETURNING id",
        )
        .bind(*kind)
        .bind(format!("Channel {i}"))
        .bind(*last_writer)
        .fetch_one(p)
        .await
        .unwrap();
        for (event_kind, actor, changed) in changes.iter() {
            sqlx::query(
                "INSERT INTO events (kind, subject_type, subject_id, actor, body)
                 VALUES ($1, 'notification_channel', $2, $3, $4)",
            )
            .bind(*event_kind)
            .bind(id.to_string())
            .bind(*actor)
            .bind(serde_json::json!({"channel_id": id, "changed": changed}))
            .execute(p)
            .await
            .unwrap();
        }
    }
    singularr::core::db::MIGRATOR.run_to(69, p).await.unwrap();
    let by: Vec<String> =
        sqlx::query_scalar("SELECT destination_by FROM notification_channels ORDER BY id")
            .fetch_all(p)
            .await
            .unwrap();
    assert_eq!(by, [OWNER, KEY, KEY, KEY, KEY, KEY, KEY]);
    db.drop_db().await;
}

/// The integrations answer says whether the library placement worker is configured
/// (`SINGULARR_PLACEMENT_SOCKET`): the one writer of library files, which the import of a
/// Native library needs. Nothing is asked of the worker to say it.
#[tokio::test]
async fn the_integrations_answer_says_whether_the_placement_worker_is_configured() {
    let Some(t) = TestDb::new("placement_fact").await else {
        return;
    };
    for (extra, configured) in [
        (vec![], false),
        (
            vec![(
                "SINGULARR_PLACEMENT_SOCKET",
                "/run/singularr-placement/worker.sock",
            )],
            true,
        ),
    ] {
        let app = routes::router(state_on(&t.pool, Journal::new(), &extra, Recorded::new()));
        let listed = get_ok(&app, "/api/v1/integrations").await;
        assert_eq!(
            listed["placementWorker"],
            serde_json::json!(configured),
            "{listed}"
        );
    }
    t.drop_db().await;
}

/// The integrations answer says what the pages cannot know by themselves: that this version
/// imports no completed download into a Native library (`nativeImport`), with or without the
/// placement worker, and, per type, whether configuring one selects the Connected path
/// (`selectsConnected`): Radarr and Sonarr do; Seerr and every other type do not.
#[tokio::test]
async fn the_integrations_answer_says_what_fills_import_and_which_types_select_the_connected_path()
{
    use serde_json::json;
    let Some(t) = TestDb::new("stack_facts").await else {
        return;
    };
    for extra in [
        vec![],
        vec![(
            "SINGULARR_PLACEMENT_SOCKET",
            "/run/singularr-placement/worker.sock",
        )],
    ] {
        let app = routes::router(state_on(&t.pool, Journal::new(), &extra, Recorded::new()));
        let listed = get_ok(&app, "/api/v1/integrations").await;
        assert_eq!(listed["nativeImport"], json!(false), "{listed}");
        let types = listed["types"].as_array().unwrap();
        assert!(
            types.iter().all(|t| t["selectsConnected"].is_boolean()),
            "{types:?}"
        );
        let selecting: Vec<&str> = types
            .iter()
            .filter(|t| t["selectsConnected"] == json!(true))
            .map(|t| t["type"].as_str().unwrap())
            .collect();
        assert_eq!(selecting, ["radarr", "sonarr"]);
    }
    t.drop_db().await;
}

/// Seerr takes requests and gives publisher ratings; it selects no management path. A Native
/// installation that configures it keeps every title only Native holds through its next Plex
/// pass, stays Native, may pin the path to `native`, and keeps the path the owner's to change.
#[tokio::test]
async fn configuring_seerr_on_a_native_installation_keeps_the_path_and_every_title() {
    use serde_json::json;
    let Some(t) = TestDb::new("native_seerr").await else {
        return;
    };
    const KEY: &str = "general.managementPath";
    let recorded = Recorded::new();
    let at = |path: &str| format!("{PLEX}{path}");
    recorded.answer(Method::Get, &at("/"), 200, &fixture("plex_root.json"));
    recorded.answer(
        Method::Get,
        &at("/library/sections"),
        200,
        &fixture("plex_library_sections.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/1/all?includeGuids=1&type=1"),
        200,
        &fixture("plex_section_movies.json"),
    );
    for key in ["2/all?includeGuids=1&type=2", "5/all?includeGuids=1&type=1"] {
        recorded.answer(
            Method::Get,
            &at(&format!("/library/sections/{key}")),
            200,
            "{\"MediaContainer\": {\"size\": 0}}",
        );
    }
    for (kind, file) in [
        (8, "plex_music_artists.json"),
        (9, "plex_music_albums.json"),
        (10, "plex_music_tracks.json"),
    ] {
        recorded.answer(
            Method::Get,
            &at(&format!(
                "/library/sections/6/all?includeGuids=1&type={kind}"
            )),
            200,
            &fixture(file),
        );
    }
    let server: Arc<dyn singularr::engines::MediaServer> = Arc::new(
        singularr::engines::plex::connect(
            &singularr::core::config::MediaServerConfig {
                id: "plex".to_string(),
                kind: singularr::core::config::MediaServerKind::Plex,
                url: Some(PLEX.to_string()),
                secret: Some("plex-token".to_string()),
                web_url: None,
            },
            outbound(recorded.clone()),
        )
        .unwrap(),
    );
    // One Plex pass, under the settings of a process started with this configuration.
    let pass = |st: AppState| {
        let server = server.clone();
        async move {
            let deps = SyncDeps {
                config: st.config.sync.clone(),
                settings: st.settings.clone(),
                pool: st.pool.clone(),
                journal: st.journal.clone(),
                engines: st.engines.clone(),
                assess: Arc::new(Assessor::new(
                    Arc::new(ActivePolicy::builtin()),
                    "test-build",
                )),
                policy_event: None,
            };
            singularr::lifecycle::server::server_pass(&deps, &server)
                .await
                .unwrap();
        }
    };
    let held = || {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM titles),
                    (SELECT count(*) FROM title_server WHERE native_holding),
                    (SELECT count(*) FROM events WHERE kind = 'title_removed')",
        )
        .fetch_one(&t.pool)
    };
    let plex = [("PLEX_URL", PLEX), ("PLEX_TOKEN", "plex-token")];
    let with_seerr = [
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", "plex-token"),
        ("SEERR_API_KEY", "test-key"),
    ];

    // Native without Seerr: the Plex pass makes the titles only Native holds.
    let native = state_on(&t.pool, Journal::new(), &plex, recorded.clone());
    assert_eq!(native.settings.text(KEY).as_deref(), Some("native"));
    pass(native).await;
    let before = held().await.unwrap();
    assert!(before.0 > 0 && before.1 > 0 && before.2 == 0, "{before:?}");

    // Seerr configured, as the next start reads it: its Plex pass keeps every title.
    let requests = state_on(&t.pool, Journal::new(), &with_seerr, recorded.clone());
    assert!(
        requests
            .config
            .integration("seerr")
            .is_some_and(|i| i.configured())
    );
    pass(requests.clone()).await;
    assert_eq!(held().await.unwrap(), before);

    // The path stays Native, the owner's to change, and a pin to Native starts.
    assert_eq!(requests.config.management_path, "native");
    let app = routes::router(requests.clone());
    let owner = [("x-auth-request-email", "owner@example.com")];
    let (status, _, data) = call(&app, "GET", "/api/v1/settings", &owner, None).await;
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
        (field.value.as_ref(), field.source.as_str(), field.editable),
        (Some(&json!("native")), "default", true)
    );
    let listed = get_ok(&app, "/api/v1/integrations").await;
    let managers = listed["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "managers")
        .unwrap();
    assert_eq!(managers["native"], json!(true), "{listed}");
    let pinned = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SEERR_URL", SEERR),
        ("SEERR_API_KEY", "test-key"),
        ("SINGULARR_MANAGEMENT_PATH", "native"),
    ]));
    assert_eq!(pinned.map(|c| c.management_path).ok(), Some("native"));
    t.drop_db().await;
}

/// An installation pinned to the Connected stack with `SINGULARR_MANAGEMENT_PATH=connected`, with
/// Seerr and neither Radarr nor Sonarr (an earlier version took Seerr for a manager): it starts
/// on the Connected stack, and its configuration check says that the path needs a manager.
#[tokio::test]
async fn a_connected_pin_with_seerr_alone_starts_and_says_the_path_needs_a_manager() {
    use serde_json::json;
    let Some(t) = TestDb::new("connected_seerr").await else {
        return;
    };
    // Radarr and Sonarr are listed without their keys: configured, neither is.
    let state = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("SEERR_API_KEY", "test-key"),
            ("SINGULARR_MANAGEMENT_PATH", "connected"),
        ],
        Recorded::new(),
    );
    assert!(
        state
            .config
            .integration("seerr")
            .is_some_and(|i| i.configured())
    );
    assert_eq!(state.config.management_path, "connected");
    let app = routes::router(state);
    let owner = [("x-auth-request-email", "owner@example.com")];
    let (status, _, data) = call(&app, "GET", "/api/v1/settings", &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    let view: singularr::settings::model::SettingsView = serde_json::from_value(data).unwrap();
    let field = view
        .sections
        .iter()
        .flat_map(|s| &s.groups)
        .flat_map(|g| &g.fields)
        .find(|f| f.key == "general.managementPath")
        .unwrap();
    assert_eq!(
        (field.value.as_ref(), field.source.as_str(), field.editable),
        (Some(&json!("connected")), "environment", false)
    );
    // The managers' roles are the Connected stack's, and nothing fills them.
    let listed = get_ok(&app, "/api/v1/integrations").await;
    let managers = listed["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "managers")
        .unwrap();
    assert_eq!(managers["native"], json!(false), "{listed}");
    let selecting: Vec<&str> = listed["types"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| k["selectsConnected"] == json!(true))
        .filter_map(|k| k["type"].as_str())
        .collect();
    assert!(
        listed["integrations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| selecting.contains(&i["type"].as_str().unwrap_or("")))
            .all(|i| i["configured"] == json!(false)),
        "{listed}"
    );
    // The configuration check, in Settings and in the doctor, says what the path lacks.
    let system = get_ok(&app, "/api/v1/system").await;
    let check = system["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "configuration")
        .unwrap();
    const NEED: &str = "SINGULARR_MANAGEMENT_PATH is connected, but neither Radarr nor Sonarr is \
                        configured: the Connected stack needs one for the catalog, search and import";
    assert_eq!(check["state"], json!("warn"), "{check}");
    assert!(check["detail"].as_str().unwrap().contains(NEED), "{check}");
    t.drop_db().await;
}

#[tokio::test]
async fn owner_backup_history_keeps_successes_separate_from_attempts() {
    let Some(t) = TestDb::new("settings_backup_history").await else {
        return;
    };
    let state = state_on(&t.pool, Journal::new(), &[], Recorded::new());
    let (key, _) = granted(&state, "History reader", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(state);
    let url = "/api/v1/system";
    let empty = get_ok(&app, url).await;
    assert!(empty["backupHistory"].is_object());
    assert!(empty["backupHistory"]["madeAt"].is_null());
    assert!(empty["backupHistory"]["verifiedAt"].is_null());
    sqlx::raw_sql(
        "INSERT INTO backups (started_at, finished_at, folder, bytes, dump_sha256, manifest, result)
         VALUES ('2026-01-01', '2026-01-01 01:00Z', 'private-old', 64, repeat('a',64), '{}', 'made'),
                ('2026-01-02', '2026-01-02 01:00Z', 'private-new', 64, repeat('b',64), '{}', 'made');
         INSERT INTO backups (started_at, finished_at, folder, error, result)
         VALUES ('2026-01-03', '2026-01-03 01:00Z', 'private-path', 'private-error', 'failed');
         INSERT INTO restore_checks (started_at, finished_at, folder, dump_sha256, result, reason, seal_verified)
         VALUES ('2026-01-01', '2026-01-01 04:00Z', 'private-moved', repeat('a',64), 'verified', NULL, true),
                ('2026-01-03', '2026-01-03 04:00Z', 'private-new', repeat('b',64), 'failed', 'private-reason', false);",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let history = &get_ok(&app, url).await["backupHistory"];
    assert_eq!(history["madeAt"], "2026-01-02T01:00:00Z");
    assert_eq!(history["verifiedAt"], "2026-01-01T04:00:00Z");
    assert_eq!(history["verifiedBackupAt"], "2026-01-01T01:00:00Z");
    assert_eq!(history["latestVerified"], false);
    assert_eq!(history["failedAt"], "2026-01-03T01:00:00Z");
    assert_eq!(history["checkFailedAt"], "2026-01-03T04:00:00Z");
    assert!(!history.to_string().contains("private-"));
    assert!(!history.to_string().contains(&"a".repeat(64)));
    let (status, _, system) = call(&app, "GET", url, &[("authorization", &key)], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(system.get("backupHistory").is_none());
    sqlx::query(
        "INSERT INTO restore_checks (started_at, finished_at, folder, dump_sha256, result, seal_verified)
         VALUES ('2026-01-04', '2026-01-04 04:00Z', 'private-new', repeat('b',64), 'verified', true)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let history = &get_ok(&app, url).await["backupHistory"];
    assert_eq!(history["latestVerified"], true);
    assert_eq!(history["verifiedBackupAt"], history["madeAt"]);
    assert!(history["checkFailedAt"].is_null());
    assert!(history["failedAt"].is_string());
    // A check on a dump copied from a different host is still a success.
    sqlx::query(
        "INSERT INTO restore_checks (started_at, finished_at, folder, dump_sha256, result, seal_verified)
         VALUES ('2026-01-05', '2026-01-05 04:00Z', 'private-new', repeat('c',64), 'verified', true)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let history = &get_ok(&app, url).await["backupHistory"];
    assert_eq!(history["verifiedAt"], "2026-01-05T04:00:00Z");
    assert!(history["verifiedBackupAt"].is_null());
    assert_eq!(history["latestVerified"], true);
    // A later failure on the local dump supersedes its earlier success.
    // Another host's success cannot clear that failure.
    sqlx::query(
        "INSERT INTO restore_checks (started_at, finished_at, folder, dump_sha256, result, reason, seal_verified)
         VALUES ('2026-01-06', '2026-01-06 04:00Z', 'private-moved', repeat('b',64), 'failed', 'private-reason', true)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let history = &get_ok(&app, url).await["backupHistory"];
    assert_eq!(history["latestVerified"], false);
    assert_eq!(history["checkFailedAt"], "2026-01-06T04:00:00Z");
    assert_eq!(history["latestCheckFailedAt"], history["checkFailedAt"]);
    assert_eq!(history["verifiedAt"], "2026-01-05T04:00:00Z");
    sqlx::query(
        "INSERT INTO restore_checks (started_at, finished_at, folder, dump_sha256, result, seal_verified)
         VALUES ('2026-01-07', '2026-01-07 04:00Z', 'private-new', repeat('c',64), 'verified', true)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let history = &get_ok(&app, url).await["backupHistory"];
    assert_eq!(history["latestVerified"], false);
    assert_eq!(history["latestCheckFailedAt"], "2026-01-06T04:00:00Z");
    assert_eq!(history["verifiedAt"], "2026-01-07T04:00:00Z");
    assert!(history["checkFailedAt"].is_null());
    assert!(history["verifiedBackupAt"].is_null());
    // Equal finish times use the last check ID, even after moving a dump.
    sqlx::query(
        "INSERT INTO restore_checks (started_at, finished_at, folder, dump_sha256, result, seal_verified)
         VALUES ('2026-01-06', '2026-01-06 04:00Z', 'private-copy', repeat('b',64), 'verified', true)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let history = &get_ok(&app, url).await["backupHistory"];
    assert_eq!(history["latestVerified"], true);
    assert!(history["latestCheckFailedAt"].is_null());
    assert_eq!(history["verifiedAt"], "2026-01-07T04:00:00Z");
    assert!(!history.to_string().contains("private-"));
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

#[tokio::test]
async fn connected_setup_reads_each_catalog_without_granting_or_writing() {
    let Some(t) = TestDb::new("connected_setup").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    record_radarr(
        &recorded,
        RADARR4K,
        &fixture("radarr_movie_upgraded.json"),
        &fixture("radarr_moviefile_upgraded.json"),
    );
    record_sonarr(&recorded, &fixture("sonarr_episodefile.json"));
    let instance = format!(
        r#"[[integration]]
        id = "radarr-4k"
        type = "radarr"
        url = "{RADARR4K}""#
    );
    let out = outbound(recorded.clone());
    let key = "disposable-secret";
    let journal = Journal::new();
    let path = "/api/v1/setup/managers";
    for (movie, series, second) in [
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let mut vars = Vec::new();
        if movie {
            vars.push(("RADARR_API_KEY", key));
        }
        if series {
            vars.push(("SONARR_API_KEY", key));
        }
        if second {
            vars.push(("RADARR_4K_API_KEY", key));
        }
        let st = state_with_instance(
            &t.pool,
            journal.clone(),
            &vars,
            &out,
            second.then_some(instance.as_str()),
        );
        let app = routes::router(st.clone());
        let sync = deps(
            &t.pool,
            &journal,
            st.engines.clone(),
            &Arc::new(ActivePolicy::builtin()),
        );
        let before = get_ok(&app, path).await;
        assert_eq!(before.as_array().unwrap().len(), vars.len());
        for engine in &st.engines.arrs {
            let id = &engine.engine().id;
            if !second || id == "radarr-4k" {
                let row = before
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["manager"] == *id)
                    .unwrap();
                assert!(row["lastTitlesAt"].is_null());
            }
            titles_pass(&sync, engine, true).await.unwrap();
            let (_, again) = titles_pass(&sync, engine, true).await.unwrap();
            assert_eq!((again.titles_added, again.copies_added), (0, 0));
            sqlx::query(
                "INSERT INTO integration_health (integration, pass, ok, last_ok_at)
                         VALUES ($1,'titles',true,now()) ON CONFLICT (integration,pass)
                         DO UPDATE SET ok=true,last_ok_at=now()",
            )
            .bind(id)
            .execute(&t.pool)
            .await
            .unwrap();
        }
        let answer = get_ok(&app, path).await;
        assert!(!answer.to_string().contains(key));
        for row in answer.as_array().unwrap() {
            let n = match row["manager"].as_str().unwrap() {
                "radarr" => 3,
                "radarr-4k" | "sonarr" => 2,
                _ => panic!("unknown manager"),
            };
            assert_eq!(row["titles"], n, "{row}");
            assert!(row["lastTitlesAt"].is_string());
            let profiles = row["profiles"].as_array().unwrap();
            assert!(!profiles.is_empty(), "{row}");
            let mappings = row["mappings"].as_object().unwrap();
            assert_eq!(mappings.len(), profiles.len());
            let policy = st.policy.current();
            for profile in profiles {
                let name = profile.as_str().unwrap();
                let assigned = policy
                    .policy
                    .lane_for_arr(row["manager"].as_str().unwrap(), name)
                    .map(|lane| lane.label.as_str());
                assert_eq!(mappings[name].as_str(), assigned);
            }
        }
        if second {
            sqlx::query("UPDATE integration_health SET ok=false WHERE integration='radarr-4k'")
                .execute(&t.pool)
                .await
                .unwrap();
            let after = get_ok(&app, path).await;
            assert_eq!(after[0]["ok"], true);
            assert_eq!(after[1]["ok"], false);
            assert_eq!(after[1]["lastTitlesAt"], answer[1]["lastTitlesAt"]);
            sqlx::query("INSERT INTO job_schedules(key,kind,integration,queue,every_secs,floor_secs,next_run_at,last_run_at,last_error,failures)
                VALUES ('radarr:titles','manager.titles','radarr','sync',60,60,now(),now(),'private detail',1)")
                .execute(&t.pool).await.unwrap();
            let failure = get_ok(&app, path).await;
            assert_eq!(failure[0]["ok"], false);
            assert_eq!(failure[0]["lastTitlesAt"], answer[0]["lastTitlesAt"]);
            assert_ne!(failure[0]["attemptedAt"], answer[0]["attemptedAt"]);
            assert!(!failure.to_string().contains("private detail"));
            let ws = get_ok(&app, "/api/v1/workspace").await;
            let worker = singularr::api::pages::spawn_movie_browse(st.clone());
            for row in answer.as_array().unwrap() {
                let id = row["library"].as_str().unwrap();
                assert!(
                    ws["libraries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|l| l["id"] == id && l["manager"] == row["manager"]),
                    "{id}"
                );
                let kind = row["kind"].as_str().unwrap();
                let route = format!("/api/v1/library/{kind}s/browse?library={id}");
                let page = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                    loop {
                        let page = get_ok(&app, &route).await;
                        if page["ready"] == true {
                            break page;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(75)).await;
                    }
                })
                .await
                .unwrap();
                assert_eq!(page["libraryTotal"], row["titles"], "{id}");
            }
            worker.abort();
            let _ = worker.await;
            let (token, _) = granted(&st, "catalog", vec![Grant::whole(Area::Library)]).await;
            let auth = [("authorization", token.as_str())];
            assert_eq!(
                call(&app, "GET", path, &auth, None).await.0,
                StatusCode::FORBIDDEN
            );
            let (_, _, data) = call(&app, "GET", "/api/v1/libraries", &auth, None).await;
            for lib in data["libraries"].as_array().unwrap() {
                assert_eq!(lib["roots"], serde_json::json!([]));
                assert_eq!(lib["locations"], serde_json::json!([]));
            }
        }
    }
    assert!(
        recorded
            .calls_sent()
            .iter()
            .all(|r| r.method == Method::Get)
    );
    for table in ["acts", "downloads"] {
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(&t.pool)
                .await
                .unwrap();
        assert_eq!(n, 0);
    }
    t.drop_db().await;
}
