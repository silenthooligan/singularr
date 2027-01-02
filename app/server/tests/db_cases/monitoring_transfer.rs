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

/// Radarr's movie folder and file formats in Singularr's tokens (`fixtures/radarr_naming.json`).
const RADARR_FOLDER: &str = "{Clean Title} ({Year}) {tmdb-{TmdbId}}";

async fn installation(db: &TestDb) -> (axum::Router, Arc<Recorded>, String) {
    let transport = Recorded::new();
    // How each manager names files: a confirmed move saves it for the kinds not saved yet.
    for (manager, naming) in [
        (RADARR, include_str!("../fixtures/radarr_naming.json")),
        (SONARR, include_str!("../fixtures/sonarr_naming.json")),
    ] {
        transport.answer(
            Method::Get,
            &format!("{manager}/api/v3/config/naming"),
            200,
            naming,
        );
    }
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

/// A program moves a library over as the owner does, with a key of full control; the journal names
/// the key. One with every area is refused (above).
#[tokio::test]
async fn a_key_with_full_control_moves_titles_and_brings_them_back() {
    let Some(db) = TestDb::new("watch_key").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        &json!([{"id":10,"tmdbId":510,"monitored":true},{"id":20,"tmdbId":511,"monitored":false}])
            .to_string(),
    );
    let (key, _) = granted(
        &state_on(&db.pool, Journal::new(), &[], Recorded::new()),
        "Setup",
        vec![Grant::whole(Area::Full)],
    )
    .await;
    let send = async |body: &Value| {
        let (code, _, value) = call(
            &app,
            "POST",
            PATH,
            &[("authorization", key.as_str())],
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body} {value}");
        value
    };
    let mut body = json!({"target":"films","manager":"radarr","titles":[10,20]});
    let plan = send(&body).await;
    body["confirm"] = plan["revision"].clone();
    body["importerPaused"] = json!(true);
    let received = send(&body).await;
    let mut undo = json!({"target":"films","restore":received["receipt"]});
    undo["confirm"] = send(&undo).await["revision"].clone();
    undo["importerPaused"] = json!(true);
    send(&undo).await;
    let actors: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT actor FROM events WHERE kind LIKE 'monitoring_%' ORDER BY 1",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(
        actors.len() == 1 && actors[0].starts_with("key:") && actors[0].ends_with("+full:Setup"),
        "{actors:?}"
    );
}

/// The guide copies the choices while the manager still works, and takes them back: only as long as
/// Singularr's own search of the library downloads nothing (#834).
#[tokio::test]
async fn titles_are_copied_beside_a_working_manager_while_the_search_downloads_nothing() {
    let Some(db) = TestDb::new("watch_beside").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        &json!([{"id":10,"tmdbId":510,"monitored":true},{"id":20,"tmdbId":511,"monitored":false}])
            .to_string(),
    );
    let search = async |mode: &str| {
        sqlx::query(
            "INSERT INTO native_search_schedules(library_id,mode,live_source,daily_limit,repeat_hours,changed_by)
             VALUES('films',$1,'none',1,72,'owner')
             ON CONFLICT(library_id) DO UPDATE SET mode=EXCLUDED.mode",
        )
        .bind(mode)
        .execute(&db.pool)
        .await
        .unwrap();
    };
    let mut body = json!({"target":"films","manager":"radarr","titles":[10,20]});
    let plan = submit(&app, &body, StatusCode::OK).await;
    body["confirm"] = plan["revision"].clone();
    submit(&app, &body, StatusCode::CONFLICT).await;
    body["beside"] = json!(true);
    search("on").await;
    let said = submit(&app, &body, StatusCode::BAD_REQUEST).await;
    assert!(said["detail"].as_str().unwrap().contains("Trial"), "{said}");
    search("trial").await;
    let received = submit(&app, &body, StatusCode::OK).await;
    assert_eq!(received["titles"], 2);

    let mut undo = json!({"target":"films","restore":received["receipt"]});
    undo["confirm"] = submit(&app, &undo, StatusCode::OK).await["revision"].clone();
    undo["beside"] = json!(true);
    search("on").await;
    submit(&app, &undo, StatusCode::BAD_REQUEST).await;
    search("off").await;
    assert_eq!(submit(&app, &undo, StatusCode::OK).await["restored"], true);
    db.drop_db().await;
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
    sqlx::raw_sql(crate::rollbacks::back_to(118))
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

