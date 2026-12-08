//! Callers, keys and gates: problems, compressed answers, gates, grants, the journal and its event stream.
use super::*;

/// A path of the API's document with each parameter filled: `/api/v1/titles/{id}` is
/// `/api/v1/titles/1`.
fn filled(path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in path.chars() {
        match c {
            '{' => {
                inside = true;
                out.push('1');
            }
            '}' => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

/// Every operation of the API's document answers 401 without a caller, unless the document
/// marks it without security: `GET /api/v1/health` alone. It needs no database: a request
/// without credentials is refused before the pool is touched. The app's router without its read
/// check fails it.
#[tokio::test]
async fn every_operation_but_the_health_refuses_a_request_without_a_caller() {
    let pool = PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(200))
        .connect_lazy("postgres://x@127.0.0.1:1/x")
        .unwrap();
    let app = routes::router(state(&pool, Journal::new()));
    let doc = serde_json::to_value(routes::openapi()).unwrap();
    let mut open = std::collections::BTreeSet::new();
    let mut asked = 0;
    for (path, item) in doc["paths"].as_object().unwrap() {
        for method in ["get", "post", "put", "patch", "delete"] {
            let Some(op) = item.get(method) else {
                continue;
            };
            let unsecured = op["security"].as_array().is_some_and(|s| {
                s.iter()
                    .any(|r| r.as_object().is_some_and(|o| o.is_empty()))
            });
            if unsecured {
                open.insert(format!("{} {path}", method.to_ascii_uppercase()));
                continue;
            }
            let (status, _, problem) =
                call(&app, &method.to_ascii_uppercase(), &filled(path), &[], None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
            assert_eq!(problem["code"], "singularr.unauthorized", "{method} {path}");
            asked += 1;
        }
    }
    assert_eq!(
        open,
        std::collections::BTreeSet::from(["GET /api/v1/health".to_string()])
    );
    assert!(asked > 100, "{asked} operations asked");
}

#[tokio::test]
async fn the_api_asks_for_a_caller_and_answers_in_problems() {
    let Some(t) = TestDb::new("api").await else {
        return;
    };
    let journal = Journal::new();
    let state = state(&t.pool, journal.clone());
    let app = routes::router(state);
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let reader = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "reader".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    // A key made before grants with `settings` alone, as migration 0036 left it: it reads nothing.
    let writer = auth::create_key(
        &t.pool,
        &journal,
        &owner,
        &NewApiKey {
            name: "settings-only".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE api_keys SET scopes = ARRAY['settings'],
             grants = jsonb_build_array(jsonb_build_object('area', 'settings', 'actions',
                 jsonb_build_object($2::text, jsonb_build_array('settings'))))
         WHERE id = $1",
    )
    .bind(writer.key.id)
    .bind(SINGULARR)
    .execute(&t.pool)
    .await
    .unwrap();
    let read = format!("Bearer {}", reader.secret);
    let no_read = format!("Bearer {}", writer.secret);

    // Health is open; everything else under /api/v1 is not.
    let (status, _, health) = call(&app, "GET", "/api/v1/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["database"], true);
    // Radarr, Sonarr, qBittorrent and Seerr.
    assert_eq!(health["engines"].as_array().unwrap().len(), 4);
    let (status, _, listed) = call(
        &app,
        "GET",
        "/api/v1/integrations",
        &[("authorization", read.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    // The configured integrations, then the metadata providers.
    let listed = listed["integrations"].as_array().unwrap().clone();
    assert_eq!(
        listed.iter().filter(|i| i["group"] != "metadata").count(),
        4
    );
    assert_eq!(listed[0]["type"], "radarr");
    assert_eq!(listed[0]["state"], "warn");
    assert!(
        listed[0]["detail"]
            .as_str()
            .unwrap()
            .contains("RADARR_API_KEY")
    );
    let (status, _, _) = call(&app, "GET", "/api/v1/integrations", &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A key revokes no key, its own neither.
    let (status, _, refused) = call(
        &app,
        "DELETE",
        &format!("/api/v1/keys/{}", writer.key.id),
        &[("authorization", read.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, _, refused) = call(
        &app,
        "DELETE",
        &format!("/api/v1/keys/{}", reader.key.id),
        &[("authorization", read.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    for path in [
        "/api/v1/titles",
        "/api/v1/libraries",
        "/api/v1/downloads",
        "/api/v1/policy",
        "/api/v1/events",
        "/api/v1/events/stream",
        "/api/v1/keys",
        "/api/v1/openapi.json",
        "/api/v1/whoami",
        "/api/v1/no-such-route",
    ] {
        let (status, content_type, problem) = call(&app, "GET", path, &[], None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(content_type, "application/problem+json", "{path}");
        assert_eq!(problem["code"], "singularr.unauthorized", "{path}");
    }
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/releases/parse",
        &[],
        Some("{\"name\":\"x\"}"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/titles",
        &[("authorization", "Bearer mq_wrongwrongwrongwrong")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A key made before grants without `read` is known but not allowed; a signed-in stranger
    // likewise.
    let (status, _, problem) = call(
        &app,
        "GET",
        "/api/v1/titles",
        &[("authorization", &no_read)],
        None,
    )
    .await;
    assert_eq!(
        (status, problem["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("singularr.forbidden"))
    );
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/titles",
        &[("x-auth-request-email", "guest@example.com")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The owner's session and a read key both read.
    let (status, _, who) = call(
        &app,
        "GET",
        "/api/v1/whoami",
        &[("x-auth-request-email", "Owner@Example.com")],
        None,
    )
    .await;
    assert_eq!(
        (status, who["kind"].as_str()),
        (StatusCode::OK, Some("owner"))
    );
    let (status, _, who) = call(
        &app,
        "GET",
        "/api/v1/whoami",
        &[("authorization", &read)],
        None,
    )
    .await;
    assert_eq!(
        (status, who["name"].as_str()),
        (StatusCode::OK, Some("reader"))
    );
    let auth_read: [(&str, &str); 1] = [("authorization", &read)];
    let (status, _, titles) = call(
        &app,
        "GET",
        "/api/v1/titles?per_page=5000&page=0",
        &auth_read,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            titles["page"].as_i64(),
            titles["per_page"].as_i64(),
            titles["total"].as_i64()
        ),
        (Some(1), Some(200), Some(0))
    );
    for path in [
        "/api/v1/libraries",
        "/api/v1/overview",
        "/api/v1/downloads",
        "/api/v1/downloads/orphans",
        "/api/v1/policy",
        "/api/v1/metadata/providers",
        "/api/v1/events",
        "/api/v1/releases/shadow",
        "/api/v1/openapi.json",
    ] {
        let (status, _, body) = call(&app, "GET", path, &auth_read, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let (_, _, policy) = call(&app, "GET", "/api/v1/policy", &auth_read, None).await;
    assert_eq!(policy["source"], "builtin");
    assert_eq!(policy["policy"]["lanes"].as_array().unwrap().len(), 4);

    // What the interface design asked for beyond the first route list.
    assert!(health["engines"][0]["latency_ms_history"].is_array());
    for path in [
        "/api/v1/titles?has_uhd=true&edition=IMAX&sort=score&order=asc",
        "/api/v1/titles?sort=added&order=desc",
        "/api/v1/releases/shadow?disagree=true",
        "/api/v1/events?subject=title:1",
        "/api/v1/downloads",
        "/api/v1/downloads/orphans",
        "/api/v1/libraries",
        "/api/v1/metadata/providers",
    ] {
        let (status, _, body) = call(&app, "GET", path, &auth_read, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(
            body["total"].is_i64() || body["rows"]["total"].is_i64(),
            "{path} gives a total"
        );
    }
    let (_, _, about_key) = call(
        &app,
        "GET",
        &format!("/api/v1/events?subject=key:{}", reader.key.id),
        &auth_read,
        None,
    )
    .await;
    assert_eq!(about_key["total"], 0);
    let owner_record = get_ok(
        &app,
        &format!("/api/v1/events?subject=key:{}", reader.key.id),
    )
    .await;
    assert_eq!(owner_record["total"], 1);
    assert_eq!(owner_record["items"][0]["kind"], "key_created");
    let (status, _, _) = call(&app, "GET", "/api/v1/titles?sort=rating", &auth_read, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Parse and score.
    let (status, _, parsed) = call(
        &app,
        "POST",
        "/api/v1/releases/parse",
        &auth_read,
        Some("{\"name\":\"Movie.2004.1080p.BluRay.x265-QxR\"}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parsed["quality"], "Bluray-1080p");
    assert!(
        parsed["parsed"]["notes"]
            .as_array()
            .is_some_and(|n| !n.is_empty())
    );
    let (status, _, scored) = call(
        &app,
        "POST",
        "/api/v1/releases/score",
        &auth_read,
        Some("{\"name\":\"Movie.2004.1080p.BluRay.x265-QxR\",\"lane\":\"movies-hd\"}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(scored["verdict"]["score"], 100);
    assert_eq!(scored["decision"]["action"], "Grab");
    assert_eq!(
        scored["verdict"]["ladder_steps"], 5,
        "movies-hd has five steps"
    );
    assert_eq!(scored["verdict"]["rank"], 1);
    let (status, _, sim) = call(
        &app,
        "POST",
        "/api/v1/policy/simulate",
        &auth_read,
        Some(&serde_json::json!({ "policy": BUILTIN }).to_string()),
    )
    .await;
    assert_eq!((status, sim["changed"].as_i64()), (StatusCode::OK, Some(0)));

    // Malformed requests are problems too, not plain text.
    for (method, path, body) in [
        ("POST", "/api/v1/releases/parse", Some("{not json")),
        ("POST", "/api/v1/releases/parse", Some("{\"name\":\"\"}")),
        (
            "POST",
            "/api/v1/releases/score",
            Some("{\"name\":\"x\",\"lane\":\"no-such-lane\"}"),
        ),
        (
            "POST",
            "/api/v1/policy/simulate",
            Some("{\"policy\":\"this is not toml =\"}"),
        ),
        (
            "POST",
            "/api/v1/releases/shadow/parse",
            Some("{\"name\":\"x\",\"arr\":\"lidarr\"}"),
        ),
        ("GET", "/api/v1/titles?page=minus-one", None),
        ("GET", "/api/v1/titles?kind=album", None),
        ("GET", "/api/v1/releases/shadow?disagree=sometimes", None),
        ("GET", "/api/v1/metadata/compare", None),
        ("GET", "/api/v1/titles/abc", None),
    ] {
        let (status, content_type, problem) = call(&app, method, path, &auth_read, body).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{method} {path}: {problem}"
        );
        assert_eq!(content_type, "application/problem+json", "{method} {path}");
        assert!(problem["detail"].is_string(), "{method} {path}");
    }
    let (status, _, problem) = call(&app, "GET", "/api/v1/titles/424242", &auth_read, None).await;
    assert_eq!(
        (status, problem["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("singularr.not_found"))
    );
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/copies/424242/verdict",
        &auth_read,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // An arr that is not configured cannot be asked: a gateway problem, not a crash.
    let (status, _, problem) = call(
        &app,
        "POST",
        "/api/v1/releases/shadow/parse",
        &auth_read,
        Some("{\"name\":\"x\",\"arr\":\"radarr\"}"),
    )
    .await;
    assert_eq!(
        (status, problem["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("singularr.upstream"))
    );

    // Key management: the owner's alone. A key makes no key, a key granted every area neither,
    // and lists none; the owner creates and revokes.
    let (status, _, _) = call(&app, "GET", "/api/v1/keys", &auth_read, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/keys",
        &auth_read,
        Some("{\"name\":\"x\",\"grants\":[{\"area\":\"all\"}]}"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    // The shape of before grants is refused with a reason.
    let (status, _, old_shape) = call(
        &app,
        "POST",
        "/api/v1/keys",
        &session,
        Some("{\"name\":\"ci\",\"scopes\":[\"read\",\"admin\"]}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{old_shape}");
    let (status, _, created) = call(
        &app,
        "POST",
        "/api/v1/keys",
        &session,
        Some("{\"name\":\"ci\",\"grants\":[{\"area\":\"all\"}]}"),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(
        created["key"]["grants"],
        serde_json::json!([{"area": "all"}])
    );
    let secret = created["secret"].as_str().unwrap().to_string();
    let admin = format!("Bearer {secret}");
    for (method, path, body) in [
        ("GET", "/api/v1/keys".to_string(), None),
        ("GET", "/api/v1/keys/grants".to_string(), None),
        (
            "POST",
            "/api/v1/keys".to_string(),
            Some("{\"name\":\"wider\",\"grants\":[{\"area\":\"all\"}]}"),
        ),
        ("DELETE", format!("/api/v1/keys/{}", reader.key.id), None),
    ] {
        let (status, _, refused) =
            call(&app, method, &path, &[("authorization", &admin)], body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {refused}");
        assert_eq!(refused["code"], "singularr.forbidden", "{method} {path}");
    }
    let (status, _, keys) = call(&app, "GET", "/api/v1/keys", &session, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(keys["items"].as_array().unwrap().len(), 3);
    assert_eq!(keys["total"], 3);
    assert!(
        !keys.to_string().contains(&secret),
        "the list never shows a secret"
    );
    // The key made before grants without `read` is listed as one that cannot read.
    let listed = keys["items"].as_array().unwrap();
    let legacy = listed.iter().find(|k| k["id"] == writer.key.id).unwrap();
    assert_eq!(legacy["reads"], false);
    assert_eq!(
        legacy["grants"],
        serde_json::json!([{"area": "settings", "actions": {"singularr": ["settings"]}}])
    );
    let (status, _, grantable) = call(&app, "GET", "/api/v1/keys/grants", &session, None).await;
    assert_eq!(status, StatusCode::OK);
    let areas: Vec<&str> = grantable["areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["area"].as_str().unwrap())
        .collect();
    assert_eq!(
        areas,
        ["acquire", "processing", "library", "settings", "stats"]
    );
    let id = created["key"]["id"].as_i64().unwrap();
    let (status, _, _) = call(
        &app,
        "DELETE",
        &format!("/api/v1/keys/{id}"),
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/titles",
        &[("authorization", &admin)],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the revoked key stops working at once"
    );

    // The journal holds the key events and filters by kind.
    let (_, _, events) = call(
        &app,
        "GET",
        "/api/v1/events?kind=key_created,key_revoked&order=asc",
        &session,
        None,
    )
    .await;
    assert_eq!(events["total"], 4);
    assert_eq!(events["items"][0]["kind"], "key_created");
    assert_eq!(events["items"][3]["kind"], "key_revoked");
    assert_eq!(events["items"][3]["actor"], "user:owner@example.com");

    // The reference page is public and self-contained.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/docs")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    t.drop_db().await;
}

/// One answer as it left the server: its status, its headers and its bytes.
async fn answer_of(
    app: &axum::Router,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::builder().uri(path);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

#[tokio::test]
async fn a_long_answer_leaves_compressed_for_a_caller_that_takes_that() {
    use futures::StreamExt;
    use std::io::Read;
    let Some(t) = TestDb::new("compress").await else {
        return;
    };
    let app = routes::router(state(&t.pool, Journal::new()));
    let owner = ("x-auth-request-email", "owner@example.com");
    let long = "/api/v1/openapi.json";

    // The bytes as they are for a caller that does not ask.
    let (status, headers, plain) = answer_of(&app, long, &[owner]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("content-encoding").is_none(), "{headers:?}");
    assert!(plain.len() > 50_000, "{} bytes", plain.len());
    let document: serde_json::Value = serde_json::from_slice(&plain).unwrap();
    assert!(document["paths"].is_object());
    let (_, headers, same) = answer_of(&app, long, &[owner, ("accept-encoding", "identity")]).await;
    assert!(headers.get("content-encoding").is_none(), "{headers:?}");
    assert_eq!(same, plain);

    // gzip for a caller that takes it.
    let (status, headers, packed) =
        answer_of(&app, long, &[owner, ("accept-encoding", "gzip")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-encoding"], "gzip", "{headers:?}");
    assert!(
        headers["vary"]
            .to_str()
            .unwrap()
            .eq_ignore_ascii_case("accept-encoding")
    );
    assert_eq!(headers["content-type"], "application/json");
    assert!(packed.len() * 4 < plain.len(), "{} bytes", packed.len());
    let mut back = Vec::new();
    flate2::read::GzDecoder::new(&packed[..])
        .read_to_end(&mut back)
        .unwrap();
    assert_eq!(back, plain);

    // Brotli for a browser, which takes both.
    let (_, headers, packed) = answer_of(
        &app,
        long,
        &[owner, ("accept-encoding", "gzip, deflate, br, zstd")],
    )
    .await;
    assert_eq!(headers["content-encoding"], "br", "{headers:?}");
    assert!(packed.len() * 4 < plain.len(), "{} bytes", packed.len());
    let mut back = Vec::new();
    brotli::Decompressor::new(&packed[..], 4096)
        .read_to_end(&mut back)
        .unwrap();
    assert_eq!(back, plain);

    // A short answer gains nothing and travels as it is; so does a problem.
    let takes_both = ("accept-encoding", "gzip, br");
    let (status, headers, short) = answer_of(&app, "/api/v1/whoami", &[owner, takes_both]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("content-encoding").is_none(), "{headers:?}");
    let who: serde_json::Value = serde_json::from_slice(&short).unwrap();
    assert_eq!(who["kind"], "owner", "{who}");
    let (status, headers, problem) = answer_of(&app, "/api/v1/whoami", &[takes_both]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("content-encoding").is_none(), "{headers:?}");
    let problem: serde_json::Value = serde_json::from_slice(&problem).unwrap();
    assert_eq!(problem["code"], "singularr.unauthorized");

    // The event stream is never compressed: its frames leave as they are written.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events/stream")
                .header(owner.0, owner.1)
                .header(takes_both.0, takes_both.1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    assert!(
        res.headers().get("content-encoding").is_none(),
        "{:?}",
        res.headers()
    );
    let mut frames = res.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(10), frames.next())
        .await
        .expect("the stream opens at once")
        .expect("a first frame")
        .unwrap();
    let first = String::from_utf8(first.to_vec()).expect("the frame is text, not an encoding");
    assert!(first.starts_with("event: connected"), "{first}");
    t.drop_db().await;
}

/// A key granted acquire imports a download its manager refused and removes another: each an act
/// of the outbox with the key as its actor. A key narrowed to Radarr's `remove` removes and does
/// not import; one granted processing alone does neither. At read access the import is refused
/// for the owner and every key alike.
#[tokio::test]
async fn a_key_granted_acquire_imports_and_removes_a_download() {
    let Some(t) = TestDb::new("key_acquire").await else {
        return;
    };
    use serde_json::json;
    use singularr::core::outbound::Access;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    refused_in_queue(&t, &journal, &recorded).await;
    let radarr = |path: &str| format!("{RADARR}/api/v3{path}");
    recorded.answer(
        Method::Get,
        &radarr("/manualimport"),
        200,
        &fixture("radarr_manualimport.json"),
    );
    recorded.answer_body(
        Method::Post,
        &radarr("/command"),
        "ManualImport",
        201,
        r#"{"id": 900, "status": "queued"}"#,
    );
    let app = routes::router(st.clone());
    let (acquire, acquire_id) = granted(&st, "Assistant", vec![Grant::whole(Area::Acquire)]).await;
    let (remover, remover_id) = granted(
        &st,
        "Remover",
        vec![Grant::only(Area::Acquire, &[("radarr", &["remove"])])],
    )
    .await;
    let (processing, _) = granted(&st, "Processing", vec![Grant::whole(Area::Processing)]).await;
    let hash = REFUSED_HASH.to_ascii_lowercase();
    let import = format!("/api/v1/activity/queue/q-{hash}/import");
    let remove = format!("/api/v1/activity/queue/q-{hash}?blocklist=false");
    let acts_count = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM acts")
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };

    // Refused before anything is asked: no act is made.
    for (bearer, path, method) in [
        (&processing, &import, "POST"),
        (&processing, &remove, "DELETE"),
        (&remover, &import, "POST"),
    ] {
        let (status, _, refused) = call(
            &app,
            method,
            path,
            &[("authorization", bearer.as_str())],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {refused}");
        assert_eq!(refused["code"], "singularr.forbidden", "{refused}");
    }
    assert_eq!(acts_count().await, 0);

    recorded.answer(Method::Get, &radarr("/moviefile?movieId=4806"), 200, "[]");
    recorded.answer(
        Method::Get,
        &radarr("/config/naming"),
        200,
        &fixture("radarr_naming.json"),
    );
    let mut candidates: serde_json::Value =
        serde_json::from_str(&fixture("radarr_manualimport.json")).unwrap();
    let mut extended = candidates[0].clone();
    extended["path"] = json!("/downloads/The.Devil.Wears.Prada.2006.Unrated.Extended.mkv");
    candidates.as_array_mut().unwrap().push(extended);
    recorded.answer(
        Method::Get,
        &radarr("/manualimport"),
        200,
        &candidates.to_string(),
    );
    let auth = [("authorization", acquire.as_str())];
    let options_path = format!("{import}-options");
    let (status, _, choices) = call(&app, "GET", &options_path, &auth, None).await;
    assert_eq!(status, StatusCode::OK, "{choices}");
    let choices = choices.as_array().unwrap();
    assert_eq!(choices.len(), 2);
    let cut = choices
        .iter()
        .find(|o| o["edition"] == "Unrated Extended")
        .unwrap();
    assert!(cut["fileName"].as_str().unwrap().ends_with(".Extended.mkv"));
    let chosen = format!("{import}?selection={}", cut["selection"].as_str().unwrap());
    for ambiguous in [&import, &format!("{import}?selection=stale")] {
        let (status, _, _) = call(&app, "POST", ambiguous, &auth, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert_eq!(acts_count().await, 0);
    // A file changed in Radarr after preview. No command may use the old choice.
    recorded.answer(Method::Get, &radarr("/moviefile?movieId=4806"), 200,
        r#"[{"id":991,"movieId":4806,"relativePath":"Film (2006) {edition-Unrated}.mkv","size":3000}]"#);
    let (status, _, _) = call(&app, "POST", &chosen, &auth, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(acts_count().await, 0);
    recorded.answer(Method::Get, &radarr("/moviefile?movieId=4806"), 200, "[]");
    let acts_running = acts_runtime(&st);
    let (status, _, imported) = call(
        &app,
        "POST",
        &chosen,
        &[("authorization", acquire.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(
        (&imported["act"], &imported["command"]),
        (&json!("import"), &json!(900))
    );
    let (status, _, removed) = call(
        &app,
        "DELETE",
        &remove,
        &[("authorization", remover.as_str())],
        None,
    )
    .await;
    acts_running.stop().await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["act"], "remove");
    let actor_of = |id: &serde_json::Value| {
        let pool = t.pool.clone();
        let id = id.as_i64().unwrap();
        async move {
            singularr::core::outbox::act(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .actor
        }
    };
    assert_eq!(
        actor_of(&imported["act_id"]).await,
        format!("key:{acquire_id}:Assistant")
    );
    assert_eq!(
        actor_of(&removed["act_id"]).await,
        format!("key:{remover_id}:Remover")
    );
    assert!(
        actors_of(&t.pool, "act_requested")
            .await
            .contains(&format!("key:{remover_id}:Remover"))
    );
    let sent = acts_sent(&recorded);
    assert!(
        sent.iter().any(|(m, at, body)| *m == Method::Post
            && at == "/api/v3/command"
            && body.as_ref().is_some_and(|b| b["name"] == "ManualImport")),
        "{sent:?}"
    );
    assert!(
        sent.iter()
            .any(|(m, at, _)| *m == Method::Delete && at.starts_with("/api/v3/queue/")),
        "{sent:?}"
    );

    // At read access the import is refused for the owner and every key alike.
    st.engines
        .access
        .set(
            &t.pool,
            &journal,
            "user:owner@example.com",
            "radarr",
            Access::Read,
        )
        .await
        .unwrap();
    let before = recorded.calls_sent().len();
    for headers in [
        vec![("x-auth-request-email", "owner@example.com")],
        vec![("authorization", acquire.as_str())],
    ] {
        let (status, _, refused) = call(&app, "POST", &import, &headers, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "singularr.not_allowed", "{refused}");
    }
    assert_eq!(recorded.calls_sent().len(), before, "nothing was sent");
    t.drop_db().await;
}

/// Every route that is not a plain read, through the router with a database: the owner passes
/// the gate, a key granted the route's area passes it, a key granted every other area is refused
/// 403 `singularr.forbidden`; for Singularr's own change, a key whose grant of the area names
/// another change is refused, one that names this change passes. The keys' routes refuse a key
/// granted every area. (Past the gate a route answers what its request is worth: a 400, a 404, a
/// 409; never the gate's 403.)
#[tokio::test]
async fn every_route_that_is_not_a_plain_read_holds_its_gate() {
    let Some(t) = TestDb::new("key_gates").await else {
        return;
    };
    use singularr::api::gates::{CHANGES, Does, GATES, OWNER_ONLY};
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone());
    let app = routes::router(st.clone());
    let refused_by_gate = |status: StatusCode, problem: &serde_json::Value| {
        status == StatusCode::FORBIDDEN && problem["code"] == "singularr.forbidden"
    };
    let owner = [("x-auth-request-email", "owner@example.com")];
    let (everything, _) = granted(&st, "everything", vec![Grant::whole(Area::All)]).await;
    let mut walked = 0;
    for g in GATES {
        let path = filled(&format!("/api/v1{}", g.path));
        let method = g.method.to_ascii_uppercase();
        let body = (!matches!(g.method, "get" | "delete")).then_some("{}");
        let (without, _) = granted(&st, "without", all_but(g.areas)).await;
        let (with, _) = granted(&st, "with", vec![Grant::whole(g.areas[0])]).await;
        let (status, _, problem) = call(
            &app,
            &method,
            &path,
            &[("authorization", without.as_str())],
            body,
        )
        .await;
        assert!(
            refused_by_gate(status, &problem),
            "{method} {path}: {status} {problem}"
        );
        for (who, headers) in [
            ("the owner", owner.to_vec()),
            (
                "a key granted the area",
                vec![("authorization", with.as_str())],
            ),
            (
                "a key granted every area",
                vec![("authorization", everything.as_str())],
            ),
        ] {
            let (status, _, problem) = call(&app, &method, &path, &headers, body).await;
            assert!(
                !refused_by_gate(status, &problem),
                "{method} {path} refused {who}: {problem}"
            );
        }
        if let Does::Change(change) = g.does {
            // A key narrowed to another of Singularr's changes of the area is refused; in an area
            // with one change (acquire's `imports`), a key narrowed to the area's reads alone.
            let other = CHANGES
                .iter()
                .find(|(a, id, _)| *a == g.areas[0] && *id != change)
                .map(|(_, id, _)| *id);
            let narrowing = match other {
                Some(other) => Grant::only(g.areas[0], &[(SINGULARR, &[other])]),
                None => Grant::only(g.areas[0], &[]),
            };
            let (narrowed, _) = granted(&st, "narrowed", vec![narrowing]).await;
            let (status, _, problem) = call(
                &app,
                &method,
                &path,
                &[("authorization", narrowed.as_str())],
                body,
            )
            .await;
            assert!(
                refused_by_gate(status, &problem),
                "{method} {path}: {problem}"
            );
            let (named, _) = granted(
                &st,
                "named",
                vec![Grant::only(g.areas[0], &[(SINGULARR, &[change])])],
            )
            .await;
            let (status, _, problem) = call(
                &app,
                &method,
                &path,
                &[("authorization", named.as_str())],
                body,
            )
            .await;
            assert!(
                !refused_by_gate(status, &problem),
                "{method} {path}: {problem}"
            );
        }
        walked += 1;
    }
    assert_eq!(walked, GATES.len());
    for (method, path) in OWNER_ONLY {
        let path = filled(&format!("/api/v1{path}"));
        let method = method.to_ascii_uppercase();
        let body =
            (method == "POST").then_some(r#"{"name": "wider", "grants": [{"area": "all"}]}"#);
        let (status, _, problem) = call(
            &app,
            &method,
            &path,
            &[("authorization", everything.as_str())],
            body,
        )
        .await;
        assert!(
            refused_by_gate(status, &problem),
            "{method} {path}: {problem}"
        );
        let (status, _, problem) = call(&app, &method, &path, &owner, body).await;
        assert!(
            !refused_by_gate(status, &problem),
            "{method} {path}: {problem}"
        );
    }
    t.drop_db().await;
}

/// Migration 0036 gives each stored key exactly what it could do: `library` the library area,
/// `settings` the installation's settings and the owners' addresses, `admin` both (not the keys
/// any more), `acquire` nothing, `read` the reads. A key without `read` stays refused.
#[tokio::test]
async fn the_grants_migration_keeps_what_each_key_could_do() {
    let Some(t) = TestDb::bare("m0036").await else {
        return;
    };
    use singularr::core::model::{Need, SAVE_SETTINGS};
    db::MIGRATOR
        .run_to(35, &t.pool)
        .await
        .expect("the migrations before 0036 apply");
    let stored: [(&str, &[&str]); 7] = [
        ("reader", &["read"]),
        ("librarian", &["read", "library"]),
        ("setup", &["read", "settings"]),
        ("admin", &["read", "admin"]),
        ("only-admin", &["admin"]),
        ("grabber", &["read", "acquire"]),
        ("no-read", &["settings"]),
    ];
    let mut secrets = BTreeMap::new();
    for (n, (name, scopes)) in stored.iter().enumerate() {
        let secret = format!("mq_{n:08}{}", "0123456789abcdef".repeat(3));
        let prefix = auth::key_prefix(&secret).unwrap().to_string();
        sqlx::query(
            "INSERT INTO api_keys (name, prefix, sha256, scopes, created_by)
             VALUES ($1, $2, $3, $4, 'user:owner@example.com')",
        )
        .bind(name)
        .bind(&prefix)
        .bind(auth::sha256_hex(&secret))
        .bind(scopes.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .execute(&t.pool)
        .await
        .unwrap();
        secrets.insert(*name, secret);
    }
    db::migrate(&t.pool).await.expect("0036 applies");
    let grants: BTreeMap<String, serde_json::Value> =
        sqlx::query_as::<_, (String, serde_json::Value)>("SELECT name, grants FROM api_keys")
            .fetch_all(&t.pool)
            .await
            .unwrap()
            .into_iter()
            .collect();
    let settings = serde_json::json!({"area": "settings", "actions": {"singularr": ["settings"]}});
    let library = serde_json::json!({"area": "library"});
    assert_eq!(grants["reader"], serde_json::json!([]));
    assert_eq!(grants["librarian"], serde_json::json!([library]));
    assert_eq!(grants["setup"], serde_json::json!([settings]));
    assert_eq!(grants["admin"], serde_json::json!([library, settings]));
    assert_eq!(grants["grabber"], serde_json::json!([]));
    assert_eq!(grants["no-read"], serde_json::json!([settings]));
    let owners = singularr::core::identity::Allowlist::parse("owner@example.com");
    let caller = |name: &str| {
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            "authorization",
            format!("Bearer {}", secrets[name]).parse().unwrap(),
        );
        let pool = t.pool.clone();
        let owners = owners.clone();
        async move { auth::identify(&h, &pool, &owners).await }
    };
    let scans = Need::change(Area::Library, "scans");
    let access = Need::change(Area::Settings, "access");
    let grab = Need::act(Area::Acquire, "radarr", "grab");
    let reader = caller("reader").await.unwrap();
    assert!(!reader.allows(scans) && !reader.allows(SAVE_SETTINGS));
    let librarian = caller("librarian").await.unwrap();
    assert!(librarian.allows(scans) && !librarian.allows(SAVE_SETTINGS));
    let setup = caller("setup").await.unwrap();
    assert!(setup.allows(SAVE_SETTINGS) && setup.allows(Need::read(Area::Settings)));
    assert!(!setup.allows(access) && !setup.allows(scans));
    let admin = caller("admin").await.unwrap();
    let only_admin = caller("only-admin").await.unwrap();
    assert!(only_admin.may(SAVE_SETTINGS).is_ok());
    assert_eq!(grants["only-admin"], grants["admin"]);
    assert!(admin.allows(scans) && admin.allows(SAVE_SETTINGS) && !admin.allows(access));
    assert!(admin.owner_only("API keys").is_err());
    let grabber = caller("grabber").await.unwrap();
    assert!(!grabber.allows(grab) && !grabber.allows(Need::read(Area::Acquire)));
    assert!(matches!(
        caller("no-read").await,
        Err(AppError::Forbidden(_))
    ));
    t.drop_db().await;
}

#[tokio::test]
async fn readers_get_a_private_journal_and_invalid_grants_remain_revocable() {
    let Some(t) = TestDb::new("private_grants").await else {
        return;
    };
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone());
    let app = routes::router(st.clone());
    let (reader, _) = granted(&st, "Reading key", vec![]).await;
    let (other, id) = granted(&st, "Other program", vec![]).await;
    let stats = granted(&st, "Stats reader", vec![Grant::whole(Area::Stats)])
        .await
        .0;
    let mut tx = journal.begin(&t.pool).await.unwrap();
    tx.append_one(singularr::core::journal::event(
        "test_activity",
        "library",
        1,
        "user:owner@example.com",
        serde_json::json!({}),
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    for url in ["/api/v1/people", "/api/v1/events", "/api/v1/journal"] {
        let (status, _, value) = call(&app, "GET", url, &[("authorization", &reader)], None).await;
        assert_eq!(status, StatusCode::OK, "{url}: {value}");
        assert!(!value.to_string().contains("Other program"), "{url}");
        assert!(!value.to_string().contains("owner@example.com"), "{url}");
    }
    for url in [
        "/api/v1/events?actor=user%3Aowner%40example.com",
        "/api/v1/journal?q=owner%40example.com",
    ] {
        let (status, _, value) = call(&app, "GET", url, &[("authorization", &reader)], None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!value.to_string().contains("test_activity"), "{url}");
    }
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/stats/plays?sort=address",
        &[("authorization", &stats)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    sqlx::query("UPDATE api_keys SET grants = $2 WHERE id = $1")
        .bind(id)
        .bind(serde_json::json!([{"area":"future_area"}]))
        .execute(&t.pool)
        .await
        .unwrap();
    let keys = auth::list_keys(&t.pool).await.unwrap();
    assert!(keys.iter().any(|key| key.id == id && !key.grants_valid));
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/whoami",
        &[("authorization", &other)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let owner = Caller::Owner {
        email: "owner@example.com".to_string(),
    };
    assert!(
        auth::revoke_key(&t.pool, &journal, &owner, id)
            .await
            .unwrap()
            .revoked_at
            .is_some()
    );
    t.drop_db().await;
}

#[tokio::test]
async fn revoking_a_reader_ends_its_open_event_stream() {
    use futures::StreamExt;
    let Some(t) = TestDb::new("stream_revoke").await else {
        return;
    };
    let journal = Journal::new();
    let st = state(&t.pool, journal.clone());
    let (token, id) = granted(&st, "Events", vec![]).await;
    let response = routes::router(st)
        .oneshot(
            Request::builder()
                .uri("/api/v1/events/stream")
                .header("authorization", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut frames = response.into_body().into_data_stream();
    let connected = frames.next().await.unwrap().unwrap();
    assert!(
        std::str::from_utf8(&connected)
            .unwrap()
            .contains("connected")
    );
    auth::revoke_key(
        &t.pool,
        &journal,
        &Caller::Owner {
            email: "owner@example.com".into(),
        },
        id,
    )
    .await
    .unwrap();
    let final_frame = tokio::time::timeout(std::time::Duration::from_secs(3), frames.next())
        .await
        .expect("revocation ends the stream");
    assert!(final_frame.is_none());
    drop(frames);
    t.drop_db().await;
}

#[tokio::test]
async fn delegated_replacement_rechecks_the_removal_grant_in_storage() {
    use singularr::core::{model::Need, outbox::Outbox};
    let Some(t) = TestDb::new("replace_grants").await else {
        return;
    };
    let journal = Journal::new();
    let worker = tdarr_worker(&t, &journal, &Recorded::new()).await;
    let (_, id) = granted(
        &worker,
        "Writer",
        vec![Grant::only(
            Area::Processing,
            &[("tdarr", &["flow-write", "library-write"])],
        )],
    )
    .await;
    let actor = format!("key:{id}:Writer");
    for (write, remove) in [
        ("flow-write", "flow-remove"),
        ("library-write", "library-remove"),
    ] {
        assert!(
            Outbox::key_hold(&t.pool, &actor, Need::act(Area::Processing, "tdarr", write))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            Outbox::key_hold(
                &t.pool,
                &actor,
                Need::act(Area::Processing, "tdarr", remove)
            )
            .await
            .unwrap()
            .is_some()
        );
    }
    t.drop_db().await;
}
