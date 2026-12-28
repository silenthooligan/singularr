//! A local status server records methods and paths, never credentials.
use super::{
    Area, Grant, Journal, Recorded, StatusCode, TestDb, call, get_ok, granted, outbound, routes,
    state_with_instance,
};
use axum::response::IntoResponse;
use serde_json::json;
use singularr::engines::manager_connection::apply;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn owner_can_rotate_only_a_provisioned_key_on_its_exact_manager() {
    let Some(t) = TestDb::new("manager_keys").await else {
        return;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let capture = log.clone();
    let mock=axum::Router::new().fallback(move |req:axum::extract::Request|{
        let calls=capture.clone();
        async move {
            let path=req.uri().path();
            calls.lock().unwrap().push((req.method().clone(),path.to_string()));
            let key=req.headers().get("x-api-key").and_then(|v|v.to_str().ok());
            match key {
                Some("redirect-key") => axum::response::Redirect::temporary("/wrong-server").into_response(),
                Some("invalid-key") => (StatusCode::UNAUTHORIZED,"invalid-key").into_response(),
                Some("wrong-type") => axum::Json(json!({"appName":"Sonarr"})).into_response(),
                Some("primary-key"|"rotated-key") => axum::Json(json!({"appName": if path.starts_with("/tv/"){"Sonarr"}else{"Radarr"},"version":"4"})).into_response(),
                _=>StatusCode::FORBIDDEN.into_response(),
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let instance = format!(
        r#"
        [[integration]]
        id = "radarr"
        type = "radarr"
        url = "{base}/film"
        workspace_key = true
        access = "read"
        [[integration]]
        id = "radarr-4k"
        type = "radarr"
        url = "{base}/ultra"
        workspace_key = true
        access = "read"
        [[integration]]
        id = "sonarr"
        name = "Shows"
        type = "sonarr"
        url = "{base}/tv"
        workspace_key = true
        access = "read"
    "#
    );
    let st = state_with_instance(
        &t.pool,
        Journal::new(),
        &[("SINGULARR_DATA_DIR", dir.to_str().unwrap())],
        &outbound(Recorded::new()),
        Some(&instance),
    );
    let (token, _) = granted(&st, "Library only", vec![Grant::whole(Area::Library)]).await;
    let restricted = [("authorization", token.as_str())];
    let owner = [("x-auth-request-email", "owner@example.com")];
    let app = routes::router(st.clone());
    let route = "/api/v1/manager-connections/radarr-4k";
    for method in ["GET", "PUT"] {
        assert_eq!(
            call(&app, method, route, &restricted, None).await.0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(get_ok(&app, route).await["revision"], 0);
    let payload = |rev, key: &str, name: &str| {
        json!({"revision":rev,"kind":"radarr","address":format!("{base}/ultra"),"name":name,"apiKey":key}).to_string()
    };
    let save = async |body: String| call(&app, "PUT", route, &owner, Some(&body)).await;
    let first = save(payload(0, "primary-key", "Ultra")).await;
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(first.2["pendingRestart"], true);
    assert!(!first.1.contains("primary-key"));
    let reads = log.lock().unwrap().len();
    assert_eq!(
        save(payload(0, "rotated-key", "Ultra")).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        save(payload(1, "rotated-key", "shows")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        save(payload(1, "rotated-key", "Ultra").replace("/ultra", "/film"))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(log.lock().unwrap().len(), reads);
    for key in ["invalid-key", "redirect-key", "wrong-type"] {
        let r = save(payload(1, key, "Ultra")).await;
        assert_eq!(r.0, StatusCode::BAD_GATEWAY);
        assert!(!r.1.contains(key));
        assert_eq!(get_ok(&app, route).await["revision"], 1);
    }
    assert_eq!(st.config.management_path, "native");
    let mut pinned = state_with_instance(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_DATA_DIR", dir.to_str().unwrap()),
            ("SINGULARR_MANAGEMENT_PATH", "connected"),
        ],
        &outbound(Recorded::new()),
        Some(&instance),
    )
    .config
    .clone();
    pinned.warnings.push("Unrelated warning".into());
    let before = pinned.warnings.join("\n");
    assert!(before.contains("neither Radarr nor Sonarr"));
    assert!(before.contains("Integration radarr-4k (radarr) not configured"));
    let restored = apply(&t.pool, pinned).await.unwrap();
    let diagnostics = restored.warnings.join("\n");
    assert!(diagnostics.contains("Unrelated warning"));
    assert!(diagnostics.contains("Integration radarr (radarr) not configured"));
    assert!(!diagnostics.contains("Integration radarr-4k"));
    assert!(!diagnostics.contains("neither Radarr nor Sonarr"));
    assert!(!restored.to_string().contains("primary-key"));
    assert!(restored.integration("radarr-4k").unwrap().secret.as_deref() == Some("primary-key"));
    assert!(!restored.integration("radarr").unwrap().configured());
    let mut changed = st.config.clone();
    changed
        .integrations
        .iter_mut()
        .find(|i| i.id == "radarr-4k")
        .unwrap()
        .url = Some(format!("{base}/wrong"));
    let mismatch = apply(&t.pool, changed).await.unwrap();
    assert!(!mismatch.integration("radarr-4k").unwrap().configured());
    let r = save(payload(1, "rotated-key", "Ultra HD")).await;
    assert_eq!(r.0, StatusCode::OK);
    assert!(!r.1.contains("rotated-key"));
    assert_eq!(r.2["revision"], 2);
    // A first save for a second manager must never create a replacement
    // installation key while a credential from the old installation exists.
    let lost = dir.join("connection.key");
    let held = dir.join("held");
    std::fs::rename(&lost, &held).unwrap();
    let second = json!({"kind":"radarr","address":format!("{base}/film"),"revision":0,"apiKey":"primary-key","name":"Movies"});
    assert!(
        !call(
            &app,
            "PUT",
            "/api/v1/manager-connections/radarr",
            &owner,
            Some(&second.to_string())
        )
        .await
        .0
        .is_success()
    );
    assert!(!lost.exists());
    let unavailable = get_ok(&app, route).await;
    assert_eq!(unavailable["keyUnavailable"], true);
    assert_eq!(unavailable["pendingRestart"], false);
    std::fs::rename(&held, &lost).unwrap();
    assert_eq!(
        get_ok(&app, "/api/v1/manager-connections/radarr").await["revision"],
        0
    );
    for (id, path) in [("radarr", "film"), ("sonarr", "tv")] {
        let uri = format!("/api/v1/manager-connections/{id}");
        let mut body = json!({"kind":id,"address":format!("{base}/{path}"),"revision":0,"apiKey":"primary-key","name":"Movies"});
        if id == "sonarr" {
            assert_eq!(
                call(&app, "PUT", &uri, &owner, Some(&body.to_string()))
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
            body.as_object_mut().unwrap().remove("name");
        }
        assert_eq!(
            call(&app, "PUT", &uri, &owner, Some(&body.to_string()))
                .await
                .0,
            StatusCode::OK
        );
    }
    let active = apply(&t.pool, st.config.clone()).await.unwrap();
    assert_eq!(active.management_path, "connected");
    assert_eq!(active.integration("radarr-4k").unwrap().name, "Ultra HD");
    assert_eq!(active.integration("sonarr").unwrap().name, "Shows");
    assert!(active.arrs.iter().all(|a| a.library == a.id
        && a.api_key.as_deref()
            == Some(if a.id == "radarr-4k" {
                "rotated-key"
            } else {
                "primary-key"
            })));
    assert!(
        active
            .arrs
            .iter()
            .all(|a| st.engines.access.of(&a.id).acting.is_empty())
    );
    assert!(log.lock().unwrap().iter().all(|(m, p)| {
        m == axum::http::Method::GET
            && ["/film", "/ultra", "/tv"]
                .iter()
                .any(|prefix| p == &format!("{prefix}/api/v3/system/status"))
    }));
    assert_eq!(log.lock().unwrap().len(), 8);
    let leaked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM events e WHERE e::text LIKE '%primary-key%' OR e::text LIKE '%rotated-key%')").fetch_one(&t.pool).await.unwrap();
    assert!(!leaked);
    let mut db = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(concat!(
        include_str!("../../rollback/0130_library_file_changes.sql"),
        include_str!("../../rollback/0129_library_replacements.sql"),
        include_str!("../../rollback/0128_scheduled_search.sql"),
        include_str!("../../rollback/0127_request_watchlists.sql"),
        include_str!("../../rollback/0126_request_issues.sql"),
        include_str!("../../rollback/0125_request_availability.sql"),
        include_str!("../../rollback/0124_viewer_withdrawals.sql"),
        include_str!("../../rollback/0123_seerr_migration.sql"),
        include_str!("../../rollback/0122_request_updates.sql"),
        include_str!("../../rollback/0121_request_targets.sql"),
        include_str!("../../rollback/0120_request_approvals.sql"),
        include_str!("../../rollback/0119_monitoring_transfer.sql"),
        include_str!("../../rollback/0118_plex_enrollment.sql"),
        include_str!("../../rollback/0117_readable_episode_parts.sql"),
        include_str!("../../rollback/0116_episode_identity.sql"),
        include_str!("../../rollback/0115_section_evidence.sql"),
        include_str!("../../rollback/0114_native_decisions.sql")
    ))
    .execute(&mut *db)
    .await
    .unwrap();
    let error = sqlx::raw_sql(include_str!("../../rollback/0113_manager_connections.sql"))
        .execute(&mut *db)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *db).await.unwrap();
    assert!(error.to_string().contains("discard a manager credential"));
    drop(db);
    assert_eq!(get_ok(&app, route).await["revision"], 2);
    server.abort();
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}