/// Why each title of a review stays, by its id at the manager.
fn left(plan: &Value) -> Vec<(i64, String)> {
    plan["left"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["source"].as_i64().unwrap(),
                l["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// A review of what can move names each title that stays and goes on with the rest. A torrent
/// that only seeds is no work of the manager; a title in its queue stays, alone. The confirmation
/// names the titles that move and nothing else. A title without a file in the library is named too.
#[tokio::test]
async fn a_review_goes_on_without_the_titles_that_cannot_move() {
    let Some(db) = TestDb::new("watch_partial").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        r#"[{"id":10,"tmdbId":510,"monitored":true},{"id":20,"tmdbId":511,"monitored":true}]"#,
    );
    sqlx::raw_sql(
        "INSERT INTO downloads(hash,client,name,state,owner,title_id,progress) VALUES
           ('SEED','qbittorrent','First','stalledUP','radarr',1,1),
           ('LOAD','qbittorrent','Second','stalledDL','radarr',2,0.4);",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    // The library stands for a section that holds the second movie alone.
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES ('plex','plex');
         INSERT INTO libraries(id,name,kind,integration,machine_id,section_key)
           VALUES ('films-here','Films','movie','plex','machine','1');
         UPDATE defined_libraries SET revision=revision+1,definition=definition || '{\"plexSource\":
           {\"source\":\"plex\",\"machine\":\"machine\",\"section\":\"1\",\"kind\":\"movie\"}}' WHERE id='films';
         INSERT INTO title_server(server,rating_key,title_id,library_id) VALUES ('plex','20',2,'films-here');",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let every = json!({"target":"films","manager":"radarr","titles":[10,20,30],"partial":true});
    let busy = "Still downloading or importing".to_string();
    let twice = "Another title has the same TMDB ID".to_string();
    let plan = submit(&app, &every, StatusCode::OK).await;
    assert_eq!(left(&plan), [(20, busy), (30, twice.clone())]);
    assert_eq!(
        (&plan["sources"], &plan["titles"]),
        (&json!([10]), &json!([510]))
    );
    assert_eq!(plan["absent"], json!([510]));
    let mut body = json!({"target":"films","manager":"radarr","titles":plan["sources"],
        "confirm":plan["revision"],"importerPaused":true});
    let mut loose = body.clone();
    loose["partial"] = json!(true);
    submit(&app, &loose, StatusCode::BAD_REQUEST).await;
    submit(&app, &body, StatusCode::OK).await;
    // Picked up again: what moved is named as moved, the finished download no longer holds back.
    sqlx::query("UPDATE downloads SET progress=1, state='uploading'")
        .execute(&db.pool)
        .await
        .unwrap();
    let plan = submit(&app, &every, StatusCode::OK).await;
    assert_eq!(
        left(&plan),
        [(10, "Already moved".to_string()), (30, twice)]
    );
    assert_eq!(plan["absent"], json!([]));
    body["titles"] = plan["sources"].clone();
    body["confirm"] = plan["revision"].clone();
    submit(&app, &body, StatusCode::OK).await;
    // A movie Radarr stopped listing: nothing is left to confirm.
    transport.answer(Method::Get, &format!("{RADARR}/api/v3/movie"), 200, "[]");
    sqlx::query("DELETE FROM monitoring_transfers")
        .execute(&db.pool)
        .await
        .unwrap();
    let plan = submit(
        &app,
        &json!({"target":"films","manager":"radarr","titles":[10],"partial":true}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(plan["sources"], json!([]));
    assert!(plan.get("revision").is_none());
    assert_eq!(left(&plan).len(), 1);
    let state: Vec<(i64, bool)> =
        sqlx::query_as("SELECT tmdb_id,monitored FROM native_monitoring ORDER BY 1")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(state, vec![(510, true), (511, true)]);
}

/// Sonarr counts by TVDB, the catalog by TMDB. A show monitored whole moves when the two count its
/// episodes differently, and a season switched unlike the show when both list the same seasons. A
/// season of its own that TMDB does not have holds the show back, by name; so do single episodes
/// that are not the same ones. Specials switched one by one that cannot be matched stay off, and
/// the review says so.
#[tokio::test]
async fn numbers_have_to_match_only_where_they_decide_something() {
    let Some(db) = TestDb::new("watch_numbers").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    let answer = |url: &str, v: Value| transport.answer(Method::Get, url, 200, &v.to_string());
    // Each season: its number, its switch, and its episodes' switches.
    let sonarr = |seasons: &[(i64, bool, &[bool])]| {
        let mut listed = Vec::new();
        for (n, _, episodes) in seasons {
            for (i, on) in episodes.iter().enumerate() {
                let id = n * 100 + i as i64 + 1;
                listed.push(
                    json!({"id":id,"seriesId":50,"seasonNumber":n,"episodeNumber":i + 1,
                    "tvdbId":7000 + id,"monitored":on}),
                );
            }
        }
        let seasons: Vec<Value> = seasons
            .iter()
            .map(|(n, on, _)| json!({"seasonNumber":n,"monitored":on}))
            .collect();
        answer(
            &format!("{SONARR}/api/v3/series/50"),
            json!({"id":50,"tmdbId":513,"tvdbId":700,"monitored":true,"monitorNewItems":"all",
                "seasons":seasons}),
        );
        answer(
            &format!("{SONARR}/api/v3/episode?seriesId=50"),
            json!(listed),
        );
    };
    let tmdb = |tvdb: Value, seasons: &[(i64, i64)]| {
        let seasons: Vec<Value> = seasons
            .iter()
            .map(|(n, count)| json!({"season_number":n,"episode_count":count}))
            .collect();
        answer(
            &format!("{TMDB}/tv/513?"),
            json!({"id":513,"external_ids":{"tvdb_id":tvdb},"seasons":seasons}),
        );
    };
    let app = &app;
    let review = move || async move {
        let body = json!({"target":"tv","manager":"sonarr","titles":[50],"partial":true});
        submit(app, &body, StatusCode::OK).await
    };
    let choices = |plan: &Value| {
        plan["after"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|r| (r["season"].as_i64(), r["monitored"].as_bool().unwrap()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    // Monitored whole; TMDB counts otherwise, names no TVDB series and has a season more.
    sonarr(&[(0, false, &[false]), (1, true, &[true, true])]);
    tmdb(json!(null), &[(0, 4), (1, 3), (2, 1)]);
    let plan = review().await;
    assert_eq!(
        choices(&plan),
        [(None, true), (Some(0), false), (Some(1), true)]
    );
    assert_eq!((left(&plan).len(), plan["notes"].clone()), (0, json!([])));
    // The first season is off, the second on: the same seasons in both.
    sonarr(&[(1, false, &[false, false]), (2, true, &[true])]);
    tmdb(json!(700), &[(1, 3), (2, 1)]);
    let plan = review().await;
    assert_eq!(
        choices(&plan),
        [(None, true), (Some(1), false), (Some(2), true)]
    );
    // TMDB keeps both as one season.
    tmdb(json!(700), &[(1, 4)]);
    assert_eq!(
        left(&review().await),
        [(50, "Season 1 differs between TVDB and TMDB".to_string())]
    );
    // One episode of the season is off, and the seasons count differently.
    sonarr(&[(1, true, &[true, false])]);
    tmdb(json!(700), &[(1, 3)]);
    assert_eq!(
        left(&review().await),
        [(
            50,
            "Episodes of season 1 differ between TVDB and TMDB".to_string()
        )]
    );
    // Specials chosen one by one.
    sonarr(&[(0, false, &[true, false]), (1, true, &[true])]);
    tmdb(json!(700), &[(0, 9), (1, 1)]);
    let plan = review().await;
    assert_eq!(
        choices(&plan),
        [(None, true), (Some(0), false), (Some(1), true)]
    );
    assert_eq!(plan["notes"][0]["source"], 50);
    assert_eq!(left(&plan).len(), 0);
    // Another series altogether, and no other record is found for it.
    answer(&format!("{TMDB}/find/"), json!({"tv_results":[]}));
    answer(&format!("{TMDB}/search/"), json!({"results":[]}));
    transport.answer(
        Method::Get,
        "https://api.tvmaze.com/lookup/shows?",
        404,
        "{}",
    );
    tmdb(json!(999), &[(0, 2), (1, 1)]);
    assert_eq!(
        left(&review().await),
        [(50, "TMDB links another TVDB series".to_string())]
    );
    // The number belongs to an empty record: the show stays, or nothing of it is ever looked for.
    for empty in [&[][..], &[(0, 0), (1, 0)]] {
        tmdb(json!(null), empty);
        assert_eq!(
            left(&review().await),
            [(50, "TMDB lists no episodes of this show".to_string())]
        );
    }
    // Two seasons TMDB does not have yet: the show moves, and the review names them.
    sonarr(&[
        (1, true, &[true]),
        (2, true, &[true]),
        (3, true, &[true]),
        (4, true, &[]),
    ]);
    tmdb(json!(700), &[(1, 1)]);
    let plan = review().await;
    assert_eq!(choices(&plan), [(None, true), (Some(1), true)]);
    assert_eq!(plan["notes"][0]["reason"], "Not on TMDB yet: season 2, 3");
    sonarr(&[(0, false, &[true, false]), (1, true, &[true])]);

    // One series without an answer stays for the next review, and the others move. Without an
    // answer for any of them the review names the service.
    tmdb(json!(700), &[(0, 9), (1, 1)]);
    sqlx::raw_sql(
        "INSERT INTO titles(id,ext_key,kind,title,sort_title,tmdb_id,tvdb_id)
           VALUES (6,'fixture-f','show','Silent','f',514,701);
         INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored)
           VALUES ('sonarr',60,6,'sonarr',true);",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    answer(
        &format!("{TMDB}/tv/514?"),
        json!({"id":514,"external_ids":{"tvdb_id":701},
            "seasons":[{"season_number":1,"episode_count":1}]}),
    );
    transport.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/series/60"),
        500,
        "{}",
    );
    let mut body = json!({"target":"tv","manager":"sonarr","titles":[50,60],"partial":true});
    let plan = submit(app, &body, StatusCode::OK).await;
    assert_eq!(plan["sources"], json!([50]));
    assert_eq!(
        left(&plan),
        [(60, "Sonarr gave no complete answer".to_string())]
    );
    body["titles"] = json!([60]);
    let said = submit(app, &body, StatusCode::BAD_GATEWAY).await;
    assert!(
        said["detail"].as_str().unwrap().starts_with("Sonarr gave"),
        "{said}"
    );
}

/// Sonarr has no number of some shows and of a few another show's. The review sees to them first,
/// and names a show only when no source has it.
#[tokio::test]
async fn a_show_with_no_number_or_a_wrong_one_moves_by_its_own() {
    let Some(db) = TestDb::new("watch_found").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    let answer = |url: &str, v: Value| transport.answer(Method::Get, url, 200, &v.to_string());
    let found = |id: Option<i64>| {
        let rows: Vec<Value> = id.iter().map(|id| json!({"id":id})).collect();
        json!({"tv_results":rows})
    };
    answer(&format!("{TMDB}/find/"), found(None));
    answer(&format!("{TMDB}/search/"), json!({"results":[]}));
    transport.answer(
        Method::Get,
        "https://api.tvmaze.com/lookup/shows?",
        404,
        "{}",
    );
    let show = |id: i64, imdb: &str, tvdb: i64| {
        answer(
            &format!("{TMDB}/tv/{id}?"),
            json!({"id":id,"name":"x","external_ids":{"imdb_id":imdb,"tvdb_id":tvdb},
                "seasons":[{"season_number":1,"episode_count":1}]}),
        );
    };
    // None at Sonarr, and TMDB names another TVDB series beside the same IMDb id.
    answer(&format!("{TMDB}/find/tt701?"), found(Some(521)));
    show(521, "tt701", 999);
    // Another show's.
    show(115, "tt5", 5);
    answer(&format!("{TMDB}/find/tt702?"), found(Some(522)));
    show(522, "tt702", 702);
    sqlx::raw_sql(
        "INSERT INTO titles(id,ext_key,kind,title,sort_title,tmdb_id,tvdb_id,imdb_id) VALUES
           (6,'show:tvdb:701','show','Numberless','n',NULL,701,'tt701'),
           (7,'show:tvdb:702','show','Mistaken','m',115,702,'tt702'),
           (8,'show:tvdb:703','show','Unheard','u',NULL,703,NULL);
         INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored) VALUES
           ('sonarr',60,6,'sonarr',true),('sonarr',70,7,'sonarr',true),
           ('sonarr',80,8,'sonarr',true);",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    for (id, tmdb, tvdb, imdb) in [
        (60, 0, 701, "tt701"),
        (70, 115, 702, "tt702"),
        (80, 0, 703, ""),
    ] {
        answer(
            &format!("{SONARR}/api/v3/series/{id}"),
            json!({"id":id,"tmdbId":tmdb,"tvdbId":tvdb,"imdbId":imdb,"monitored":true,"monitorNewItems":"all",
                "seasons":[{"seasonNumber":1,"monitored":true}]}),
        );
        answer(
            &format!("{SONARR}/api/v3/episode?seriesId={id}"),
            json!([{"id":id * 10,"seriesId":id,"seasonNumber":1,"episodeNumber":1,
                "tvdbId":id * 100,"monitored":true}]),
        );
    }
    let body = json!({"target":"tv","manager":"sonarr","titles":[60,70,80],"partial":true});
    let plan = submit(&app, &body, StatusCode::OK).await;
    assert_eq!(plan["sources"], json!([60, 70]), "{plan}");
    assert_eq!(
        left(&plan),
        [(80, "Not found on TMDB, TVDB or TVmaze".to_string())]
    );
    // A service that does not answer is not a show that nobody lists.
    transport.answer(
        Method::Get,
        "https://api.tvmaze.com/lookup/shows?thetvdb=703",
        503,
        "{}",
    );
    let plan = submit(&app, &body, StatusCode::OK).await;
    assert_eq!(plan["sources"], json!([60, 70]), "{plan}");
    assert_eq!(
        left(&plan),
        [(
            80,
            "TMDB, TVDB or TVmaze did not answer. Review it again.".to_string()
        )]
    );
    let mut body = json!({"target":"tv","manager":"sonarr","titles":[60,70]});
    let plan = submit(&app, &body, StatusCode::OK).await;
    body["confirm"] = plan["revision"].clone();
    body["importerPaused"] = json!(true);
    submit(&app, &body, StatusCode::OK).await;
    let moved: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT tmdb_id FROM native_monitoring WHERE library_id = 'tv' ORDER BY 1",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(moved, [521, 522]);
}

/// Titles of another quality profile or library folder of their manager keep both here, and
/// Restore gives back what they had. Their paths are never answered.
#[tokio::test]
async fn a_move_carries_the_profile_and_the_folder_and_restore_returns_them() {
    let Some(db) = TestDb::new("watch_own").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    let folders =
        json!([{"root":"/media/movies","relative":""},{"root":"/media/4k","relative":""}]);
    sqlx::query("UPDATE defined_libraries SET revision=revision+1,definition=jsonb_set(definition,'{destinations}',$1) WHERE id='films'")
        .bind(folders)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(
        "UPDATE title_engines SET profile='HD-1080p',path='/media/movies/First (2001)' WHERE title_id=1;
         UPDATE title_engines SET profile='UHD-4K',path='/media/4k/Second (2002)' WHERE title_id=2;
         INSERT INTO native_title_profiles(library_id,kind,tmdb_id,profile,set_by)
         VALUES('films','movie',510,'movies-uhd','owner');",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        &json!([{"id":10,"tmdbId":510,"monitored":true},{"id":20,"tmdbId":511,"monitored":true}])
            .to_string(),
    );
    let inspected = submit(
        &app,
        &json!({"target":"films","manager":"radarr"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(inspected["profile"], "movies-hd");
    let named: Vec<_> = inspected["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["name"].as_str().unwrap(), p["suggested"].as_str()))
        .collect();
    assert!(
        named.contains(&("UHD-4K", Some("movies-uhd"))),
        "{inspected}"
    );
    let mut body = json!({"target":"films","manager":"radarr","titles":[10,20],
        "profiles":{"UHD-4K":"movies-uhd","HD-1080p":"movies-hd"}});
    let mut wrong = body.clone();
    wrong["profiles"]["UHD-4K"] = json!("shows-hd");
    submit(&app, &wrong, StatusCode::BAD_REQUEST).await;
    let plan = submit(&app, &body, StatusCode::OK).await;
    assert_eq!(
        plan["own"],
        json!([{"tmdb":511,"profile":"movies-uhd","folder":"/media/4k"}])
    );
    assert!(!plan.to_string().contains("Second (2002)"), "{plan}");
    body["confirm"] = plan["revision"].clone();
    body["importerPaused"] = json!(true);
    let received = submit(&app, &body, StatusCode::OK).await;
    let own = || async {
        sqlx::query_as::<_, (i64, Option<String>, Option<String>)>(
            "SELECT tmdb_id,profile,folder_root FROM native_title_profiles ORDER BY tmdb_id",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
    };
    let uhd = || Some("movies-uhd".to_string());
    assert_eq!(own().await, [(511, uhd(), Some("/media/4k".to_string()))]);
    let mut undo = json!({"target":"films","restore":received["receipt"]});
    let recovery = submit(&app, &undo, StatusCode::OK).await;
    undo["confirm"] = recovery["revision"].clone();
    undo["importerPaused"] = json!(true);
    submit(&app, &undo, StatusCode::OK).await;
    assert_eq!(own().await, [(510, uhd(), None)]);
}

/// A movie held in a named edition is wanted in it after the move. Radarr calls a file whose name
/// lost its edition theatrical; the library read which one it is, and nothing is missing.
#[tokio::test]
async fn a_moved_movie_is_wanted_in_the_edition_its_file_is_read_as() {
    let Some(db) = TestDb::new("watch_editions").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    sqlx::raw_sql(
        "INSERT INTO libraries(id,name,kind,integration) VALUES ('films','Films','movie','singularr');
         INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
             release_name,name_source,size_bytes,parsed,held,edition_key,edition_label,edition_marked)
         VALUES
           (1,'radarr','radarr',10,101,'First.mkv','x','scene',1,'{}','{}','theatrical','Theatrical',false),
           (1,'films','singularr',1,102,'/media/First/First.mkv','x','scene',1,'{}','{}',
            'other:rogue-cut','The Rogue Cut',true),
           (2,'radarr','radarr',20,201,'Second.mkv','x','scene',1,'{}','{}','extended','Extended',true);",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        &json!([{"id":10,"tmdbId":510,"monitored":true},{"id":20,"tmdbId":511,"monitored":true}])
            .to_string(),
    );
    let mut body = json!({"target":"films","manager":"radarr","titles":[10,20]});
    let plan = submit(&app, &body, StatusCode::OK).await;
    body["confirm"] = plan["revision"].clone();
    body["importerPaused"] = json!(true);
    submit(&app, &body, StatusCode::OK).await;
    let wanted: Vec<(i64, String)> =
        sqlx::query_as("SELECT tmdb_id,key FROM native_title_editions ORDER BY 1,2")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        wanted,
        [
            (510, "other:rogue-cut".to_string()),
            (511, "extended".to_string())
        ]
    );
}

/// How the saved model names files, by kind's key.
async fn naming_saved(pool: &PgPool) -> Vec<(String, String, Option<String>)> {
    singularr::policy::saved::latest(pool)
        .await
        .unwrap()
        .map(|s| s.model.naming)
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.kind.key().to_string(), c.template, c.preset))
        .collect()
}

/// What Singularr brings into the library after a move is named as the manager named it (#776):
/// the review says whose naming it is and saves nothing, the confirmed move saves it, and a
/// later review has nothing left to say.
#[tokio::test]
async fn a_confirmed_move_saves_how_the_manager_names_files() {
    let Some(db) = TestDb::new("watch_naming").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        &json!([{"id":10,"tmdbId":510,"monitored":true},{"id":20,"tmdbId":511,"monitored":false}])
            .to_string(),
    );
    let mut body = json!({"target":"films","manager":"radarr","titles":[10]});
    let preview = submit(&app, &body, StatusCode::OK).await;
    assert_eq!(preview["naming"], "Radarr", "{preview}");
    assert!(naming_saved(&db.pool).await.is_empty());
    body["confirm"] = preview["revision"].clone();
    body["importerPaused"] = json!(true);
    submit(&app, &body, StatusCode::OK).await;
    let saved = naming_saved(&db.pool).await;
    let kinds: Vec<&str> = saved.iter().map(|(k, _, _)| k.as_str()).collect();
    assert_eq!(kinds, ["movieFolder", "movieFile"], "{saved:?}");
    assert_eq!(saved[0].1, RADARR_FOLDER);
    assert!(
        saved[1].1.starts_with("{Clean Title} {(Year)} "),
        "{saved:?}"
    );
    assert!(
        saved
            .iter()
            .all(|(_, _, preset)| preset.as_deref() == Some("from-radarr"))
    );
    let last = singularr::policy::saved::latest(&db.pool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (last.action.as_str(), last.subject.as_str()),
        ("naming_adopted", "naming:movies")
    );
    assert!(last.saved_by.starts_with("user:"), "{}", last.saved_by);
    // The next review of the same library: the side is saved, nothing more to say or to save.
    let next = submit(
        &app,
        &json!({"target":"films","manager":"radarr","titles":[20]}),
        StatusCode::OK,
    )
    .await;
    assert!(next["naming"].is_null(), "{next}");
    assert_eq!(
        singularr::policy::saved::latest(&db.pool)
            .await
            .unwrap()
            .unwrap()
            .version,
        last.version
    );
}

/// A manager that does not say how it names files stops the review and the confirmed move
/// alike: no title moves and nothing is saved.
#[tokio::test]
async fn a_manager_that_does_not_say_how_it_names_files_stops_the_move() {
    let Some(db) = TestDb::new("watch_unnamed").await else {
        return;
    };
    let (app, transport, _) = installation(&db).await;
    transport.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/movie"),
        200,
        &json!([{"id":10,"tmdbId":510,"monitored":true}]).to_string(),
    );
    let mut body = json!({"target":"films","manager":"radarr","titles":[10]});
    let preview = submit(&app, &body, StatusCode::OK).await;
    // Radarr stops answering after the review.
    transport.fail(
        Method::Get,
        &format!("{RADARR}/api/v3/config/naming"),
        "timed out",
    );
    let stopped = submit(&app, &body, StatusCode::BAD_GATEWAY).await;
    assert_eq!(
        stopped["detail"],
        "Radarr did not say how it names files. Try again."
    );
    body["confirm"] = preview["revision"].clone();
    body["importerPaused"] = json!(true);
    submit(&app, &body, StatusCode::BAD_GATEWAY).await;
    assert!(naming_saved(&db.pool).await.is_empty());
    let moved: i64 = sqlx::query_scalar("SELECT count(*) FROM monitoring_transfers")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(moved, 0);
    // The one choice the installation started with is as it was.
    let choices: Vec<(i64, bool)> =
        sqlx::query_as("SELECT tmdb_id,monitored FROM native_monitoring ORDER BY tmdb_id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(choices, [(510, false)]);
}
