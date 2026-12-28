//! Rehearse on separate catalogs. No HTTP fixture accepts an outbound request.
use super::*;
use serde_json::json;

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];
const MOVIES: &str = "/api/v1/setup/comparison?manager=radarr&library=radarr&section=films";

#[tokio::test]
async fn separate_manager_and_section_evidence_and_score_only_the_requested_copy() {
    let Some(db) = TestDb::new("comparison").await else {
        return;
    };
    let pool = &db.pool;
    let transport = Recorded::new();
    let state = state_on(
        pool,
        Journal::new(),
        &[
            ("PLEX_URL", PLEX),
            ("PLEX_TOKEN", "fixture"),
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "fixture"),
            ("SONARR_URL", SONARR),
            ("SONARR_API_KEY", "fixture"),
        ],
        transport.clone(),
    );
    let (key, _) = granted(&state, "Every grant", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(state.clone());
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES ('plex','plex'),('radarr','radarr'),('sonarr','sonarr');
         INSERT INTO integration_health(integration,pass,ok,last_ok_at) VALUES
            ('plex','server',true,now()),('radarr','titles',true,now()),('sonarr','titles',true,now());
         INSERT INTO libraries(id,name,kind,integration,machine_id,section_key) VALUES
            ('films','Movies','movie','plex','machine','1'),('other','Movies','movie','plex','machine','2'),
            ('shows','TV','show','plex','machine','3'),('radarr','Movies','movie','radarr',NULL,NULL),
            ('sonarr','TV','show','sonarr',NULL,NULL);
         INSERT INTO titles(id,ext_key,kind,title,sort_title,year,tmdb_id) VALUES
            (1,'a','movie','Sample','a',2020,510),(2,'b','movie','Sample','b',2020,511),
            (3,'c','movie','Another','c',2021,512),(4,'d','movie','Unknown','d',2021,NULL),
            (5,'e','movie','Twice','e',2021,513),(6,'f','movie','Twice','f',2021,513),
            (7,'g','show','Series','g',2022,514),(8,'h','movie','Only here','h',2020,515);
         INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored,profile,seasons) VALUES
            ('radarr',10,1,'radarr',true,'HD-1080p','[]'),('radarr',20,2,'radarr',false,'movies-hd','[]'),
            ('radarr',50,5,'radarr',false,NULL,'[]'),('radarr',80,8,'radarr',false,NULL,'[]'),
            ('sonarr',70,7,'sonarr',true,'HD-1080p','[{\"season_number\":0,\"monitored\":false}]');
         INSERT INTO episodes(title_id,season_number,episode_number) VALUES(7,0,1),(7,1,1);
         INSERT INTO title_server(server,rating_key,title_id,library_id,edition) VALUES
            ('plex','11',1,'films','Extended'),('plex','12',1,'films','Theatrical'),
            ('plex','20',2,'other',NULL),('plex','30',3,'films',NULL),('plex','40',4,'films',NULL),
            ('plex','60',6,'films',NULL),('plex','70',7,'shows',NULL);
         UPDATE title_server SET server_kind='plex';
         INSERT INTO section_evidence(library,observed_at,total,unmatched)
           SELECT id,updated_at,CASE id WHEN 'films' THEN 5 ELSE 1 END,'[]' FROM libraries WHERE section_key IS NOT NULL;
         INSERT INTO copies(id,title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,release_name,name_source,parsed,held,arr_score,arr_custom_formats)
          VALUES(41,1,'radarr','radarr',10,10,'hidden/Sample.2020.WEB-DL.1080p.mkv','Sample.2020.WEB-DL.1080p','file','{}','{}',115,'{HD}');
         INSERT INTO download_claims(manager,source,download_id,queue_id,engine_title_id) VALUES
            ('radarr','queue','PRIVATE-ID',1,10),('sonarr','queue','PRIVATE-ID',2,70);
         INSERT INTO job_schedules(key,kind,integration,queue,every_secs,floor_secs,next_run_at)
            VALUES('radarr:titles','manager.titles','radarr','default',600,60,now()) ON CONFLICT DO NOTHING;")
        .execute(pool).await.unwrap();
    let series = json!({"kind":"show","choices":{"mode":"native","profile":"shows-hd","displayName":"Local","visible":true},"destinations":[],
        "plexSource":{"source":"plex","machine":"machine","section":"3","kind":"show"}});
    sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('tv','tv',$1)")
        .bind(series)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,season,episode,monitored,set_by)
        VALUES('tv','show',514,0,1,true,'owner')",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition,archived)
        SELECT 'zz-old','zz-old',definition,true FROM defined_libraries WHERE id='tv'",
    )
    .execute(pool)
    .await
    .unwrap();
    let release = singularr::engines::FoundRelease {
        name: "Sample.2020.1080p.BluRay.x265".into(),
        info_hash: Some("PRIVATE-HASH".into()),
        guid: "https://example.invalid/PRIVATE-GUID".into(),
        indexer_flags: None,
        indexer_id: 1,
        indexer: Some("Source".into()),
        protocol: None,
        quality: None,
        age_days: None,
        published: None,
        size: None,
        seeders: None,
        leechers: None,
        grabs: None,
        languages: vec![],
        group: None,
        edition: None,
        season: None,
        episodes: vec![],
        full_season: false,
        formats: vec!["HD".into()],
        score: Some(120),
        approved: false,
        rejections: vec!["Below cutoff".into()],
        temporarily_rejected: false,
    };
    let mut unsafe_text = release.clone();
    unsafe_text.rejections = vec!["https://example.invalid/PRIVATE-TOKEN".into()];
    state
        .engines
        .searches
        .keep("1:radarr:10:41", vec![release, unsafe_text]);
    let before = super::path_change::job_and_permission_snapshot(pool).await;
    assert_eq!(
        call(
            &app,
            "GET",
            MOVIES,
            &[("authorization", key.as_str())],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for url in [
        MOVIES.replace("library=radarr", "library=sonarr"),
        MOVIES.replace("films", "shows"),
        format!("{MOVIES}&titleId=7"),
        format!("{MOVIES}&titleId=2&copyId=41"),
        format!("{MOVIES}&page=0"),
    ] {
        assert_eq!(
            call(&app, "GET", &url, OWNER, None).await.0,
            StatusCode::BAD_REQUEST,
            "{url}"
        );
    }
    let report = get_ok(&app, MOVIES).await;
    assert_eq!(report["managerCurrent"], true, "{report}");
    let title = |id: i64| {
        report["titles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()
    };
    assert_eq!(title(1)["group"], "shared", "{report}");
    assert_eq!(title(1)["binding"], "movies-hd");
    assert_eq!(title(1)["editions"], json!(["Extended", "Theatrical"]));
    assert_eq!(title(2)["group"], "managerOnly");
    assert_eq!(title(2)["retained"], true);
    assert_eq!(title(2)["binding"], json!(null));
    assert_eq!(title(8)["retained"], false);
    assert_eq!(title(3)["group"], "plexOnly");
    assert_eq!(title(4)["group"], "unverified");
    assert_eq!(title(5)["group"], "duplicate");
    assert_eq!(title(6)["group"], "duplicate");
    assert_eq!(report["queue"][0]["competing"], true);
    assert_eq!(report["queue"][0]["unresolved"], true);
    assert_eq!(report["schedules"][0]["key"], "radarr:titles");
    let detail = get_ok(&app, &format!("{MOVIES}&titleId=1&copyId=41")).await;
    assert_eq!(detail["scoring"]["managerScore"], 115, "{detail}");
    assert_eq!(
        detail["scoring"]["managerOffers"].as_array().unwrap().len(),
        1
    );
    assert_eq!(detail["scoring"]["managerOffers"][0]["score"], 120);
    assert_eq!(detail["scoring"]["native"]["profile"], "movies-hd");
    assert_eq!(
        detail["scoring"]["native"]["offers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!detail.to_string().contains("PRIVATE-"));
    assert!(!detail.to_string().contains("hidden/"));
    let tv = get_ok(
        &app,
        "/api/v1/setup/comparison?manager=sonarr&library=sonarr&section=shows",
    )
    .await;
    assert_eq!(tv["sections"].as_array().unwrap().len(), 1);
    assert_eq!(tv["section"]["definitionId"], "tv");
    assert_eq!(tv["scopes"].as_array().unwrap().len(), 3);
    assert_eq!(tv["scopes"][1]["season"], 0, "{tv}");
    assert_eq!(tv["scopes"][1]["manager"], false);
    assert_eq!(tv["scopes"][2]["episode"], 1);
    assert_eq!(tv["scopes"][2]["manager"], json!(null));
    assert_eq!(tv["scopes"][2]["native"], true);
    sqlx::query("UPDATE integration_health SET last_ok_at=now()-interval '7 days' WHERE integration='radarr'").execute(pool).await.unwrap();
    let stale = get_ok(&app, &format!("{MOVIES}&group=unverified")).await;
    assert_eq!(stale["managerCurrent"], false);
    assert_eq!(stale["titles"].as_array().unwrap().len(), 5);
    assert_eq!(
        super::path_change::job_and_permission_snapshot(pool).await,
        before
    );
    assert!(transport.calls_sent().is_empty());
    sqlx::raw_sql(
        "UPDATE integration_health SET last_ok_at=now();
         UPDATE copies SET arr_custom_formats=ARRAY['https://example.invalid/?token=PRIVATE-LEAK'],
            edition_label='apikey=PRIVATE-CUT';
         UPDATE download_claims SET status='token=PRIVATE-STATUS';
         UPDATE section_evidence SET total=6,unmatched='[{\"title\":\"Unlinked\",\"tmdb\":812}]' WHERE library='films';
         INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('retained','retained',
            '{\"kind\":\"movie\",\"choices\":{\"mode\":\"native\",\"profile\":\"movies-uhd\",\"displayName\":\"Local\",\"visible\":true},\"destinations\":[],
             \"plexSource\":{\"source\":\"plex\",\"machine\":\"machine\",\"section\":\"1\",\"kind\":\"movie\"}}');
         INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by) VALUES ('retained','movie',515,false,'owner');")
        .execute(pool).await.unwrap();
    let safe = get_ok(&app, MOVIES).await;
    assert!(!safe.to_string().contains("PRIVATE-"));
    assert_eq!(safe["nativeProfile"], "movies-uhd");
    let items = safe["titles"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|t| t["title"] == "Unlinked" && t["group"] == "plexOnly")
    );
    assert!(items.iter().any(|t| t["id"] == 8 && t["retained"] == true));
    sqlx::query("UPDATE copies SET arr_custom_formats='{}',edition_label='Theatrical'")
        .execute(pool)
        .await
        .unwrap();
    let selected = get_ok(&app, &format!("{MOVIES}&titleId=1&copyId=41")).await;
    assert_eq!(selected["scoring"]["native"]["profile"], "movies-uhd");
    sqlx::query("INSERT INTO titles(id,ext_key,kind,title,sort_title,tmdb_id) VALUES (99,'y','movie','Same id','y',510)").execute(pool).await.unwrap();
    let conflict = get_ok(&app, &format!("{MOVIES}&titleId=1&copyId=41")).await;
    assert_eq!(conflict["titles"][0]["group"], "duplicate");
    assert!(conflict["scoring"].is_null());
    sqlx::raw_sql(include_str!("../../rollback/0130_library_file_changes.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0129_library_replacements.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0128_scheduled_search.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0127_request_watchlists.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0126_request_issues.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0125_request_availability.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0124_viewer_withdrawals.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0123_seerr_migration.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0122_request_updates.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0121_request_targets.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0120_request_approvals.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0119_monitoring_transfer.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0118_plex_enrollment.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../rollback/0117_readable_episode_parts.sql"
    ))
    .execute(pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0116_episode_identity.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0115_section_evidence.sql"))
        .execute(pool)
        .await
        .unwrap();
    singularr::core::db::MIGRATOR.run(pool).await.unwrap();
    let missing = get_ok(&app, MOVIES).await;
    assert_eq!(missing["listingComplete"], false);
    // A real Connected listing can include a previously unknown item. Keep
    // observation evidence without introducing that item into the catalog.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE libraries SET updated_at=now() WHERE id='films'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut unknown = super::native_monitoring::item("100", "movie", "films", 811, None);
    unknown.title = format!(
        "{}https://example.invalid/?token=PRIVATE-TITLE",
        "x".repeat(250)
    );
    unknown.edition = Some("token=PRIVATE-EDITION".into());
    unknown.imdb = Some("tt1/PRIVATE-IMDB".into());
    let listed = [unknown];
    singularr::catalog::store::write_title_server(&mut tx, "plex", &listed, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let connected = get_ok(&app, MOVIES).await;
    assert_eq!(connected["listingComplete"], true);
    assert!(
        connected["titles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["tmdbId"] == 811 && t["group"] == "plexOnly")
    );
    let created: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM titles WHERE tmdb_id=811)")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!created);
    let cached: String =
        sqlx::query_scalar("SELECT unmatched::text FROM section_evidence WHERE library='films'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(!cached.contains("PRIVATE-"));
    assert!(cached.contains("Hidden"));
    assert!(!connected.to_string().contains("PRIVATE-"));
    // A new catalog match since the last pass also invalidates absence.
    sqlx::raw_sql("UPDATE titles SET imdb_id='tt765432' WHERE id=8;
       UPDATE section_evidence SET unmatched=jsonb_set(unmatched,'{0,imdb}',to_jsonb('tt765432'::text)) WHERE library='films';")
       .execute(pool).await.unwrap();
    let changed = get_ok(&app, MOVIES).await;
    assert_eq!(changed["listingComplete"], false);
    assert!(
        changed["titles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == 8 && r["group"] == "unverified")
    );
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE libraries SET updated_at=now() WHERE id='films'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut conflicts = [("a", 921), ("a", 922), ("b", 923), ("c", 924)]
        .map(|(key, id)| super::native_monitoring::item(key, "movie", "films", id, None));
    for r in &mut conflicts[2..] {
        r.imdb = Some("tt123456".into())
    }
    singularr::catalog::store::write_title_server(&mut tx, "plex", &conflicts, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let rejected = get_ok(&app, MOVIES).await;
    assert_eq!(rejected["listingComplete"], false);
    let rejected: Vec<_> = rejected["titles"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["id"].as_i64().unwrap() < 0)
        .collect();
    assert_eq!(rejected.len(), 4);
    assert!(rejected.iter().all(|t| t["group"] == "unverified"));
    db.drop_db().await;
}
