//! No live connections. The owner reads a fresh catalog before each change.
use super::native_monitoring::{OWNER, TMDB};
use super::*;
use serde_json::{Value, json};

const PATH: &str = "/api/v1/setup/monitoring-transfer";

async fn submit(app: &axum::Router, body: &Value, expected: StatusCode) -> Value {
    let (code, _, value) = call(app, "POST", PATH, &OWNER, Some(&body.to_string())).await;
    assert_eq!(code, expected, "{body} {value}");
    value
}

async fn installation(db: &TestDb) -> (axum::Router, Arc<Recorded>, String) {
    let transport = Recorded::new();
    let state = state_on(
        &db.pool,
        Journal::new(),
        &[
            ("SINGULARR_TMDB_TOKEN", "fixture"),
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "fixture"),
            ("SONARR_URL", SONARR),
            ("SONARR_API_KEY", "fixture"),
        ],
        transport.clone(),
    );
    let (key, _) = granted(&state, "Every grant", vec![Grant::whole(Area::All)]).await;
    sqlx::raw_sql("INSERT INTO engine_state(engine,kind) VALUES ('radarr','radarr'),('sonarr','sonarr');
        INSERT INTO libraries(id,name,kind,integration) VALUES
          ('radarr','Movies','movie','radarr'),('sonarr','Shows','show','sonarr');
        INSERT INTO titles(id,ext_key,kind,title,sort_title,tmdb_id,tvdb_id) VALUES
          (1,'fixture-a','movie','First','a',510,NULL),(2,'fixture-b','movie','Second','b',511,NULL),
          (3,'fixture-c','movie','Ambiguous','c',512,NULL),(4,'fixture-d','movie','Similar','d',512,NULL),
          (5,'fixture-e','show','Series','e',513,700);
        INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored) VALUES
          ('radarr',10,1,'radarr',true),('radarr',20,2,'radarr',false),
          ('radarr',30,3,'radarr',false),('sonarr',50,5,'sonarr',true);")
        .execute(&db.pool).await.unwrap();
    for (id, kind, profile) in [("films", "movie", "movies-hd"), ("tv", "show", "shows-hd")] {
        let definition = json!({"kind":kind,"choices":{"mode":"native","profile":profile,
            "displayName":id,"visible":true},"destinations":[]});
        sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition) VALUES ($1,$1,$2)")
            .bind(id)
            .bind(definition)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
      VALUES ('films','movie',510,false,'owner')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    (routes::router(state), transport, key)
}

