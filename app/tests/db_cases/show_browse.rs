//! Live Shows uses local title IDs even for shows without a provider ID.
use super::{Journal, Recorded, StatusCode, TestDb, call, get_ok, routes, state_on, table_rows};
use serde_json::json;

const BROWSE: &str = "/api/v1/library/shows/browse";

#[tokio::test]
async fn discovered_shows_respect_actual_holdings_and_refresh_after_an_episode_arrives() {
    let Some(db) = TestDb::new("show_sections").await else {
        return;
    };
    let pool = &db.pool;
    let app = routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));
    sqlx::raw_sql("INSERT INTO engine_state(engine,kind) VALUES ('screen','plex'),('tv','jellyfin'),('series','sonarr');
        INSERT INTO libraries(id,name,kind,integration,section_key,machine_id,managed_by) VALUES
          ('east','Shows','show','screen','1','one','series'),
          ('west','Shows','show','tv','2','','series'),
          ('series','Manager','show','series',NULL,'',NULL);
        INSERT INTO titles(ext_key,kind,title,sort_title)
          VALUES ('a','show','Missing','missing'), ('b','show','On screen','on screen');
        INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,episode_count,file_count,monitored)
          SELECT 'series',id,id,'series',10,0,true FROM titles WHERE kind='show';
        INSERT INTO title_server(server,rating_key,library_id,title_id,edition)
          SELECT 'tv',ext_key,'west',id,'' FROM titles WHERE ext_key='b';")
        .execute(pool).await.unwrap();
    for (section, title) in [("east", "Missing"), ("west", "On screen")] {
        let url = format!("{BROWSE}?library={section}&view=missing");
        let list = get_ok(&app, &url).await;
        let rows = table_rows(&list);
        assert_eq!(list["total"], 1);
        assert_eq!(list["episodes"], 10);
        assert_eq!(rows[0]["title"], title);
        let selected = get_ok(&app, &format!("{url}&select=ids")).await;
        assert_eq!(selected["ids"], json!([rows[0]["selectionId"]]));
    }
    sqlx::query("UPDATE title_engines SET file_count=10 WHERE title_id=(SELECT id FROM titles WHERE ext_key='a')")
        .execute(pool).await.unwrap();
    let url = format!("{BROWSE}?library=east&view=missing");
    let selected = get_ok(&app, &format!("{url}&select=ids")).await;
    assert_eq!(selected["ids"], json!([]));
    let current = get_ok(&app, &url).await;
    assert_eq!(current["views"]["missing"], 0);
    assert_eq!(current["have"], 10);
    assert!(table_rows(&current).is_empty());
    db.drop_db().await;
}

