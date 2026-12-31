//! Route rehearsal uses the same disposable clients, recorded passes and imports
//! as the command tests. No rehearsal below may itself ask a service to do work.
use super::{
    Area, Grant, Journal, QBIT, Recorded, StatusCode, TDARR, TestDb, call, get_ok, granted,
    native_auto_search, native_import, outbound, routes, state_on, state_with_instance,
};
use singularr::core::outbound::Access;

const PATH: &str = "/api/v1/libraries/films/routes?revision=1";
const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];

async fn insert(pool: &sqlx::PgPool) {
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('films','films',$1)",
    )
    .bind(native_auto_search::native(
        "movie",
        "Films",
        "movies-hd",
        "movies",
    ))
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn protocol_selection_does_not_fall_back_to_a_different_client() {
    let Some(t) = TestDb::new("route_protocols").await else {
        return;
    };
    insert(&t.pool).await;
    let recorded = Recorded::new();
    let journal = Journal::new();
    let env = [("CLIENT_PASSWORD", "client-fixture")];
    let config = r#"
        [[integration]]
        id = "reader"
        type = "transmission"
        url = "http://reader.example:9091"
        [[integration]]
        id = "first"
        type = "qbittorrent"
        url = "http://one.example:8080"
        user = "test"
        secret = "CLIENT_PASSWORD"
        [[integration]]
        id = "second"
        type = "qbittorrent"
        url = "http://two.example:8080"
        user = "test"
        secret = "CLIENT_PASSWORD"
    "#;
    let state = state_with_instance(
        &t.pool,
        journal.clone(),
        &env,
        &outbound(recorded.clone()),
        Some(config),
    );
    state
        .engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "second",
            Access::Act,
        )
        .await
        .unwrap();
    let (read_key, _) = granted(
        &state,
        "Route reader",
        vec![
            Grant::only(Area::Library, &[]),
            Grant::only(Area::Settings, &[]),
            Grant::only(Area::Acquire, &[]),
        ],
    )
    .await;
    let (limited, _) = granted(
        &state,
        "Library only",
        vec![Grant::only(Area::Library, &[])],
    )
    .await;
    let app = routes::router(state.clone());
    sqlx::query(
        "INSERT INTO engine_state(engine,kind,ok,last_sync_at,last_ok_at) VALUES
         ('first','qbittorrent',false,now(),NULL),('second','qbittorrent',true,now(),now())",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let report = get_ok(&app, PATH).await;
    assert_eq!(
        report["library"]["submission"]["torrent"]["reason"],
        "submissionAllowed"
    );
    let clients = report["native"]["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 3);
    let client = |id: &str| {
        clients
            .iter()
            .find(|row| row["client"]["service"] == id)
            .unwrap()
    };
    // Of the clients that add, the first the owner allows to is the one.
    assert_eq!(client("reader")["adds"], true);
    assert_eq!(client("reader")["selected"], false);
    assert_eq!(client("first")["selected"], false);
    assert_eq!(client("second")["selected"], true);
    assert_eq!(client("second")["serviceGranted"], true);
    assert_eq!(client("second")["client"]["state"], "observed");
    assert!(!report.to_string().contains("client-fixture"));
    state
        .engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "first",
            Access::Act,
        )
        .await
        .unwrap();
    // The first is allowed too now, and is the one although it does not answer: no release goes to
    // another client because one is down.
    let report = get_ok(&app, PATH).await;
    let clients = report["native"]["clients"].as_array().unwrap();
    let chosen: Vec<&serde_json::Value> = clients
        .iter()
        .filter(|row| row["selected"] == true)
        .collect();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0]["client"]["service"], "first");
    assert_eq!(chosen[0]["client"]["state"], "unavailable");
    let (_, _, key) = call(&app, "GET", PATH, &[("authorization", &read_key)], None).await;
    assert_eq!(
        key["library"]["submission"]["torrent"]["state"],
        "restricted"
    );
    assert!(key["native"].get("category").is_none());
    assert_eq!(key["native"]["categorySet"], true);
    let definition = "/api/v1/libraries/films";
    assert_eq!(
        get_ok(&app, definition).await["definition"]["downloadCategory"],
        "movies"
    );
    for reader in [&read_key, &limited] {
        for path in [definition, "/api/v1/libraries/films?revision=1"] {
            let (status, _, data) =
                call(&app, "GET", path, &[("authorization", reader)], None).await;
            assert_eq!(status, StatusCode::OK);
            assert!(data["definition"].get("downloadCategory").is_none());
        }
    }
    assert_eq!(
        call(&app, "GET", PATH, &[("authorization", &limited)], None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("{PATH}&processing=true"),
            &[("authorization", &read_key)],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("{PATH}&importId=1"),
            &[("authorization", &read_key)],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "GET",
            &PATH.replace("revision=1", "revision=9"),
            OWNER,
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    state
        .engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "first",
            Access::Read,
        )
        .await
        .unwrap();
    state
        .engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "second",
            Access::Read,
        )
        .await
        .unwrap();
    let revoked = get_ok(&app, PATH).await;
    assert_eq!(
        revoked["library"]["submission"]["torrent"]["reason"],
        "clientReadOnly"
    );
    sqlx::query("UPDATE defined_libraries SET revision=2, definition=$1 WHERE id='films'")
        .bind(serde_json::json!({"kind":"movie","choices":{"mode":"connected","manager":"radarr","displayName":"Managed","visible":true},"destinations":[]}))
        .execute(&t.pool).await.unwrap();
    let connected = get_ok(&app, &PATH.replace("revision=1", "revision=2")).await;
    assert!(connected["native"].is_null());
    assert_eq!(connected["library"]["mode"], "connected");
    assert_ne!(
        connected["library"]["submission"]["torrent"]["state"],
        "ready"
    );
    assert!(recorded.calls_sent().is_empty());
    t.drop_db().await;
}

