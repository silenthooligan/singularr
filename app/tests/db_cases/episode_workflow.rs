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
            episode_tmdb_id: episode.map(|n| 81000 + i64::from(n)),
            episode_tvdb_id: episode.map(|n| 91000 + i64::from(n)),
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
    let item = json!({"type":"episode","ratingKey":"88","grandparentRatingKey":"70","parentIndex":1,"index":index,"Guid":[{"id":format!("tmdb://{}",81000+index)},{"id":format!("tvdb://{}",91000+index)}]});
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
    let ep = json!({"id":71,"seriesId":7,"seasonNumber":1,"episodeNumber":8,"tvdbId":91008,"hasFile":false,"episodeFileId":0});
    for (path, body) in [
        (
            "/series",
            json!([{"id":7,"tmdbId":TMDB,"title":"Example series"}]),
        ),
        ("/episode?seriesId=7", json!([ep])),
        (
            "/queue?",
            json!({"totalRecords":1,"records":[{"id":31,"seriesId":7,"episodeId":71,"downloadId":DOWNLOAD,
                "title":"Example.S01E08","protocol":"torrent","status":"completed","trackedDownloadState":"importPending"}]}),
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

fn services(
    t: &TestDb,
    read: Arc<dyn singularr::core::outbound::Transport>,
    sonarr: bool,
    grant: Option<&str>,
) -> AppState {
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

async fn catalog_episode(pool: &PgPool) {
    sqlx::query("INSERT INTO libraries(id,name) VALUES('fixture-held','Fixture library')")
        .execute(pool)
        .await
        .unwrap();
    let tid: i64 = sqlx::query_scalar(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
        VALUES('show:held-ep','show',$1,'Example series','example series') RETURNING id",
    )
    .bind(TMDB)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
        season_number,episode_numbers,relative_path,release_name,name_source,parsed,held)
        VALUES($1,'fixture-held','sonarr',7,81,1,'{8}','only.mkv','held','scene','{}','{}')",
    )
    .bind(tid)
    .execute(pool)
    .await
    .unwrap();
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
    let st = services(&t, read.clone(), true, Some("act"));
    let second = services(&t, read.clone(), true, Some("act"));
    let (key, _) = granted(
        &st,
        "Episode check",
        vec![Grant::whole(Area::Acquire), Grant::whole(Area::Library)],
    )
    .await;
    let app = routes::router(st.clone());
    let peer = routes::router(second);
    let url = format!("/api/v1/requests/intents/{id}/episode");
    let approve = format!("{url}/approve");
    let select = format!("{url}/import");
    let verify = format!("{url}/verify");
    let invalid = json!({"downloadId":DOWNLOAD,"selection":"0".repeat(64)}).to_string();
    for (method, path, input) in [
        ("GET", url.as_str(), None),
        ("POST", &approve, None),
        ("POST", &select, Some(invalid.as_str())),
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
        request(&app, "POST", &select, Some(&invalid)).await.0,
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
    let choices = one.1["candidates"].as_array().unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0]["downloadId"], DOWNLOAD);
    assert_eq!(choices[0]["name"], "Example.S01E08");
    let selection = choices[0]["selection"].as_str().unwrap();
    assert_eq!(selection.len(), 64);
    let body = json!({"downloadId":DOWNLOAD,"selection":selection}).to_string();
    let different = json!({"downloadId":"different","selection":selection}).to_string();
    assert_eq!(
        request(&app, "POST", &select, Some(&different)).await.0,
        StatusCode::CONFLICT
    );
    read.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/manualimport?downloadId="),
        200,
        &offer("/incoming/changed.mkv").to_string(),
    );
    assert_eq!(
        request(&app, "POST", &select, Some(&body)).await.0,
        StatusCode::CONFLICT
    );
    record_sonarr_episode(&read);
    // An ordinary Queue import and a selected episode share one physical download lock.
    let outbox = st.outbox();
    let native = singularr::engines::EpisodeIdentity {
        tmdb_id: TMDB,
        season: 1,
        episode: 8,
        tmdb_episode_id: Some(81008),
        tvdb_episode_id: Some(91008),
    };
    let mut offers = singularr::acquire::episode::candidates(&st.engines, native)
        .await
        .unwrap();
    let candidate = offers.pop().unwrap();
    let uppercase = DOWNLOAD.to_ascii_uppercase();
    let mut normal = singularr::acquire::acts::import(
        "sonarr",
        "Sonarr",
        None,
        singularr::acquire::acts::DownloadRef {
            hash: &uppercase,
            name: "general import",
        },
        &[candidate.file],
        candidate.mode,
        "user:owner@example.com",
    );
    normal.key = "api:owner:regular-import".into();
    let mut tx = st.journal.begin(&t.pool).await.unwrap();
    let ordinary = outbox.enqueue(&mut tx, normal).await.unwrap().into_act();
    tx.commit().await.unwrap();
    assert_eq!(
        request(&app, "POST", &select, Some(&body)).await.0,
        StatusCode::CONFLICT
    );
    outbox
        .cancel(ordinary.id, "user:owner@example.com")
        .await
        .unwrap()
        .unwrap();
    let (queued, replay) = tokio::join!(
        request(&app, "POST", &select, Some(&body)),
        request(&peer, "POST", &select, Some(&body))
    );
    assert_eq!(queued.0, StatusCode::OK, "{}", queued.1);
    assert_eq!(queued.1["state"], "importing");
    assert_eq!(queued, replay);
    let act = queued.1["actId"].as_i64().unwrap();
    assert_eq!(
        request(&app, "POST", &select, Some(&invalid)).await.0,
        StatusCode::CONFLICT
    );
    sqlx::query("INSERT INTO downloads(client,hash,name,state,status,owner) VALUES('client',$1,'Fixture','queued','completed','sonarr')")
        .bind(&uppercase).execute(&t.pool).await.unwrap();
    let legacy_url = format!("/api/v1/activity/queue/q-{uppercase}/import");
    let occupied = request(&app, "POST", &legacy_url, None).await;
    assert_eq!(occupied.0, StatusCode::CONFLICT, "{}", occupied.1);
    assert_eq!(occupied.1["code"], "singularr.busy", "{}", occupied.1);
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

    // Generic act read/handback routes share the privacy of their originating request.
    let raw = format!("/api/v1/acts/{act}");
    let owner_view = request(&app, "GET", &raw, None).await;
    assert_eq!(owner_view.0, StatusCode::OK);
    assert_eq!(owner_view.1["request"]["files"][0]["path"], SOURCE);
    for (method, path) in [
        ("GET", raw.clone()),
        ("POST", format!("{raw}/cancel")),
        ("POST", format!("{raw}/done")),
        ("POST", format!("{raw}/not-sent")),
    ] {
        let (status, _, denied) = call(
            &app,
            method,
            &path,
            &[("authorization", key.as_str())],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
        assert!(!denied.to_string().contains(SOURCE));
    }
    sqlx::query("UPDATE acts SET state='unknown' WHERE id=$1")
        .bind(act)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        request(&app, "POST", &format!("{raw}/done"), None).await.0,
        StatusCode::CONFLICT
    );
    assert!(
        outbox
            .done_by_hand(act, "user:owner@example.com")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        request(&app, "GET", &url, None).await.1["state"],
        "importing"
    );
    sqlx::query("UPDATE acts SET state='confirmed',error_class='done_by_hand' WHERE id=$1")
        .bind(act)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        request(&app, "GET", &url, None).await.1["state"],
        "importing",
        "A legacy hand-mark is no native proof"
    );
    sqlx::query("UPDATE acts SET state='unknown',error_class=NULL WHERE id=$1")
        .bind(act)
        .execute(&t.pool)
        .await
        .unwrap();
    let added = chrono::Utc::now() + chrono::Duration::milliseconds(100);
    read.answer(Method::Get,&format!("{SONARR}/api/v3/episode?seriesId=7"),200,
        &json!([{"id":71,"seriesId":7,"seasonNumber":1,"episodeNumber":8,"tvdbId":91008,"hasFile":true,"episodeFileId":81}]).to_string());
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
    catalog_episode(&t.pool).await;
    let picker = rs::face_episode_states(&face, &viewer, TMDB, 1)
        .await
        .unwrap();
    assert!(picker.contains(&(8, "awaitingPlex".into())), "{picker:?}");
    let elsewhere = rs::face_episode_states(&face, &stranger, TMDB, 1)
        .await
        .unwrap();
    assert!(
        elsewhere.contains(&(8, "catalogOnly".into())),
        "{elsewhere:?}"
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
    sqlx::query("UPDATE plex_runtime SET revision=revision+1 WHERE singleton")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(
        rs::face_episode_states(&face, &viewer, TMDB, 1)
            .await
            .unwrap()
            .contains(&(8, "awaitingPlex".into()))
    );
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
    assert_eq!(count(&events, "episode_import_confirmed"), 1);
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
    let st = services(&t, read.clone(), true, None);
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
    let candidate = request(&app, "GET", &base, None).await.1["candidates"][0].clone();
    let body = json!({"downloadId":DOWNLOAD,"selection":candidate["selection"]}).to_string();
    // Other replica revoked access but the local in-memory outbound switch still permits writes.
    sqlx::query("UPDATE integration_access SET access='read' WHERE integration='sonarr' AND action='import'").execute(&t.pool).await.unwrap();
    let blocked = request(&app, "GET", &base, None).await.1;
    assert_eq!(blocked["allowed"]["import"], false);
    assert_eq!(blocked["candidates"], json!([]));
    assert!(blocked["issue"].is_string());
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
    assert_eq!(retry.1["actStatus"], "failed");

    let viewer2 = session(&face, 1_000_009).await;
    let other = intent(&face, &viewer2, Some(8)).await;
    let otherbase = format!("/api/v1/requests/intents/{other}/episode");
    let env_only = services(&t, read.clone(), true, Some("act"));
    let otherapp = routes::router(env_only.clone());
    request(&otherapp, "POST", &format!("{otherbase}/approve"), None).await;
    let candidate = request(&otherapp, "GET", &otherbase, None).await.1["candidates"][0].clone();
    let body = json!({"downloadId":DOWNLOAD,"selection":candidate["selection"]}).to_string();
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

    let native = routes::router(services(&t, read.clone(), false, None));
    let accepted = request(&native, "POST", &format!("{base}/verify"), None).await;
    assert_eq!(accepted.1["state"], "available", "{}", accepted.1);
    // The same local episode route reports the actual Plex check to this viewer only.
    rs::set_portal_viewer(&t.pool, 5001, "Local", true)
        .await
        .unwrap();
    let local = session(&face, 5001).await;
    let local_id = intent(&face, &local, Some(8)).await;
    let local_base = format!("/api/v1/requests/intents/{local_id}/episode");
    for action in ["approve", "verify", "verify"] {
        let response = request(&native, "POST", &format!("{local_base}/{action}"), None).await;
        assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    }
    let timeline = rs::updates::inbox(&face, &local, None).await.unwrap().0;
    assert_eq!(
        timeline
            .iter()
            .map(|u| u.stage.as_str())
            .collect::<Vec<_>>(),
        ["available", "approved", "created"]
    );
    assert!(
        rs::updates::inbox(&face, &viewer, None)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    // A different episode already in Plex needs no Sonarr credentials, queue or action at all.
    record_plex(&read, 7);
    let already = intent(&face, &viewer, Some(7)).await;
    let origin = format!("/api/v1/requests/intents/{already}/episode");
    let approved = request(&native, "POST", &format!("{origin}/approve"), None).await;
    assert_eq!(approved.1["state"], "approved", "{}", approved.1);
    let held = request(&native, "POST", &format!("{origin}/verify"), None).await;
    assert_eq!(held.1["state"], "available", "{}", held.1);
    assert!(held.1["actId"].is_null());
    assert!(
        rs::face_episode_states(&face, &viewer, TMDB, 1)
            .await
            .unwrap()
            .contains(&(7, "available".into()))
    );
    let legacy = intent(&face, &viewer, Some(13)).await;
    sqlx::query("UPDATE request_intents SET episode_tmdb_id=NULL,episode_tvdb_id=NULL WHERE id=$1")
        .bind(legacy)
        .execute(&t.pool)
        .await
        .unwrap();
    let old = format!("/api/v1/requests/intents/{legacy}/episode");
    let old_view = request(&native, "POST", &format!("{old}/approve"), None)
        .await
        .1;
    assert_eq!(old_view["allowed"]["verify"], false);
    assert!(old_view["issue"].as_str().unwrap().contains("confirm"));
    assert_eq!(
        request(&native, "POST", &format!("{old}/verify"), None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(
        rs::face_episode_states(&face, &viewer, TMDB, 1)
            .await
            .unwrap()
            .contains(&(13, "needsIdentity".into()))
    );
    let distinct = intent(&face, &viewer2, Some(13)).await;
    assert_ne!(distinct, legacy);
    assert_eq!(
        request(&native, "GET", &old, None).await.1["allowed"]["verify"],
        false
    );
    assert_eq!(intent(&face, &viewer, Some(13)).await, legacy);
    assert_eq!(
        request(&native, "GET", &old, None).await.1["allowed"]["verify"],
        true
    );
    let bad = intent(&face, &viewer, Some(12)).await;
    let bad_url = format!("/api/v1/requests/intents/{bad}/episode/approve");
    for (state, outcome) in [
        ("shadow", json!({"gate":{"result":"decline"}})),
        ("failed", json!({})),
    ] {
        sqlx::query("UPDATE request_intents SET state=$2,outcome=$3 WHERE id=$1")
            .bind(bad)
            .bind(state)
            .bind(outcome)
            .execute(&t.pool)
            .await
            .unwrap();
        let receipt = request(
            &native,
            "GET",
            &format!("/api/v1/requests/intents/{bad}/episode"),
            None,
        )
        .await
        .1;
        assert_eq!(
            receipt["state"],
            if state == "failed" {
                "failed"
            } else {
                "declined"
            }
        );
        assert_eq!(receipt["allowed"]["approve"], false);
        let owner = request(
            &native,
            "GET",
            "/api/v1/requests/intents?scope=episode",
            None,
        )
        .await
        .1;
        let item = owner["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == bad)
            .unwrap();
        assert_eq!(
            item["episodeState"],
            if state == "failed" {
                "failed"
            } else {
                "declined"
            }
        );
        assert_eq!(
            request(&native, "POST", &bad_url, None).await.0,
            StatusCode::CONFLICT
        );
        assert!(
            !rs::face_episode_states(&face, &viewer, TMDB, 1)
                .await
                .unwrap()
                .iter()
                .any(|(n, _)| *n == 12)
        );
    }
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

#[tokio::test]
async fn episode_workflow_serializes_replica_revocation_with_the_actual_saved_grant_dispatch() {
    let Some(t) = TestDb::new("episode_grant_fence").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let viewer = session(&face, 1_000_007).await;
    let id = intent(&face, &viewer, Some(8)).await;
    let read = Recorded::new();
    record_sonarr_episode(&read);
    let (release, paused) = tokio::sync::watch::channel(false);
    let silent = Arc::new(Silent {
        entered: Arc::new(tokio::sync::Notify::new()),
        inner: read.clone(),
        part: SONARR.into(),
        open: paused,
    });
    let worker = services(&t, silent, true, None);
    let owner = services(&t, read.clone(), true, None);
    let action = [("import".to_string(), Access::Act)];
    worker
        .engines
        .access
        .set_actions(&t.pool, &worker.journal, "owner", "sonarr", &action)
        .await
        .unwrap();
    let router = routes::router(worker.clone());
    let base = format!("/api/v1/requests/intents/{id}/episode");
    let receipt = request(&router, "POST", &format!("{base}/approve"), None)
        .await
        .1;
    let body = json!({"downloadId":DOWNLOAD,"selection":receipt["candidates"][0]["selection"]})
        .to_string();
    let queued = request(&router, "POST", &format!("{base}/import"), Some(&body))
        .await
        .1;
    let act = queued["actId"].as_i64().expect("a pending import");
    let outbox = worker.outbox();
    let sender = tokio::spawn(async move { outbox.send(act).await });
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT pg_try_advisory_xact_lock(hashtextextended('singularr:access:sonarr',0))",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("dispatch holds the saved access before it sends");
    let peer = t.pool.clone();
    let mut revoking = tokio::spawn(async move {
        owner
            .engines
            .access
            .set_actions(
                &peer,
                &owner.journal,
                "owner",
                "sonarr",
                &[("import".into(), Access::Read)],
            )
            .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut revoking)
            .await
            .is_err()
    );
    assert!(acts_sent(&read).is_empty());
    release.send(true).unwrap();
    sender.await.unwrap().unwrap();
    assert_eq!(
        revoking.await.unwrap().unwrap(),
        1,
        "stale replica writes the durable change"
    );
    assert_eq!(acts_sent(&read).len(), 1);
    drop_role(t, &role, face).await;
}
