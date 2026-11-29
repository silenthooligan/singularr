use super::*;
use axum::Router;
use serde_json::{Value, json};
use singularr::core::outbound::Access;
use singularr::requests::store as rs;

const TMDB: i64 = 95501;
const DOWNLOAD: &str = "exact_job_1";
const SOURCE: &str = "/incoming/Only.S01E08.mkv";

async fn session(pool: &PgPool, account: i64) -> String {
    let token = singularr::face::session::new_token();
    rs::insert_session(
        pool,
        &singularr::face::session::token_sha256(&token),
        account,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    token
}

async fn intent(face: &PgPool, token: &str, episode: Option<i32>) -> i64 {
    rs::insert_intent(
        face,
        token,
        &rs::IntentWrite {
            kind: "show",
            tmdb_id: TMDB,
            seasons: &[1],
            episode_number: episode,
            title: Some("Example series"),
            year: Some(2026),
        },
    )
    .await
    .unwrap();
    rs::face_my_requests(face, token)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.source == "intent" && r.tmdb_id == Some(TMDB) && r.episode_number == episode)
        .unwrap()
        .id
}

fn record_plex(read: &Recorded, index: i32) {
    let item = json!({"type":"episode","ratingKey":"88","grandparentRatingKey":"70","parentIndex":1,"index":index});
    let mut held = item.clone();
    held["Media"] = json!([{"Part":[{"exists":1,"accessible":1,"size":5000,"key":"/library/parts/88/file.mkv"}]}]);
    for (path, body) in [
        (
            "/library/sections",
            json!({"Directory":[{"key":"2","type":"show"}]}),
        ),
        (
            "/library/sections/2/all?",
            json!({"size":1,"totalSize":1,"Metadata":[{"type":"show","ratingKey":"70","Guid":[{"id":format!("tmdb://{TMDB}")}]}]}),
        ),
        (
            "/library/metadata/70/allLeaves?",
            json!({"size":1,"totalSize":1,"Metadata":[item]}),
        ),
        (
            "/library/metadata/88?checkFileAvailability=1",
            json!({"size":1,"Metadata":[held]}),
        ),
    ] {
        read.answer(
            Method::Get,
            &format!("{PLEX}{path}"),
            200,
            &json!({"MediaContainer":body}).to_string(),
        );
    }
}

fn offer(file: &str) -> Value {
    json!([{"path":file,"size":5000,"series":{"id":7},"seasonNumber":1,
    "episodes":[{"id":71,"seriesId":7,"seasonNumber":1}],"quality":{"quality":{"id":2}},"languages":[],
    "releaseType":"singleEpisode","downloadId":DOWNLOAD,"rejections":[]}])
}

fn record_sonarr_episode(read: &Recorded) {
    let ep = json!({"id":71,"seriesId":7,"seasonNumber":1,"episodeNumber":8,"hasFile":false,"episodeFileId":0});
    for (path, body) in [
        (
            "/series",
            json!([{"id":7,"tmdbId":TMDB,"title":"Example series"}]),
        ),
        ("/episode?seriesId=7", json!([ep])),
        (
            "/queue?",
            json!({"totalRecords":1,"records":[{"id":31,"seriesId":7,"episodeId":71,"downloadId":DOWNLOAD,
                "title":"Example.S01E08","protocol":"torrent","status":"completed"}]}),
        ),
        ("/manualimport?downloadId=", offer(SOURCE)),
    ] {
        read.answer(
            Method::Get,
            &format!("{SONARR}/api/v3{path}"),
            200,
            &body.to_string(),
        );
    }
    read.answer(
        Method::Post,
        &format!("{SONARR}/api/v3/command"),
        201,
        r#"{"id":77}"#,
    );
    read.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/command/77"),
        200,
        r#"{"id":77,"status":"completed"}"#,
    );
}

fn services(t: &TestDb, read: &Arc<Recorded>, sonarr: bool, grant: Option<&str>) -> AppState {
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration("plex", PLEX, singularr::engines::plex::calls())
        .unwrap();
    allow
        .allow_integration(
            "sonarr",
            SONARR,
            singularr::engines::arr::calls(ArrKind::Sonarr),
        )
        .unwrap();
    let mut env = vec![
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", "recorded-token"),
        ("SINGULARR_SYNC_ENABLED", "true"),
    ];
    if sonarr {
        env.push(("SONARR_API_KEY", "recorded-manager"));
    }
    if let Some(access) = grant {
        env.push(("SONARR_ACCESS", access));
    }
    state_over(
        &t.pool,
        Journal::new(),
        &env,
        &Outbound::with_transport(allow, read.clone()),
    )
}

async fn request(
    app: &Router,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let (s, _, v) = call(
        app,
        method,
        path,
        &[("x-auth-request-email", "owner@example.com")],
        body,
    )
    .await;
    (s, v)
}