#[tokio::test]
async fn preview_is_bound_to_the_source_local_choices_and_a_single_reversible_batch() {
    let Some(db) = TestDb::new("watch_batch").await else {
        return;
    };
    let (app, transport, key) = installation(&db).await;
    let (code, _, _) = call(
        &app,
        "POST",
        PATH,
        &[("authorization", key.as_str())],
        Some(r#"{"target":"films"}"#),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let items = submit(
        &app,
        &json!({"target":"films","manager":"radarr"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(items["items"][2]["uniqueMatch"], false);
    for ids in [json!([30]), json!([10, 10]), json!([10, 40])] {
        submit(
            &app,
            &json!({"target":"films","manager":"radarr","titles":ids}),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    assert!(transport.urls_seen().is_empty());
    let answer = |on: bool| {
        transport.answer(
            Method::Get,
            &format!("{RADARR}/api/v3/movie"),
            200,
            &json!([{"id":10,"tmdbId":510,"monitored":on,"path":"private-path"},
          {"id":20,"tmdbId":511,"monitored":false}])
            .to_string(),
        )
    };
    answer(true);
    let mut body = json!({"target":"films","manager":"radarr","titles":[10,20]});
    let preview = submit(&app, &body, StatusCode::OK).await;
    assert!(!preview.to_string().contains("private-path"));
    assert_eq!(preview["before"].as_array().unwrap().len(), 1);
    assert_eq!(preview["after"][0]["monitored"], true);
    body["confirm"] = preview["revision"].clone();
    submit(&app, &body, StatusCode::CONFLICT).await;
    body["importerPaused"] = json!(true);
    answer(false);
    submit(&app, &body, StatusCode::CONFLICT).await;
    answer(true);
    sqlx::query(
        "INSERT INTO download_claims(manager,source,download_id,queue_id,engine_title_id)
      VALUES('radarr','queue','FIXTURE',1,10)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    submit(&app, &body, StatusCode::CONFLICT).await;
    sqlx::query("DELETE FROM download_claims")
        .execute(&db.pool)
        .await
        .unwrap();
    let received = submit(&app, &body, StatusCode::OK).await;
    submit(&app, &body, StatusCode::BAD_REQUEST).await;
    let mut undo = json!({"target":"films","restore":received["receipt"]});
    let before = transport.urls_seen().len();
    let recovery = submit(&app, &undo, StatusCode::OK).await;
    assert_eq!(recovery["before"].as_array().unwrap().len(), 2);
    assert_eq!(recovery["after"], preview["before"]);
    undo["confirm"] = recovery["revision"].clone();
    undo["importerPaused"] = json!(true);
    submit(&app, &undo, StatusCode::OK).await;
    submit(&app, &undo, StatusCode::CONFLICT).await;
    assert_eq!(before, transport.urls_seen().len());
    let state: Vec<(i64, bool)> = sqlx::query_as("SELECT tmdb_id,monitored FROM native_monitoring")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(state, vec![(510, false)]);
    submit(&app, &body, StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn episodes_require_complete_identity_and_later_changes_block_recovery() {
    let Some(db) = TestDb::new("watch_episode").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    let answer = |url: &str, v: Value| transport.answer(Method::Get, url, 200, &v.to_string());
    answer(
        &format!("{SONARR}/api/v3/series/50"),
        json!({"id":50,"tmdbId":513,"tvdbId":700,
      "monitored":true,"seasons":[{"seasonNumber":1,"monitored":false}]}),
    );
    let episodes = json!([
      {"id":1,"seriesId":50,"seasonNumber":1,"episodeNumber":1,"tvdbId":701,"monitored":true},
      {"id":2,"seriesId":50,"seasonNumber":1,"episodeNumber":2,"tvdbId":702,"monitored":false}]);
    answer(
        &format!("{SONARR}/api/v3/episode?seriesId=50"),
        episodes.clone(),
    );
    answer(
        &format!("{TMDB}/tv/513/season/1"),
        json!({"id":120,"season_number":1,"name":"Season 1","episodes":[
      {"id":601,"episode_number":1,"season_number":1,"name":"First"},
      {"id":602,"episode_number":2,"season_number":1,"name":"Second"}]}),
    );
    let ext = format!("{TMDB}/tv/513/season/1/episode/1/external_ids");
    answer(&ext, json!({"id":601,"tvdb_id":999}));
    let mut body = json!({"target":"tv","manager":"sonarr","titles":[50]});
    let series = format!("{TMDB}/tv/513?");
    answer(
        &series,
        json!({"id":513,"external_ids":{"tvdb_id":700},"seasons":[{"season_number":1,"episode_count":2},{"season_number":2,"episode_count":1}]}),
    );
    submit(&app, &body, StatusCode::BAD_REQUEST).await;
    answer(
        &series,
        json!({"id":513,"external_ids":{"tvdb_id":700},"seasons":[{"season_number":1,"episode_count":2}]}),
    );
    submit(&app, &body, StatusCode::BAD_REQUEST).await;
    answer(&ext, json!({"id":601,"tvdb_id":701}));
    let second = format!("{TMDB}/tv/513/season/1/episode/2/external_ids");
    answer(&second, json!({"id":602,"tvdb_id":999}));
    submit(&app, &body, StatusCode::BAD_REQUEST).await;
    answer(&second, json!({"id":602,"tvdb_id":702}));
    let plan = submit(&app, &body, StatusCode::OK).await;
    assert_eq!(plan["after"].as_array().unwrap().len(), 3);
    assert_eq!(plan["after"][0]["monitored"], false);
    assert_eq!(plan["after"][1]["monitored"], false);
    assert_eq!(plan["after"][2]["episode_id"], 601);
    assert_eq!(plan["after"][2]["monitored"], true);
    let count = |n| {
        answer(
            &series,
            json!({"id":513,"external_ids":{"tvdb_id":700},
        "seasons":[{"season_number":1,"episode_count":n}]}),
        )
    };
    count(3);
    submit(&app, &body, StatusCode::BAD_REQUEST).await;
    body["confirm"] = plan["revision"].clone();
    body["importerPaused"] = json!(true);
    submit(&app, &body, StatusCode::BAD_REQUEST).await;
    count(2);
    let receipt = submit(&app, &body, StatusCode::OK).await;
    sqlx::query("UPDATE native_monitoring SET monitored=false WHERE episode=1")
        .execute(&db.pool)
        .await
        .unwrap();
    submit(
        &app,
        &json!({"target":"tv","restore":receipt["receipt"]}),
        StatusCode::CONFLICT,
    )
    .await;
    let mut keep = json!({"target":"tv","restore":receipt["receipt"],"finalize":true});
    let summary = submit(&app, &keep, StatusCode::OK).await;
    keep["confirm"] = summary["revision"].clone();
    submit(&app, &keep, StatusCode::OK).await;
    submit(&app, &keep, StatusCode::CONFLICT).await;
    let flag: bool = sqlx::query_scalar("SELECT monitored FROM native_monitoring WHERE episode=1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(!flag);
    let data = submit(
        &app,
        &json!({"target":"tv","manager":"sonarr"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(data["items"][0]["transferred"], false);
    sqlx::raw_sql(include_str!("../../rollback/0130_library_file_changes.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0129_library_replacements.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0128_scheduled_search.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0127_request_watchlists.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0126_request_issues.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0125_request_availability.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0124_viewer_withdrawals.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0123_seerr_migration.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0122_request_updates.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0121_request_targets.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0120_request_approvals.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0119_monitoring_transfer.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn empty_destination_cannot_replay_a_restored_transfer_or_commit_over_a_new_job() {
    let Some(db) = TestDb::new("watch_lock").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        r#"[{"id":20,"tmdbId":511,"monitored":true}]"#,
    );
    let mut body = json!({"target":"films","manager":"radarr","titles":[20]});
    let preview = submit(&app, &body, StatusCode::OK).await;
    body["confirm"] = preview["revision"].clone();
    body["importerPaused"] = json!(true);
    let mut other = db.pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM pg_advisory_xact_lock($1)")
        .bind(0x4d51_4a52_4e4c_i64)
        .fetch_one(&mut *other)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO download_claims(manager,source,download_id,queue_id,engine_title_id)
        VALUES('radarr','queue','FIXTURE',1,20)",
    )
    .execute(&mut *other)
    .await
    .unwrap();
    let pause = async {
        tokio::time::timeout(std::time::Duration::from_secs(8),async{
            loop{
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))")
                    .bind(pid).fetch_one(&db.pool).await.unwrap();
                if waiting {break;}
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        }).await.unwrap();
        other.commit().await.unwrap();
    };
    tokio::join!(pause, submit(&app, &body, StatusCode::CONFLICT));
    sqlx::query("DELETE FROM download_claims")
        .execute(&db.pool)
        .await
        .unwrap();
    let receipt = submit(&app, &body, StatusCode::OK).await;
    let mut undo = json!({"target":"films","restore":receipt["receipt"]});
    let preview = submit(&app, &undo, StatusCode::OK).await;
    undo["confirm"] = preview["revision"].clone();
    undo["importerPaused"] = json!(true);
    submit(&app, &undo, StatusCode::OK).await;
    submit(&app, &body, StatusCode::CONFLICT).await;
}
