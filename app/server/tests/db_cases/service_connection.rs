//! The services connected on the page (#757): each is tried before it is saved, its key and password
//! stay with the address and the account they were given for, the environment wins, and nothing
//! secret is shown or written down. The Whisper and the AI service are a local server of this test;
//! OpenSubtitles.com answers from the test.
use super::{
    Area, Grant, Journal, Method, Recorded, StatusCode, TestDb, call, get_ok, granted, outbound,
    routes, state_of, state_with_instance,
};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use singularr::engines::service::EngineSet;
use singularr::engines::service_connection::apply;

const LOGIN: &str = "api.opensubtitles.com/api/v1/login";
const USER: &str = "api.opensubtitles.com/api/v1/infos/user";
const FORMATS: &str = "api.opensubtitles.com/api/v1/infos/formats";
const ALL: [&str; 3] = ["opensubtitles", "whisper", "ai"];

/// Under `/speech` a Whisper service, under `/ai` one of language models that wants a key, and
/// something else anywhere else. Its address.
async fn services() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().fallback(|req: axum::extract::Request| async move {
        let key = req.headers().get("authorization");
        let key = key.and_then(|v| v.to_str().ok());
        match (req.uri().path(), key) {
            ("/speech/openapi.json" | "/moved/openapi.json", _) => {
                axum::Json(json!({"paths": {"/asr": {"post": {}}}})).into_response()
            }
            ("/ai/v1/models", Some("Bearer the-ai-key")) => {
                axum::Json(json!({"data": [{"id": "small"}, {"id": "large"}]})).into_response()
            }
            ("/ai/v1/models", _) => (StatusCode::UNAUTHORIZED, "the-ai-key").into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, server)
}

/// The seven services that do one of Singularr's own jobs, each under its own name. Each wants the
/// key `the-key-there`, but Maintainerr, which asks for none.
async fn managers() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().fallback(|req: axum::extract::Request| async move {
        let header = req.headers().get("x-api-key").and_then(|v| v.to_str().ok());
        let query = req.uri().query().unwrap_or_default();
        let known = header == Some("the-key-there") || query.contains("apikey=the-key-there");
        let (said, open) = match req.uri().path() {
            "/radarr/api/v3/system/status" => (json!({"appName": "Radarr", "version": "6"}), false),
            "/sonarr/api/v3/system/status" => (json!({"appName": "Sonarr", "version": "4"}), false),
            // Seerr tells its version to everyone.
            "/seerr/api/v1/status" => (json!({"version": "3"}), true),
            "/seerr/api/v1/request/count" => (json!({"total": 4}), false),
            "/tautulli/api/v2" => (
                json!({"response": {"result": "success", "data": {"tautulli_version": "2"}}}),
                false,
            ),
            "/bazarr/api/system/status" => (json!({"data": {"bazarr_version": "1.6"}}), false),
            "/maintainerr/api/app/status" => (json!({"status": 1, "version": "3.36"}), true),
            "/cleanuparr/api/status" => (json!({"application": {"version": "2.11"}}), false),
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        if known || open {
            axum::Json(said).into_response()
        } else {
            (StatusCode::UNAUTHORIZED, "the-key-there").into_response()
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, server)
}

#[tokio::test]
async fn the_owner_connects_a_service_that_does_one_of_the_jobs() {
    let Some(t) = TestDb::new("manager_services").await else {
        return;
    };
    let (base, server) = managers().await;
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    // Nothing of them is in the environment.
    let place = [
        ("SINGULARR_DATA_DIR", dir.to_str().unwrap()),
        ("RADARR_URL", ""),
        ("SONARR_URL", ""),
        ("SEERR_URL", ""),
        ("QBIT_USER", ""),
    ];
    let out = outbound(Recorded::new());
    let st = state_with_instance(&t.pool, Journal::new(), &place, &out, None);
    let app = routes::router(st.clone());
    let at = |id: &str| format!("/api/v1/service-connections/{id}");
    let owner = [("x-auth-request-email", "owner@example.com")];
    let ask = async |method: &str, id: &str, body: Value| {
        let (status, text, answer) =
            call(&app, method, &at(id), &owner, Some(&body.to_string())).await;
        assert!(!text.contains("the-key-there"), "{text}");
        (status, answer)
    };
    let refused = async |id: &str, body: Value| {
        let (status, answer) = ask("PUT", id, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{id}: {answer}");
        answer["errors"].clone()
    };
    let services = [
        "radarr",
        "sonarr",
        "seerr",
        "tautulli",
        "bazarr",
        "maintainerr",
        "cleanuparr",
    ];
    for id in services {
        let there = format!("{base}/{id}");
        let with =
            |address: &str, key: &str| json!({"revision": 0, "address": address, "key": key});
        if id != "maintainerr" {
            let none = refused(id, json!({"revision": 0, "address": there})).await;
            assert_eq!(none, json!({"key": "Enter its API key."}), "{id}");
            let wrong = refused(id, with(&there, "another")).await;
            assert_eq!(
                wrong,
                json!({"key": "The service refused this key."}),
                "{id}"
            );
        }
        let silent = refused(id, with("http://127.0.0.1:1", "the-key-there")).await;
        assert_eq!(
            silent,
            json!({"address": "Nothing answers at this address."}),
            "{id}"
        );
        let model = json!({"revision": 0, "address": there, "key": "the-key-there", "model": "m"});
        assert_eq!(
            refused(id, model).await,
            json!({"model": "This service has no model."})
        );
        assert_eq!(get_ok(&app, &at(id)).await["revision"], 0);

        let given = if id == "maintainerr" {
            json!({"revision": 0, "address": there})
        } else {
            with(&there, "the-key-there")
        };
        let (status, saved) = ask("PUT", id, given).await;
        assert_eq!(status, StatusCode::OK, "{id}: {saved}");
        assert_eq!(
            (&saved["address"], &saved["connected"], &saved["source"]),
            (&json!(there), &json!(true), &json!("saved"))
        );
        assert_eq!(saved["keySet"], id != "maintainerr");
    }
    // Another service's address answers, but not as the one that was asked for.
    let other =
        json!({"revision": 1, "address": format!("{base}/sonarr/"), "key": "the-key-there"});
    assert_eq!(
        refused("radarr", other).await,
        json!({"address": "Another service answers at this address."})
    );

    // What a start of the connections reads: one of each, as the environment would have named it.
    let (_, config) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert_eq!(config.integrations.len(), services.len());
    let engines = EngineSet::from_config(&config, &out);
    assert!(engines.arr("radarr").is_some() && engines.arr("sonarr").is_some());
    assert!(engines.request_sites.len() == 1 && engines.play_history.is_some());
    for id in ["bazarr", "maintainerr", "cleanuparr"] {
        assert!(engines.upkeep(id).is_some(), "{id}");
    }

    // The migration's way back keeps what is connected.
    let down = include_str!("../../rollback/0172_manager_service_connections.sql");
    let mut db = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(crate::rollbacks::back_to(172))
        .execute(&mut *db)
        .await
        .unwrap();
    let error = sqlx::raw_sql(down).execute(&mut *db).await.unwrap_err();
    assert!(error.to_string().contains("discard a connected service"));
    sqlx::raw_sql("ROLLBACK").execute(&mut *db).await.unwrap();

    // Without the installation's key they rest: nothing that came from them is taken away.
    std::fs::rename(dir.join("connection.key"), dir.join("held")).unwrap();
    let (_, resting) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert!(resting.integrations.is_empty());
    assert_eq!(resting.resting_services.len(), services.len());
    std::fs::rename(dir.join("held"), dir.join("connection.key")).unwrap();

    for id in services {
        let (status, gone) = ask("DELETE", id, json!({"revision": 1})).await;
        assert_eq!(status, StatusCode::OK, "{gone}");
        assert_eq!(
            (&gone["connected"], &gone["address"], &gone["keySet"]),
            (&json!(false), &json!(null), &json!(false))
        );
    }
    let (_, none) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert!(none.integrations.is_empty() && none.resting_services.is_empty());
    sqlx::raw_sql(down).execute(&mut *db).await.unwrap();
    drop(db);
    server.abort();
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

/// Whether an integration is recorded as up. `None`: nothing is recorded of it.
async fn recorded_state(pool: &sqlx::PgPool, id: &str) -> Option<bool> {
    sqlx::query_scalar("SELECT ok FROM engine_state WHERE engine = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

/// The programs an installation works with, each under its own name and in its own manner of signing
/// in: a cookie, basic, a session, a password alone, a key in a header or in the query. Tdarr asks for
/// none. `named` stands for a Radarr that knows its own name only.
async fn programs() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().fallback(|req: axum::extract::Request| async move {
        let (head, body) = req.into_parts();
        let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        let body = String::from_utf8_lossy(&body).to_string();
        let header = |name: &str| {
            let value = head.headers.get(name).and_then(|v| v.to_str().ok());
            value.unwrap_or_default().to_string()
        };
        // `me:the-key-there`.
        let signed = header("authorization") == "Basic bWU6dGhlLWtleS10aGVyZQ==";
        let cookie = header("cookie").contains("SID=there");
        let query = head.uri.query().unwrap_or_default().to_string();
        let keyed =
            header("x-api-key") == "the-key-there" || query.contains("apikey=the-key-there");
        let no = || StatusCode::UNAUTHORIZED.into_response();
        let session = [("set-cookie", "SID=there; path=/")];
        match head.uri.path() {
            "/qbittorrent/api/v2/auth/login" => {
                if body.contains("username=me") && body.contains("password=the-key-there") {
                    (session, "Ok.").into_response()
                } else {
                    "Fails.".into_response()
                }
            }
            "/qbittorrent/api/v2/torrents/info" if cookie => "[]".into_response(),
            "/qbittorrent/api/v2/torrents/info" => StatusCode::FORBIDDEN.into_response(),
            "/transmission/transmission/rpc" if !signed => no(),
            "/transmission/transmission/rpc" if header("x-transmission-session-id") != "s" => {
                let id = [("x-transmission-session-id", "s")];
                (StatusCode::CONFLICT, id, "").into_response()
            }
            "/transmission/transmission/rpc" => {
                axum::Json(json!({"result": "success", "arguments": {"torrents": []}}))
                    .into_response()
            }
            "/deluge/json" if body.contains("auth.login") => {
                let yes = body.contains("the-key-there");
                let session = [("set-cookie", "_session_id=there; path=/json")];
                let said = axum::Json(json!({"result": yes, "error": null, "id": 1}));
                if yes {
                    (session, said).into_response()
                } else {
                    said.into_response()
                }
            }
            "/deluge/json" => axum::Json(json!({"error": null, "id": 1, "result":
                {"connected": true, "torrents": {}, "stats": {}}}))
            .into_response(),
            "/sabnzbd/api" if !keyed => {
                (StatusCode::FORBIDDEN, "API Key Incorrect").into_response()
            }
            "/sabnzbd/api" => axum::Json(json!({"queue": {"slots": []}, "history": {"slots": []}}))
                .into_response(),
            "/nzbget/jsonrpc" if !signed => no(),
            "/nzbget/jsonrpc" => {
                axum::Json(json!({"version": "1.1", "result": []})).into_response()
            }
            "/prowlarr/api/v1/indexer"
            | "/prowlarr/api/v1/appprofile"
            | "/prowlarr/api/v1/indexerstatus" => {
                if keyed {
                    "[]".into_response()
                } else {
                    no()
                }
            }
            "/jackett/api/v2.0/indexers/all/results/torznab/api" if !keyed => {
                "<error code=\"100\" description=\"Invalid API Key\"/>".into_response()
            }
            "/jackett/api/v2.0/indexers/all/results/torznab/api" => {
                "<?xml version=\"1.0\"?><indexers></indexers>".into_response()
            }
            "/jellyfin/System/Info" | "/emby/System/Info" => {
                let given = header("authorization") + &header("x-emby-token");
                if given.contains("the-key-there") {
                    axum::Json(json!({"ServerName": "Home", "Id": "one", "Version": "1"}))
                        .into_response()
                } else {
                    no()
                }
            }
            "/tdarr/api/v2/status" => {
                axum::Json(json!({"status": "good", "version": "2.58"})).into_response()
            }
            "/tdarr/api/v2/get-nodes" => axum::Json(json!({})).into_response(),
            "/named/api/v3/system/status" => {
                (StatusCode::BAD_REQUEST, "Bad Request - Invalid Hostname").into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, server)
}

/// What runs beside Singularr is found at its usual name and named by what it answers; a name that
/// leads outside the owner's network is not asked, and a connected manager names what it uses.
#[tokio::test]
async fn services_that_run_already_are_found_and_nothing_is_saved() {
    let Some(t) = TestDb::new("found_services").await else {
        return;
    };
    let recorded = Recorded::new();
    let st = state_with_instance(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "the-key-there")],
        &outbound(recorded.clone()),
        None,
    );
    let app = routes::router(st.clone());
    let page = |name: &str| format!("<html><head><title>{name}</title></head></html>");
    recorded.resolves("bazarr", &["172.20.0.5"]);
    recorded.answer(Method::Get, "http://bazarr:6767/", 200, &page("Bazarr"));
    // Something else answers at Tdarr's name, and Cleanuparr's leads to a public address.
    recorded.resolves("tdarr", &["172.20.0.6"]);
    recorded.answer(Method::Get, "http://tdarr:8265/", 200, &page("Router"));
    recorded.resolves("cleanuparr", &["198.51.100.7"]);
    recorded.answer(
        Method::Get,
        "http://cleanuparr:11011/",
        200,
        &page("Cleanuparr"),
    );
    let client = json!([{"implementation": "Transmission", "fields": [
        {"name": "host", "value": "localhost"}, {"name": "port", "value": 9091}]}]);
    let at = |path: &str| format!("192.0.2.61:7979/api/v3/{path}");
    recorded.answer(Method::Get, &at("downloadclient"), 200, &client.to_string());
    let indexer = json!([{"name": "One (Prowlarr)", "fields": [
        {"name": "baseUrl", "value": "http://192.0.2.62:9696/3/"}]}]);
    recorded.answer(Method::Get, &at("indexer"), 200, &indexer.to_string());

    let path = "/api/v1/service-connections/find";
    let (key, _) = granted(&st, "all", vec![Grant::whole(Area::Settings)]).await;
    let (status, _, _) = call(&app, "POST", path, &[("authorization", &key)], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(recorded.urls_seen().is_empty());

    let owner = [("x-auth-request-email", "owner@example.com")];
    let (status, text, said) = call(&app, "POST", path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(!text.contains("the-key-there"), "{text}");
    assert_eq!(
        said,
        json!({
            "found": [{"id": "bazarr", "name": "Bazarr", "address": "http://bazarr:6767",
                "namedBy": null, "password": false}],
            "named": [
                {"id": "transmission", "name": "Transmission", "address": "http://192.0.2.61:9091",
                    "namedBy": "Radarr", "password": true},
                {"id": "prowlarr", "name": "Prowlarr", "address": "http://192.0.2.62:9696",
                    "namedBy": "Radarr", "password": false},
            ],
        })
    );
    let asked = recorded.urls_seen();
    assert!(!asked.iter().any(|u| u.contains("cleanuparr")), "{asked:?}");
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM service_connections")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(saved, 0);
    t.drop_db().await;
}

#[tokio::test]
async fn the_owner_connects_the_programs_an_installation_works_with() {
    let Some(t) = TestDb::new("program_services").await else {
        return;
    };
    let (base, server) = programs().await;
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let place = [
        ("SINGULARR_DATA_DIR", dir.to_str().unwrap()),
        ("RADARR_URL", ""),
        ("SONARR_URL", ""),
        ("SEERR_URL", ""),
        ("QBIT_USER", ""),
    ];
    let out = outbound(Recorded::new());
    let st = state_with_instance(&t.pool, Journal::new(), &place, &out, None);
    let app = routes::router(st.clone());
    let at = |id: &str| format!("/api/v1/service-connections/{id}");
    let owner = [("x-auth-request-email", "owner@example.com")];
    let ask = async |method: &str, id: &str, body: Value| {
        let (status, text, answer) =
            call(&app, method, &at(id), &owner, Some(&body.to_string())).await;
        assert!(!text.contains("the-key-there"), "{text}");
        (status, answer)
    };
    let refused = async |id: &str, body: Value| {
        let (status, answer) = ask("PUT", id, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{id}: {answer}");
        answer["errors"].clone()
    };
    // What each signs in with, what it says when that is wrong, and what it asks for when it is left
    // out.
    let (sign_in, key) = (
        "The service refused this sign-in.",
        "The service refused this key.",
    );
    let user = |p: &str| json!({"user": "me", "password": p});
    let word = |p: &str| json!({"password": p});
    let keyed = |p: &str| json!({"key": p});
    type With<'a> = &'a dyn Fn(&str) -> Value;
    let programs: [(&str, Option<With>, Value, Value); 10] = [
        (
            "qbittorrent",
            Some(&user),
            json!({"password": sign_in}),
            json!({"password": sign_in}),
        ),
        (
            "transmission",
            Some(&user),
            json!({"password": sign_in}),
            json!({"password": sign_in}),
        ),
        (
            "deluge",
            Some(&word),
            json!({"password": sign_in}),
            json!({"password": "Enter its password."}),
        ),
        (
            "sabnzbd",
            Some(&keyed),
            json!({"key": key}),
            json!({"key": "Enter its API key."}),
        ),
        (
            "nzbget",
            Some(&user),
            json!({"password": sign_in}),
            json!({"password": sign_in}),
        ),
        (
            "prowlarr",
            Some(&keyed),
            json!({"key": key}),
            json!({"key": "Enter its API key."}),
        ),
        (
            "jackett",
            Some(&keyed),
            json!({"key": key}),
            json!({"key": "Enter its API key."}),
        ),
        ("tdarr", None, json!(null), json!(null)),
        (
            "jellyfin",
            Some(&keyed),
            json!({"key": key}),
            json!({"key": "Enter its API key."}),
        ),
        (
            "emby",
            Some(&keyed),
            json!({"key": key}),
            json!({"key": "Enter its API key."}),
        ),
    ];
    let body = |address: &str, revision: i64, with: Value| {
        let mut body = json!({"revision": revision, "address": address});
        for (name, value) in with.as_object().cloned().unwrap_or_default() {
            body[name] = value;
        }
        body
    };
    for (id, with, wrong, left_out) in &programs {
        let there = format!("{base}/{id}");
        if let Some(with) = with {
            assert_eq!(
                refused(id, body(&there, 0, with("another"))).await,
                *wrong,
                "{id}"
            );
            assert_eq!(
                refused(id, body(&there, 0, json!({}))).await,
                *left_out,
                "{id}"
            );
        }
        let given = with.map_or(json!({}), |with| with("the-key-there"));
        let elsewhere = refused(id, body(&format!("{base}/else"), 0, given.clone())).await;
        let another = json!({"address": "Another service answers at this address."});
        assert_eq!(elsewhere, another, "{id}");
        let (status, saved) = ask("PUT", id, body(&there, 0, given.clone())).await;
        assert_eq!(status, StatusCode::OK, "{id}: {saved}");
        assert_eq!(
            (&saved["address"], &saved["connected"], &saved["source"]),
            (&json!(there), &json!(true), &json!("saved"))
        );
        assert_eq!(saved["user"], given["user"]);
        assert_eq!(saved["keySet"], given["key"].is_string(), "{id}");
        assert_eq!(saved["passwordSet"], given["password"].is_string(), "{id}");
        // It has just answered: nobody is told that it was never contacted. What is read through an
        // indexer manager speaks for it.
        let up = recorded_state(&t.pool, id).await;
        let manager = ["prowlarr", "jackett"].contains(id);
        assert_eq!(up, (!manager).then_some(true), "{id}");
    }
    // A password stays with its address and its user.
    let here = format!("{base}/qbittorrent");
    let kept = body(&here, 1, json!({"user": "me"}));
    let (status, same) = ask("PUT", "qbittorrent", kept).await;
    assert_eq!(
        (status, &same["passwordSet"]),
        (StatusCode::OK, &json!(true))
    );
    for (address, with, why) in [
        (
            &base,
            json!({"user": "me"}),
            "Enter the password again for this address.",
        ),
        (&here, json!({"user": "you"}), "Enter its password."),
    ] {
        let why = json!({"password": why});
        assert_eq!(refused("qbittorrent", body(address, 2, with)).await, why);
    }
    let nobody = refused("nzbget", body(&format!("{base}/nzbget"), 1, word("p"))).await;
    assert_eq!(nobody, json!({"user": "Enter its user name."}));
    let named = refused(
        "radarr",
        body(&format!("{base}/named"), 0, keyed("the-key-there")),
    )
    .await;
    assert!(
        named["address"]
            .as_str()
            .unwrap()
            .contains("Enter its IP address")
    );

    // What a start of the connections reads is what the environment would have named.
    let (_, config) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert_eq!(config.integrations.len(), programs.len());
    let engines = EngineSet::from_config(&config, &out);
    assert_eq!(engines.download_clients.len(), 5);
    assert_eq!(engines.indexers.len(), 2);
    assert!(engines.processor("tdarr").is_some());
    let servers: Vec<&str> = engines.media_servers.iter().map(|s| s.id()).collect();
    assert_eq!(servers, ["emby", "jellyfin"]);

    // The migration's way back keeps what is connected.
    let down = include_str!("../../rollback/0178_program_connections.sql");
    let mut db = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(crate::rollbacks::back_to(178))
        .execute(&mut *db)
        .await
        .unwrap();
    let error = sqlx::raw_sql(down).execute(&mut *db).await.unwrap_err();
    assert!(error.to_string().contains("discard a connected service"));
    sqlx::raw_sql("ROLLBACK").execute(&mut *db).await.unwrap();
    for (id, ..) in &programs {
        let revision = if *id == "qbittorrent" { 2 } else { 1 };
        let (status, gone) = ask("DELETE", id, json!({"revision": revision})).await;
        assert_eq!(status, StatusCode::OK, "{gone}");
        assert_eq!(
            (&gone["connected"], &gone["user"]),
            (&json!(false), &json!(null))
        );
        assert_eq!(recorded_state(&t.pool, id).await, None, "{id}");
    }
    let (_, none) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert!(none.integrations.is_empty() && none.downloads.is_empty());
    assert!(none.media_servers.is_empty());
    sqlx::raw_sql(down).execute(&mut *db).await.unwrap();
    drop(db);
    server.abort();
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

#[tokio::test]
async fn the_owner_connects_the_services_on_the_page() {
    let Some(t) = TestDb::new("service_connections").await else {
        return;
    };
    let (base, server) = services().await;
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let place = [("SINGULARR_DATA_DIR", dir.to_str().unwrap())];
    let recorded = Recorded::new();
    let out = outbound(recorded.clone());
    let st = state_with_instance(&t.pool, Journal::new(), &place, &out, None);
    let (token, _) = granted(&st, "Settings only", vec![Grant::whole(Area::Settings)]).await;
    let app = routes::router(st.clone());
    let at = |id: &str| format!("/api/v1/service-connections/{id}");
    let owner = [("x-auth-request-email", "owner@example.com")];
    let ask = async |method: &str, id: &str, body: Value| {
        let (status, text, answer) =
            call(&app, method, &at(id), &owner, Some(&body.to_string())).await;
        for secret in ["the-ai-key", "the-password", "my-own-key"] {
            assert!(!text.contains(secret), "{text}");
            assert!(!answer.to_string().contains(secret), "{answer}");
        }
        (status, answer)
    };
    let refused = async |id: &str, body: Value| {
        let (status, answer) = ask("PUT", id, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        answer["errors"].clone()
    };

    // Nothing is connected, each is listed in its own group, and the owner alone reads and changes.
    let listed = get_ok(&app, "/api/v1/integrations").await;
    for (id, group) in ALL.into_iter().zip(["subtitles", "speech", "ai"]) {
        let mine = |i: &&Value| i["id"] == id;
        let row = listed["integrations"].as_array().unwrap().iter().find(mine);
        let row = row.unwrap();
        assert_eq!(row["group"], group);
        assert_eq!(
            (&row["configured"], &row["editable"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(row["detail"], "Not connected");
        let shown = get_ok(&app, &at(id)).await;
        assert_eq!(
            (&shown["revision"], &shown["source"]),
            (&json!(0), &json!("none"))
        );
        for method in ["GET", "PUT", "DELETE"] {
            let key = [("authorization", token.as_str())];
            let asked = call(&app, method, &at(id), &key, Some(r#"{"revision":0}"#)).await;
            assert_eq!(asked.0, StatusCode::FORBIDDEN, "{method} {id}");
        }
    }
    let other = ask("PUT", "plex", json!({"revision": 0})).await;
    assert_eq!(other.0, StatusCode::NOT_FOUND);

    // A Whisper service: tried first, and a wrong address is not saved.
    let speech = format!("{base}/speech");
    for (address, why) in [
        (
            "ftp://speech",
            "Enter an http or https address without credentials.",
        ),
        ("http://127.0.0.1:1", "Nothing answers at this address."),
        (
            &*format!("{base}/other"),
            "Another service answers at this address.",
        ),
    ] {
        let errors = refused("whisper", json!({"revision": 0, "address": address})).await;
        assert_eq!(errors, json!({"address": why}), "{address}");
    }
    assert_eq!(get_ok(&app, &at("whisper")).await["revision"], 0);
    let (status, saved) = ask("PUT", "whisper", json!({"revision": 0, "address": speech})).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        (&saved["revision"], &saved["source"]),
        (&json!(1), &json!("saved"))
    );
    assert_eq!(
        (&saved["address"], &saved["connected"]),
        (&json!(speech), &json!(true))
    );
    let (status, now) = ask("PUT", "whisper", json!({"revision": 0, "address": speech})).await;
    assert_eq!(
        (status, &now["revision"]),
        (StatusCode::CONFLICT, &json!(1))
    );

    // Its key stays with the address it was given for.
    let keyed = json!({"revision": 1, "address": speech, "key": "my-own-key"});
    let (_, saved) = ask("PUT", "whisper", keyed).await;
    assert_eq!(
        (&saved["keySet"], &saved["revision"]),
        (&json!(true), &json!(2))
    );
    let kept = json!({"revision": 2, "address": speech, "model": "medium"});
    let (_, saved) = ask("PUT", "whisper", kept).await;
    assert_eq!(
        (&saved["keySet"], &saved["model"]),
        (&json!(true), &json!("medium"))
    );
    let moved = format!("{base}/moved");
    let errors = refused("whisper", json!({"revision": 3, "address": moved})).await;
    assert_eq!(errors["key"], "Enter the key again for this address.");
    let (_, saved) = ask(
        "PUT",
        "whisper",
        json!({"revision": 3, "address": moved, "key": ""}),
    )
    .await;
    assert_eq!(
        (&saved["keySet"], &saved["revision"]),
        (&json!(false), &json!(4))
    );

    // An AI service: the key it wants, then the model, by the names it has.
    let ai = format!("{base}/ai/v1");
    let errors = refused("ai", json!({"revision": 0, "address": ai})).await;
    assert_eq!(errors["key"], "The service refused this key.");
    let keyed = json!({"revision": 0, "address": ai, "key": "the-ai-key"});
    let errors = refused("ai", keyed).await;
    assert_eq!(errors["model"], "Enter one of its models: small, large.");
    let whole = json!({"revision": 0, "address": ai, "key": "the-ai-key", "model": "small"});
    let (status, saved) = ask("PUT", "ai", whole).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["address"], format!("{base}/ai"));

    // OpenSubtitles.com: by an account, whose password stays with it, and by a key of its own.
    let account = |rev: i64, user: &str| json!({"revision": rev, "user": user});
    let errors = refused("opensubtitles", json!({"revision": 0})).await;
    assert_eq!(errors["user"], "Enter a user name, or an API key.");
    let mut whole = account(0, "anna");
    whole["password"] = json!("the-password");
    recorded.answer(Method::Post, LOGIN, 401, "{}");
    let errors = refused("opensubtitles", whole.clone()).await;
    assert_eq!(errors["password"], "OpenSubtitles.com refused the account");
    let in_ = json!({"token": "t1", "base_url": "api.opensubtitles.com"}).to_string();
    recorded.answer(Method::Post, LOGIN, 200, &in_);
    let left = r#"{"data": {"allowed_downloads": 1000, "remaining_downloads": 990}}"#;
    recorded.answer(Method::Get, USER, 200, left);
    let (status, saved) = ask("PUT", "opensubtitles", whole).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        (&saved["user"], &saved["passwordSet"]),
        (&json!("anna"), &json!(true))
    );
    assert_eq!(saved["keySet"], false);
    let state: Option<i64> = sqlx::query_scalar("SELECT remaining FROM subtitle_provider")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(state, Some(990));
    let errors = refused("opensubtitles", account(1, "ben")).await;
    assert_eq!(errors["password"], "Enter the password of this account.");
    let mut both = account(1, "anna");
    both["key"] = json!("my-own-key");
    let (_, saved) = ask("PUT", "opensubtitles", both).await;
    assert_eq!(
        (&saved["passwordSet"], &saved["keySet"]),
        (&json!(true), &json!(true))
    );
    recorded.answer(Method::Get, FORMATS, 200, "{}");
    let (_, saved) = ask("PUT", "opensubtitles", json!({"revision": 2})).await;
    assert_eq!(
        (&saved["passwordSet"], &saved["keySet"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(
        (&saved["user"], &saved["connected"]),
        (&json!(null), &json!(true))
    );

    // What a start of the connections reads: all three, over nothing of the environment's.
    let (revision, config) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert_eq!(revision, 4 + 1 + 3);
    assert_eq!(config.opensubtitles.key.as_deref(), Some("my-own-key"));
    assert_eq!(config.whisper.as_ref().unwrap().url, moved);
    let ai = config.ai.as_ref().unwrap();
    assert_eq!(
        (ai.key.as_deref(), ai.model.as_deref()),
        (Some("the-ai-key"), Some("small"))
    );
    assert!(!config.to_string().contains("the-ai-key"));
    let connected = EngineSet::from_config(&config, &out);
    let connected = connected.subtitles.as_ref().unwrap();
    assert!(connected.provider.is_some() && connected.whisper.is_some() && connected.ai.is_some());

    // The environment names one: what is saved rests, and the page says where to change it.
    let mut env = place.to_vec();
    env.push(("SINGULARR_WHISPER_URL", "http://speech.test:9000"));
    let pinned = state_with_instance(&t.pool, Journal::new(), &env, &out, None);
    let (_, over) = apply(&t.pool, pinned.config.clone()).await.unwrap();
    assert_eq!(
        over.whisper.as_ref().unwrap().url,
        "http://speech.test:9000"
    );
    assert!(over.ai.is_some());
    let theirs = routes::router(pinned);
    let shown = get_ok(&theirs, &at("whisper")).await;
    assert_eq!(
        (&shown["source"], &shown["editable"]),
        (&json!("deployment"), &json!(false))
    );
    let body = json!({"revision": 4, "address": speech}).to_string();
    let asked = call(&theirs, "PUT", &at("whisper"), &owner, Some(&body)).await;
    assert_eq!(asked.0, StatusCode::FORBIDDEN);

    // The installation's key is gone: what was saved is left out, and no new key takes its place.
    let (lost, held) = (dir.join("connection.key"), dir.join("held"));
    std::fs::rename(&lost, &held).unwrap();
    let shown = get_ok(&app, &at("ai")).await;
    assert_eq!(
        (&shown["unreadable"], &shown["connected"]),
        (&json!(true), &json!(false))
    );
    let (_, without) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert!(without.whisper.is_none() && without.ai.is_none());
    let (status, _) = ask("PUT", "whisper", json!({"revision": 4, "address": speech})).await;
    assert!(!status.is_success());
    assert!(!lost.exists());
    std::fs::rename(&held, &lost).unwrap();

    // Disconnected over the revision it is at. Its key and password go, and its revision stays.
    let (status, _) = ask("DELETE", "whisper", json!({"revision": 1})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let mut db = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(crate::rollbacks::back_to(159))
        .execute(&mut *db)
        .await
        .unwrap();
    let down = include_str!("../../rollback/0159_service_connections.sql");
    let error = sqlx::raw_sql(down).execute(&mut *db).await.unwrap_err();
    assert!(error.to_string().contains("discard a connected service"));
    sqlx::raw_sql("ROLLBACK").execute(&mut *db).await.unwrap();
    drop(db);
    for (id, revision) in [("whisper", 4), ("ai", 1), ("opensubtitles", 3)] {
        let (status, gone) = ask("DELETE", id, json!({"revision": revision})).await;
        assert_eq!(status, StatusCode::OK, "{gone}");
        assert_eq!(
            (&gone["revision"], &gone["connected"]),
            (&json!(revision + 1), &json!(false))
        );
        assert_eq!(
            (&gone["keySet"], &gone["address"]),
            (&json!(false), &json!(null))
        );
    }
    let left: (i64, i64) = sqlx::query_as("SELECT count(*),count(sealed) FROM service_connections")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(left, (3, 0));
    let written: (i64, bool) = sqlx::query_as(
        "SELECT count(*), bool_or(e::text ~ 'the-ai-key|the-password|my-own-key|anna')
         FROM events e WHERE kind='service_connection_changed'",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(written, (4 + 1 + 3 + 3, false));
    let mut db = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(down).execute(&mut *db).await.unwrap();
    drop(db);
    server.abort();
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}

/// TMDB and TVDB take a key alone (#858). It is tried, sealed and never shown again, the running
/// server takes it up, and the environment's wins.
#[tokio::test]
async fn the_owner_enters_the_keys_that_describe_the_titles() {
    let Some(t) = TestDb::new("title_sources").await else {
        return;
    };
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let place = [("SINGULARR_DATA_DIR", dir.to_str().unwrap())];
    let recorded = Recorded::new();
    let out = outbound(recorded.clone());
    let st = state_with_instance(&t.pool, Journal::new(), &place, &out, None);
    let app = routes::router(st.clone());
    let at = |id: &str| format!("/api/v1/service-connections/{id}");
    let owner = [("x-auth-request-email", "owner@example.com")];
    let ask = async |method: &str, id: &str, body: Value| {
        let (status, text, answer) =
            call(&app, method, &at(id), &owner, Some(&body.to_string())).await;
        assert!(!text.contains("the-long-") && !answer.to_string().contains("the-long-"));
        (status, answer)
    };
    let refused = async |id: &str, body: Value| {
        let (status, answer) = ask("PUT", id, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        answer["errors"]["key"].as_str().unwrap().to_string()
    };
    let panel = async |app: &axum::Router, id: &str| {
        let listed = get_ok(app, "/api/v1/integrations").await;
        let mut rows = listed["integrations"].as_array().unwrap().iter();
        rows.find(|i| i["id"] == id).unwrap().clone()
    };
    const TMDB: &str = "api.themoviedb.org/3/configuration";
    const TVDB: &str = "api4.thetvdb.com/v4/login";
    for (id, method, url, lacks, no, good) in [
        (
            "tmdb",
            Method::Get,
            TMDB,
            "Enter its API Read Access Token.",
            "TMDB refused this token.",
            "{}",
        ),
        (
            "tvdb",
            Method::Post,
            TVDB,
            "Enter its API key.",
            "TVDB refused this key.",
            r#"{"data": {"token": "one"}}"#,
        ),
    ] {
        let row = panel(&app, id).await;
        assert_eq!(
            (&row["detail"], &row["editable"], &row["configured"]),
            (&json!("Not connected"), &json!(true), &json!(false))
        );
        let whole = json!({"revision": 0, "key": format!("the-long-{id}")});
        assert_eq!(refused(id, json!({"revision": 0})).await, lacks);
        let mut odd = whole.clone();
        odd["address"] = json!("http://elsewhere.test");
        assert_eq!(refused(id, odd).await, "This service takes a key alone.");
        recorded.answer(method, url, 401, "{}");
        assert_eq!(refused(id, whole.clone()).await, no);
        recorded.answer(method, url, 503, "{}");
        let why = refused(id, whole.clone()).await;
        assert!(why.ends_with("does not answer. Try again later."), "{why}");
        recorded.answer(method, url, 200, good);
        let (status, saved) = ask("PUT", id, whole).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(
            (&saved["source"], &saved["keySet"], &saved["address"]),
            (&json!("saved"), &json!(true), &json!(null))
        );
    }
    // The shorter of TMDB's two keys is named as what it is, before anything is asked.
    let before = recorded.calls_sent().len();
    let short = json!({"revision": 1, "key": "0123456789abcdef0123456789abcdef"});
    assert!(
        refused("tmdb", short)
            .await
            .starts_with("This is the API key.")
    );
    assert_eq!(recorded.calls_sent().len(), before);

    // What the next set of connections is made with, its list, and its own test.
    let (_, config) = apply(&t.pool, st.config.clone()).await.unwrap();
    assert_eq!(config.tmdb_token.as_deref(), Some("the-long-tmdb"));
    assert_eq!(config.tvdb_key.as_deref(), Some("the-long-tvdb"));
    assert!(!config.to_string().contains("the-long-"));
    let running = routes::router(state_of(config, &out, &t.pool));
    for id in ["tmdb", "tvdb"] {
        let row = panel(&running, id).await;
        assert_eq!(
            (&row["source"], &row["editable"], &row["env"]),
            (&json!("saved"), &json!(true), &json!(null))
        );
        let tested = format!("/api/v1/integrations/{id}/test");
        let (status, _, answer) = call(&running, "POST", &tested, &owner, None).await;
        assert_eq!(
            (status, &answer["ok"]),
            (StatusCode::OK, &json!(true)),
            "{answer}"
        );
        // A saved key is not given back, by neither of its names.
        for field in [
            "integrations.tmdbToken",
            "integrations.tmdb.token",
            "integrations.tvdbKey",
            "integrations.tvdb.key",
        ] {
            let same = [owner[0], ("sec-fetch-site", "same-origin")];
            let body = json!(field).to_string();
            let asked = call(
                &running,
                "POST",
                "/api/v1/settings/credential",
                &same,
                Some(&body),
            )
            .await;
            assert_eq!(asked.0, StatusCode::NOT_FOUND, "{field}: {}", asked.1);
        }
    }

    // The environment's wins, and says so.
    let mut env = place.to_vec();
    env.push(("SINGULARR_TMDB_TOKEN", "from-the-environment"));
    let pinned = state_with_instance(&t.pool, Journal::new(), &env, &out, None);
    let (_, over) = apply(&t.pool, pinned.config.clone()).await.unwrap();
    assert_eq!(over.tmdb_token.as_deref(), Some("from-the-environment"));
    assert_eq!(over.tvdb_key.as_deref(), Some("the-long-tvdb"));
    let theirs = routes::router(pinned);
    let shown = get_ok(&theirs, &at("tmdb")).await;
    assert_eq!(
        (&shown["source"], &shown["editable"], &shown["keySet"]),
        (&json!("deployment"), &json!(false), &json!(true))
    );
    assert_eq!(panel(&theirs, "tmdb").await["env"], "SINGULARR_TMDB_TOKEN");

    for id in ["tmdb", "tvdb"] {
        let (status, gone) = ask("DELETE", id, json!({"revision": 1})).await;
        assert_eq!(status, StatusCode::OK, "{gone}");
        assert_eq!(
            (&gone["connected"], &gone["keySet"]),
            (&json!(false), &json!(false))
        );
    }
    let told: bool = sqlx::query_scalar("SELECT bool_or(e::text LIKE '%the-long-%') FROM events e")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert!(!told);
    std::fs::remove_dir_all(dir).unwrap();
    t.drop_db().await;
}