#[tokio::test]
async fn episode_workflow_outbox_keeps_one_file_and_only_plex_can_mark_it_available() {
    let Some(t) = TestDb::new("episode_fulfillment").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let viewer = session(&face, 1_000_007).await;
    let stranger = session(&face, 1_000_009).await;
    let id = intent(&face, &viewer, Some(8)).await;
    let whole = intent(&face, &viewer, None).await;
    let other = intent(&face, &stranger, Some(9)).await;
    let read = Recorded::new();
    record_plex(&read, 9);
    record_sonarr_episode(&read);
    let st = services(&t, &read, true, Some("act"));
    let second = services(&t, &read, true, Some("act"));
    let (key, _) = granted(&st, "Episode check", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(st.clone());
    let peer = routes::router(second);
    let url = format!("/api/v1/requests/intents/{id}/episode");
    let approve = format!("{url}/approve");
    let select = format!("{url}/import");
    let verify = format!("{url}/verify");
    let body = json!({"downloadId":DOWNLOAD}).to_string();
    for (method, path, input) in [
        ("GET", url.as_str(), None),
        ("POST", &approve, None),
        ("POST", &select, Some(body.as_str())),
        ("POST", &verify, None),
    ] {
        assert_eq!(
            call(&app, method, path, &[], input).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(
                &app,
                method,
                path,
                &[("authorization", key.as_str())],
                input
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        request(
            &app,
            "GET",
            &format!("/api/v1/requests/intents/{whole}/episode"),
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(&app, "POST", &select, Some(&body)).await.0,
        StatusCode::CONFLICT
    );
    let (_, requested) = request(&app, "GET", &url, None).await;
    assert_eq!(requested["state"], "requested");
    let (one, two) = tokio::join!(
        request(&app, "POST", &approve, None),
        request(&peer, "POST", &approve, None)
    );
    assert_eq!(one.0, StatusCode::OK, "{}", one.1);
    assert_eq!(one, two);
    assert_eq!(
        one.1["candidates"],
        json!([{"downloadId":DOWNLOAD,"name":"Example.S01E08"}])
    );
    assert_eq!(
        request(&app, "POST", &select, Some(r#"{"downloadId":"different"}"#))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (queued, replay) = tokio::join!(
        request(&app, "POST", &select, Some(&body)),
        request(&peer, "POST", &select, Some(&body))
    );
    assert_eq!(queued.0, StatusCode::OK, "{}", queued.1);
    assert_eq!(queued.1["state"], "importing");
    assert_eq!(queued, replay);
    let act = queued.1["actId"].as_i64().unwrap();
    let outbox = st.outbox();
    outbox.send(act).await.unwrap();
    outbox.send(act).await.unwrap();
    let calls = acts_sent(&read);
    assert_eq!(calls.len(), 1, "{calls:?}");
    let files = calls[0].2.as_ref().unwrap()["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["episodeIds"], json!([71]));
    assert_eq!(files[0]["path"], SOURCE);
    assert_eq!(
        request(&app, "GET", &url, None).await.1["state"],
        "importing"
    );
    assert_eq!(
        request(&app, "POST", &verify, None).await.1["state"],
        "importing",
        "A neighboring Plex episode cannot fulfill it"
    );

    let added = chrono::Utc::now() + chrono::Duration::milliseconds(100);
    read.answer(Method::Get,&format!("{SONARR}/api/v3/episode?seriesId=7"),200,
        &json!([{"id":71,"seriesId":7,"seasonNumber":1,"episodeNumber":8,"hasFile":true,"episodeFileId":81}]).to_string());
    read.answer(Method::Get,&format!("{SONARR}/api/v3/episodefile?seriesId=7"),200,
        &json!([{"id":81,"seriesId":7,"seasonNumber":1,"dateAdded":added,"size":5000,"relativePath":"S01E08.mkv"}]).to_string());
    read.answer(Method::Get,&format!("{SONARR}/api/v3/history?"),200,
        &json!({"totalRecords":1,"records":[{"eventType":"downloadFolderImported","seriesId":7,"episodeId":71,
                "downloadId":DOWNLOAD,"date":added,"data":{"fileId":"81","droppedPath":SOURCE}}]}).to_string());
    outbox.confirm(act, 1, 1).await.unwrap();
    assert_eq!(
        request(&app, "GET", &url, None).await.1["state"],
        "awaitingPlex"
    );
    assert_eq!(
        rs::face_my_requests(&face, &viewer)
            .await
            .unwrap()
            .iter()
            .find(|r| r.id == id && r.source == "intent")
            .unwrap()
            .status,
        "awaitingPlex"
    );
    assert!(
        !rs::face_my_requests(&face, &stranger)
            .await
            .unwrap()
            .iter()
            .any(|r| r.source == "intent" && r.id == id)
    );
    record_plex(&read, 8);
    let verified = request(&app, "POST", &verify, None).await;
    assert_eq!(verified.0, StatusCode::OK, "{}", verified.1);
    assert_eq!(verified.1["state"], "available");
    assert_eq!(
        request(&app, "POST", &verify, None).await.1["state"],
        "available"
    );
    assert_eq!(
        request(&app, "POST", &select, Some(&body)).await.1["actId"],
        act
    );
    assert_eq!(acts_sent(&read).len(), 1);
    let own = rs::face_my_requests(&face, &viewer).await.unwrap();
    assert_eq!(
        own.iter()
            .find(|r| r.id == id && r.source == "intent")
            .unwrap()
            .status,
        "available"
    );
    assert!(!own.iter().any(|r| r.id == other && r.source == "intent"));
    for name in ["episode_fulfillments", "episode_fulfillment_facts", "acts"] {
        assert!(denied(
            &sqlx::query(sqlx::AssertSqlSafe(format!("SELECT 1 FROM {name}")))
                .execute(&face)
                .await
                .unwrap_err()
        ));
    }
    let page = request(
        &app,
        "GET",
        "/api/v1/requests/intents?scope=episode&per_page=1",
        None,
    )
    .await
    .1;
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["id"], other);
    let events = kinds(&t.pool, 0).await;
    assert_eq!(count(&events, "episode_request_approved"), 1);
    assert_eq!(count(&events, "episode_import_requested"), 1);
    assert_eq!(count(&events, "episode_plex_checked"), 1);
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn episode_workflow_fails_closed_after_revocation_or_a_changed_file_and_can_verify_without_sonarr()
 {
    let Some(t) = TestDb::new("episode_access").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let viewer = session(&face, 1_000_007).await;
    let id = intent(&face, &viewer, Some(8)).await;
    let read = Recorded::new();
    record_plex(&read, 8);
    record_sonarr_episode(&read);
    let st = services(&t, &read, true, None);
    let grant = st
        .engines
        .access
        .set_actions(
            &t.pool,
            &st.journal,
            "owner",
            "sonarr",
            &[("import".to_owned(), Access::Act)],
        )
        .await;
    assert!(grant.is_ok());
    let app = routes::router(st.clone());
    let base = format!("/api/v1/requests/intents/{id}/episode");
    assert_eq!(
        request(&app, "POST", &format!("{base}/approve"), None)
            .await
            .0,
        StatusCode::OK
    );
    let select = format!("{base}/import");
    let body = json!({"downloadId":DOWNLOAD}).to_string();
    // Other replica revoked access but the local in-memory outbound switch still permits writes.
    sqlx::query("UPDATE integration_access SET access='read' WHERE integration='sonarr' AND action='import'").execute(&t.pool).await.unwrap();
    assert_eq!(
        request(&app, "POST", &select, Some(&body)).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "UPDATE integration_access SET access='act' WHERE integration='sonarr' AND action='import'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let queued = request(&app, "POST", &select, Some(&body)).await;
    assert_eq!(queued.0, StatusCode::OK, "{}", queued.1);
    let act = queued.1["actId"].as_i64().unwrap();
    sqlx::query("UPDATE integration_access SET access='read' WHERE integration='sonarr' AND action='import'").execute(&t.pool).await.unwrap();
    st.outbox().send(act).await.unwrap();
    assert!(acts_sent(&read).is_empty());
    let retry = request(&app, "POST", &select, Some(&body)).await;
    assert_eq!(retry.1["state"], "approved");
    assert_eq!(retry.1["actId"], act);
    assert!(retry.1["issue"].is_string());

    let viewer2 = session(&face, 1_000_009).await;
    let other = intent(&face, &viewer2, Some(8)).await;
    let otherbase = format!("/api/v1/requests/intents/{other}/episode");
    let env_only = services(&t, &read, true, Some("act"));
    let otherapp = routes::router(env_only.clone());
    request(&otherapp, "POST", &format!("{otherbase}/approve"), None).await;
    let otheract = request(
        &otherapp,
        "POST",
        &format!("{otherbase}/import"),
        Some(&body),
    )
    .await
    .1["actId"]
        .as_i64()
        .unwrap();
    read.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/manualimport?downloadId="),
        200,
        &offer("/incoming/wrong.mkv").to_string(),
    );
    env_only.outbox().send(otheract).await.unwrap();
    assert!(acts_sent(&read).is_empty());
    assert_eq!(
        request(&otherapp, "GET", &otherbase, None).await.1["state"],
        "approved"
    );

    let native = routes::router(services(&t, &read, false, None));
    let accepted = request(&native, "POST", &format!("{base}/verify"), None).await;
    assert_eq!(accepted.1["state"], "available", "{}", accepted.1);
    // Disconnecting/replacing Plex invalidates that server's durable observation.
    sqlx::query("UPDATE plex_runtime SET revision=revision+1 WHERE singleton")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        request(&native, "GET", &base, None).await.1["state"],
        "approved"
    );
    assert!(acts_sent(&read).is_empty());
    drop_role(t, &role, face).await;
}