#[tokio::test]
async fn client_and_category_requirements_are_independent_of_catalog_access() {
    let Some(t) = TestDb::new("route_matrix").await else {
        return;
    };
    insert(&t.pool).await;
    let r = Recorded::new();
    for (client, vars, torrent, usenet) in [
        ("", vec![], "clientMissing", "clientMissing"),
        (
            "qbittorrent",
            vec![("QBIT_URL", QBIT), ("QBIT_PASS", "pass")],
            "submissionAllowed",
            "clientMissing",
        ),
        (
            "sabnzbd",
            vec![
                ("SABNZBD_URL", "http://news.example:8080"),
                ("SABNZBD_API_KEY", "key"),
            ],
            "clientMissing",
            "submissionAllowed",
        ),
    ] {
        let journal = Journal::new();
        let state = state_on(&t.pool, journal.clone(), &vars, r.clone());
        if !client.is_empty() {
            state
                .engines
                .access
                .set(
                    &t.pool,
                    &journal,
                    "user:owner@example.com",
                    client,
                    Access::Act,
                )
                .await
                .unwrap();
        }
        let report = get_ok(&routes::router(state), PATH).await;
        let submission = &report["library"]["submission"];
        assert_eq!(submission["torrent"]["reason"], torrent);
        assert_eq!(submission["usenet"]["reason"], usenet);
        assert_eq!(report["library"]["playback"]["state"], "unknown");
    }
    let out = outbound(r.clone());
    let queue = state_with_instance(
        &t.pool,
        Journal::new(),
        &[],
        &out,
        Some("[[integration]]\nid='reader'\ntype='transmission'\nurl='http://queue.example:9091'"),
    );
    let report = get_ok(&routes::router(queue), PATH).await;
    assert_eq!(
        report["library"]["submission"]["torrent"]["reason"],
        "clientReadOnly"
    );
    assert!(r.calls_sent().is_empty());
    t.drop_db().await;
    let Some(fx) = native_auto_search::setup("missing_category").await else {
        return;
    };
    let n = fx.recorded.calls_sent().len();
    sqlx::query("UPDATE defined_libraries SET definition=definition-'downloadCategory',revision=revision+1 WHERE id='films'").execute(&fx.t.pool).await.unwrap();
    let report = get_ok(&fx.app, &PATH.replace("revision=1", "revision=2")).await;
    assert_eq!(
        report["library"]["submission"]["usenet"]["reason"],
        "categoryRequired"
    );
    assert_eq!(report["library"]["submission"]["torrent"]["state"], "ready");
    assert_eq!(fx.recorded.calls_sent().len(), n);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_recorded_delivery_has_separate_client_worker_and_server_evidence() {
    let Some(fx) = native_import::fixture_with(
        "route_import",
        &[
            ("TDARR_URL", TDARR),
            ("QBIT_URL", QBIT),
            ("QBIT_PASS", "fixture"),
        ],
    )
    .await
    else {
        return;
    };
    native_import::feature_download(&fx, "films", "ROUTE1").await;
    native_import::settle(&fx.deps).await;
    let (row, _) = native_import::only(fx.pool()).await;
    let app = routes::router(fx.st.clone());
    let path = format!("{PATH}&importId={}&processing=true", row.id);
    let before = fx.recorded.calls_sent().len();
    let report = get_ok(&app, &path).await;
    let job = &report["delivery"];
    assert_eq!(job["mappedToWorkspace"], true);
    assert_eq!(job["cachedListing"], true);
    assert!(job["observation"]["listed"].is_null());
    assert!(job["claimedByManager"].is_null());
    assert!(job["observation"]["block"].is_string());
    sqlx::query(
        "INSERT INTO engine_state(engine,kind,last_sync_at,ok) VALUES($1,'qbittorrent',now(),false)
        ON CONFLICT (engine) DO UPDATE SET ok=false,last_sync_at=now()",
    )
    .bind(&row.client)
    .execute(fx.pool())
    .await
    .unwrap();
    let unavailable = get_ok(&app, &path).await;
    assert_eq!(
        unavailable["delivery"]["observation"]["block"],
        "client_unavailable"
    );
    assert!(unavailable["delivery"]["observation"]["lastPassAt"].is_string());
    sqlx::query("UPDATE engine_state SET ok=true,last_ok_at=now()-interval '1 week',last_sync_at=now()-interval '1 week' WHERE engine=$1")
        .bind(&row.client).execute(fx.pool()).await.unwrap();
    let aged = get_ok(&app, &path).await;
    assert_eq!(aged["delivery"]["observation"]["block"], "listing_stale");
    assert_eq!(job["recordedWait"], "no_placement_worker");
    assert_eq!(report["native"]["workerConfigured"], false);
    assert_eq!(report["native"]["destinations"][0]["mountMatches"], true);
    assert!(job["files"][0]["serverVerifiedAt"].is_null());
    assert!(job["files"][0]["placementVerifiedAt"].is_null());
    assert!(report["native"]["workspaceDownloads"].is_null());
    assert_eq!(report["processing"][0]["processor"]["service"], "tdarr");
    assert!(report["processing"][0]["queueReadAt"].is_null());
    sqlx::query("INSERT INTO engine_state(engine,kind,ok,last_sync_at,last_ok_at,counts)
         VALUES ('tdarr','tdarr',true,now(),now(),jsonb_build_object('nodes',0,'nodes_observed_at',now()))
         ON CONFLICT (engine) DO UPDATE SET ok=true,last_sync_at=now(),last_ok_at=now(),counts=excluded.counts")
        .execute(fx.pool()).await.unwrap();
    let observed = get_ok(&app, &path).await;
    let worker = &observed["processing"][0];
    assert_eq!(worker["processor"]["state"], "observed");
    assert_eq!(worker["nodes"], 0);
    assert!(worker["nodesAt"].is_string());
    assert!(worker["outputObservedAt"].is_null());
    sqlx::query("UPDATE engine_state SET last_ok_at=now()-interval '7 days',last_sync_at=now()-interval '7 days' WHERE engine='tdarr'").execute(fx.pool()).await.unwrap();
    let stale = get_ok(&app, &path).await;
    assert_eq!(stale["processing"][0]["processor"]["state"], "stale");
    assert_eq!(stale["native"]["workerConfigured"], false);
    assert!(!report.to_string().contains(&fx.dir.0.display().to_string()));
    for (sql, reason) in [
        (
            "UPDATE downloads SET category='other' WHERE hash='ROUTE1'",
            "category_changed",
        ),
        (
            "UPDATE downloads SET owner='radarr',owner_source='queue' WHERE hash='ROUTE1'",
            "claimed",
        ),
        (
            "UPDATE downloads SET category=NULL,owner=NULL,owner_source=NULL,content_path='/different/media' WHERE hash='ROUTE1'",
            "download_moved",
        ),
    ] {
        sqlx::query(sql).execute(fx.pool()).await.unwrap();
        let changed = get_ok(&app, &path).await;
        assert_eq!(changed["delivery"]["routeBlock"], reason);
    }
    assert_eq!(fx.recorded.calls_sent().len(), before);
    let changed = routes::router(state_on(
        fx.pool(),
        Journal::new(),
        &[("SINGULARR_NATIVE_MOVIE_ROOT", "/changed")],
        Recorded::new(),
    ));
    let report = get_ok(&changed, PATH).await;
    assert_eq!(
        get_ok(&changed, &path).await["delivery"]["observation"]["block"],
        "client_missing"
    );
    assert_eq!(report["native"]["destinations"][0]["mountMatches"], false);
    sqlx::query("UPDATE defined_libraries SET revision=revision+1 WHERE id='films'")
        .execute(fx.pool())
        .await
        .unwrap();
    assert_eq!(
        call(
            &app,
            "GET",
            &path.replace("revision=1", "revision=2"),
            OWNER,
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_library_key_cannot_seed_owner_observations_and_a_feed_may_overlap_a_service() {
    let Some(t) = TestDb::new("route_authority").await else {
        return;
    };
    insert(&t.pool).await;
    let state = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_NATIVE_DOWNLOAD_ROOT", "/missing/fixture"),
            ("QBIT_URL", QBIT),
            ("QBIT_PASS", "fixture"),
        ],
        Recorded::new(),
    );
    let (key, _) = granted(&state, "Library", vec![Grant::only(Area::Library, &[])]).await;
    let app = routes::router(state);
    sqlx::query(
        "INSERT INTO native_indexers(name,protocol,endpoint) VALUES ('Conflicting','torznab',$1)",
    )
    .bind(format!("{QBIT}/api"))
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO native_indexers(name,protocol,endpoint)
        SELECT 'Fixture '||i,'torznab','https://test-'||i||'.example/api' FROM generate_series(1,25) i")
        .execute(&t.pool).await.unwrap();
    let initial = get_ok(&app, PATH).await;
    assert!(initial["native"]["workspaceDownloads"].is_null());
    let rows = initial["native"]["sources"].as_array().unwrap();
    assert_eq!(rows.len(), 26);
    assert_eq!(
        rows.iter()
            .filter(
                |r| r["liveBlock"] == "Connection settings unavailable" && r["liveSearch"] == false
            )
            .count(),
        1
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r["liveSearch"].is_null() && r["searchJobLimit"] == 24)
            .count(),
        25
    );
    let preflight = "/api/v1/storage/preflight";
    let (status, _, _) = call(&app, "GET", preflight, &[("authorization", &key)], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(get_ok(&app, PATH).await["native"]["workspaceDownloads"].is_null());
    get_ok(&app, preflight).await;
    let seen = get_ok(&app, PATH).await;
    assert!(seen["native"]["workspaceDownloads"]["observedAt"].is_string());
    assert!(!seen.to_string().contains("/missing/fixture"));
    t.drop_db().await;
}

#[tokio::test]
async fn request_targets_explain_missing_proof_without_using_a_live_service() {
    let Some(t) = TestDb::new("request_targets").await else {
        return;
    };
    insert(&t.pool).await;
    let recorded = Recorded::new();
    let state = state_on(&t.pool, Journal::new(), &[], recorded.clone());
    let (key, _) = granted(
        &state,
        "Library reader",
        vec![Grant::whole(Area::Acquire), Grant::whole(Area::Library)],
    )
    .await;
    let app = routes::router(state);
    let path = "/api/v1/requests/targets";
    assert_eq!(
        call(&app, "GET", path, &[], None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _, problem) = call(&app, "GET", path, &[("authorization", &key)], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("no `requests` grant")
    );
    let targets = get_ok(&app, path).await;
    assert_eq!(targets.as_array().unwrap().len(), 1);
    let target = &targets[0];
    assert_eq!(target["library"], "films");
    assert_eq!(target["revision"], 1);
    assert_eq!(target["kind"], "movie");
    assert_eq!(target["quality"], "hd", "{target}");
    assert_eq!(target["ready"], false);
    let path = "/api/v1/requests/targets/bindings";
    let start = get_ok(&app, path).await;
    assert_eq!(start.as_array().unwrap().len(), 4);
    let payload = serde_json::json!({"kind":"movie","quality":"hd","revision":1,"confirm":true,
        "selection":{"library":"films","revision":1,"profileHash":target["profileHash"]}})
    .to_string();
    for method in ["GET", "PUT"] {
        assert_eq!(
            call(
                &app,
                method,
                path,
                &[("authorization", &key)],
                (method == "PUT").then_some(payload.as_str())
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        call(&app, "PUT", path, OWNER, Some(&payload)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(get_ok(&app, path).await, start);
    let problems = target["problems"].as_array().unwrap();
    for code in ["indexer", "downloadsFolder", "placement", "destination"] {
        assert!(
            problems
                .iter()
                .any(|p| p["code"] == code && p["next"].is_string()),
            "{code} {target}"
        );
    }
    // A library without a media server takes requests like any other.
    assert!(
        problems.iter().all(|p| p["code"] != "plexSection"),
        "{target}"
    );
    assert!(recorded.calls_sent().is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM request_intents")
            .fetch_one(&t.pool)
            .await
            .unwrap(),
        0
    );
    t.drop_db().await;
}