#[tokio::test]
async fn show_pages_are_bounded_and_selection_follows_the_actual_membership() {
    let Some(db) = TestDb::new("show_pages").await else {
        return;
    };
    let pool = &db.pool;
    let state = state_on(pool, Journal::new(), &[], Recorded::new());
    let stamp = format!("{}:fixture", &state.policy.current().hash[..16]);
    let app = routes::router(state);
    let query = |args: &str| format!("{BROWSE}?{args}");
    let empty = get_ok(&app, BROWSE).await;
    assert_eq!(empty["total"], 0);
    sqlx::raw_sql("INSERT INTO engine_state(engine,kind) VALUES ('screen','plex'),('series','sonarr');
        INSERT INTO libraries(id,name,kind,integration,section_key,machine_id) VALUES
          ('east','Shows','show','screen','1','one'),('west','Shows','show','screen','2','one'),
          ('managed','Manager','show','series',NULL,'');
        INSERT INTO titles(ext_key,kind,title,sort_title,network,status,genres,next_airing)
          VALUES ('a','show','The Signal','signal','North','Continuing',ARRAY['Drama','Mystery'],now()+interval '2 days'),
                 ('b','show','Signal','signal','South','Ended',ARRAY['Drama'],NULL),
                 ('c','show','Signal 10','signal 10','North','Continuing',ARRAY['Comedy'],now()+interval '21 days'),
                 ('movie','movie','Another','another',NULL,NULL,'{}',NULL);
        INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,episode_count,file_count,monitored,added_at)
          SELECT 'series',id,id,'managed',10,CASE WHEN ext_key='a' THEN 2 ELSE 10 END,
           ext_key<>'b',CASE WHEN ext_key='a' THEN now() END FROM titles WHERE kind='show';
        INSERT INTO title_server(server,rating_key,library_id,title_id,edition)
          SELECT 'screen',ext_key,CASE WHEN ext_key='b' THEN 'west' ELSE 'east' END,id,''
          FROM titles WHERE kind='show';")
        .execute(pool).await.unwrap();
    let first = get_ok(&app, &query("size=1")).await;
    assert_eq!(first["total"], 3);
    assert_eq!(first["episodes"], 30);
    assert_eq!(first["have"], 22);
    assert_eq!(first["views"]["recent"], 1);
    assert_eq!(first["views"]["unmonitored"], 1);
    assert_eq!(first["views"]["monitored"], 2);
    assert_eq!(first["views"]["wanted"], 1);
    let wanted = get_ok(&app, &query("view=wanted")).await;
    assert_eq!(table_rows(&wanted)[0]["title"], "The Signal");
    let watching = get_ok(&app, &query("view=monitored")).await;
    assert_eq!(watching["total"], 2);
    assert_eq!(first["views"]["missing"], 1);
    assert_eq!(first["views"]["soon"], 1);
    assert_eq!(first["views"]["continuing"], 2);
    assert_eq!(first["facets"]["genre"]["Drama"], 2);
    let a = &table_rows(&first)[0];
    assert_eq!(a["title"], "The Signal");
    let second = get_ok(&app, &query("size=1&page=2&facets=false")).await;
    assert_eq!(second["facets"], json!({}));
    let b = &table_rows(&second)[0];
    assert_eq!(b["title"], "Signal");
    assert_ne!(a["selectionId"], b["selectionId"]);
    let ids = get_ok(&app, &query("select=ids&size=1")).await;
    assert_eq!(ids["ids"].as_array().unwrap().len(), 3);
    assert_eq!(ids["ids"][0], a["selectionId"]);
    assert_eq!(ids["ids"][1], b["selectionId"]);
    assert_eq!(ids["rows"], json!([]));
    let last = get_ok(&app, &query("size=2&page=9223372036854775807")).await;
    assert_eq!(table_rows(&last).len(), 1);
    assert_eq!(table_rows(&last)[0]["title"], "Signal 10");
    let north = get_ok(&app, &query("q=north%20signal&sort=episodes&dir=desc")).await;
    assert_eq!(north["total"], 2);
    assert_eq!(table_rows(&north)[0]["title"], "Signal 10");
    let filtered = get_ok(
        &app,
        &query("filters=%7B%22network%22%3A%5B%22North%22%5D%2C%22genre%22%3A%5B%22Drama%22%5D%7D"),
    )
    .await;
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["facets"]["network"]["South"], 1);
    assert_eq!(filtered["facets"]["genre"]["Comedy"], 1);
    assert_eq!(get_ok(&app, &query("view=ended")).await["total"], 1);
    assert_eq!(get_ok(&app, &query("view=soon")).await["total"], 1);
    assert_eq!(get_ok(&app, &query("library=managed")).await["total"], 3);
    assert_eq!(get_ok(&app, &query("library=Shows")).await["total"], 0);
    let east = get_ok(&app, &query("library=east&size=1")).await;
    assert_eq!(east["libraryTotal"], 2);
    assert_eq!(east["episodes"], 20);
    assert_eq!(east["have"], 12);
    assert_eq!(east["facets"]["network"], json!({"North":2}));
    let options = get_ok(&app, "/api/v1/libraries/options").await;
    let source = options["plexSources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["binding"]["section"] == "1")
        .unwrap()["binding"]
        .clone();
    let definition = json!({"kind":"show","choices":{"displayName":"East","mode":"catalog","visible":true},"destinations":[],"plexSource":source});
    let (status, _, created) = call(
        &app,
        "POST",
        "/api/v1/libraries",
        &[
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", "east"),
        ],
        Some(&definition.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let defined = created["id"].as_str().unwrap();
    for library in ["east", defined] {
        let scoped = get_ok(&app, &query(&format!("library={library}&select=ids"))).await;
        assert_eq!(scoped["ids"], json!([ids["ids"][0], ids["ids"][2]]));
    }
    sqlx::query("DELETE FROM title_server WHERE library_id='east'")
        .execute(pool)
        .await
        .unwrap();
    for library in ["east", defined] {
        let scoped = get_ok(&app, &query(&format!("library={library}&select=ids"))).await;
        assert_eq!(scoped["ids"], json!([]));
        assert_eq!(scoped["libraryTotal"], 0);
    }
    for invalid in [
        "size=251",
        "size=0",
        "page=0",
        "view=no",
        "sort=no",
        "dir=no",
        "select=no",
        "filters=bad",
        "filters=%7B%22rt%22%3A%5B%22min%3D101%22%5D%7D",
    ] {
        let (status, _, _) = call(
            &app,
            "GET",
            &query(invalid),
            &[("x-auth-request-email", "owner@example.com")],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    }
    sqlx::query("INSERT INTO titles(ext_key,kind,title,sort_title) SELECT 'test-'||n,'show','Title '||n,'title' FROM generate_series(1,9997) n")
        .execute(pool).await.unwrap();
    let start = std::time::Instant::now();
    let cold = get_ok(&app, BROWSE).await;
    let cold_time = start.elapsed();
    assert_eq!(table_rows(&cold).len(), 100);
    let start = std::time::Instant::now();
    let tail = get_ok(&app, &query("page=100&facets=false")).await;
    let warm_time = start.elapsed();
    assert_eq!(table_rows(&tail).len(), 100);
    assert_eq!(table_rows(&tail)[99]["title"], "Title 9997");
    let bytes = |v: &serde_json::Value| serde_json::to_vec(v).unwrap().len();
    eprintln!(
        "10,000 shows, first block {} bytes in {cold_time:?}, last block {} bytes in {warm_time:?}",
        bytes(&cold),
        bytes(&tail)
    );
    let max = get_ok(&app, &query("size=250")).await;
    assert_eq!(max["total"], 10000);
    // No missing episodes on this show. Its assessed multi-episode file is
    // below cutoff in one manager only. A stale assessment proves nothing.
    sqlx::raw_sql("UPDATE libraries SET managed_by='series' WHERE id='east';
        INSERT INTO engine_state(engine,kind) VALUES ('other','sonarr');
        INSERT INTO libraries(id,name,kind,integration) VALUES ('second','Other','show','other');
        INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored,episode_count,file_count,profile)
          SELECT 'other',id,id,'second',true,10,0,'Elsewhere' FROM titles WHERE ext_key IN ('b','c');
        UPDATE title_engines SET profile='Local' WHERE engine='series';
        UPDATE title_engines SET profile='Alternate' WHERE engine='series' AND title_id IN (SELECT id FROM titles WHERE ext_key='c');
        UPDATE libraries SET managed_by='series' WHERE id='west';").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,lane,season_number,episode_numbers,
            relative_path,release_name,name_source,parsed,held,mq_score,assessed_with)
         SELECT id,'managed','series',id,741,'shows-hd',1,ARRAY[1,2],'test.mkv','test','fixture','{}','{}',-100000,$1
         FROM titles WHERE ext_key='c'").bind(stamp).execute(pool).await.unwrap();
    let below = get_ok(&app, &query("library=east&view=below")).await;
    assert_eq!(below["total"], 1);
    let title = &table_rows(&below)[0];
    assert_eq!(title["cutoffMet"], false);
    assert_eq!(title["title"], "Signal 10");
    assert_eq!(
        get_ok(&app, &query("library=east&view=below&select=ids")).await["ids"],
        json!([title["selectionId"]])
    );
    let other = get_ok(&app, &query("library=west&view=unmonitored")).await;
    assert_eq!(other["total"], 1);
    assert_eq!(other["views"]["wanted"], 0);
    assert_eq!(table_rows(&other)[0]["monitored"], false);
    assert_eq!(other["facets"]["profile"], json!({"Local":1}));
    let filtered = get_ok(
        &app,
        &query("library=west&filters=%7B%22profile%22%3A%5B%22Local%22%5D%7D&select=ids"),
    )
    .await;
    assert_eq!(
        filtered["ids"],
        json!([table_rows(&other)[0]["selectionId"]])
    );
    let sorted = get_ok(
        &app,
        &query("library=east&sort=episodes&dir=desc&select=ids"),
    )
    .await;
    assert_eq!(sorted["ids"][0], title["selectionId"]);
    sqlx::query("UPDATE copies SET assessed_with='stale:fixture'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get_ok(&app, &query("view=below")).await["total"], 0);
    assert_eq!(table_rows(&max).len(), 250);
    db.drop_db().await;
}
