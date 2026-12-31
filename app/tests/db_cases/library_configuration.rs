use super::{
    Area, Grant, Journal, Recorded, StatusCode, TestDb, call, get_ok, granted, routes, state_on,
};
use serde_json::{Value, json};
const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];
const ROUTE: &str = "/api/v1/libraries/one/configuration";

fn patch(model: &Value, choices: Value) -> String {
    json!({"binding":model["binding"],"revision":model["revision"],"choices":choices}).to_string()
}

#[tokio::test]
async fn discovered_library_configuration_survives_sync_conflicts_and_machine_changes() {
    let Some(db) = TestDb::new("library_editor").await else {
        return;
    };
    let p = &db.pool;
    sqlx::query("INSERT INTO libraries(id,name,kind,integration,section_key,machine_id,managed_by)
        VALUES ('one','Cinema','movie','plex','1','A','radarr'),
         ('two','Archive','movie','plex','2','A','radarr'),('shows','TV','show','plex','3','A','sonarr'),
         ('unverified','New','movie','plex','4',NULL,NULL)").execute(p).await.unwrap();
    let state = state_on(
        p,
        Journal::new(),
        &[("RADARR_API_KEY", "fixture"), ("SONARR_API_KEY", "fixture")],
        Recorded::new(),
    );
    let (read_key, _) = granted(
        &state,
        "Library reader",
        vec![Grant::only(Area::Library, &[])],
    )
    .await;
    let (edit_key, _) = granted(
        &state,
        "Library editor",
        vec![Grant::only(
            Area::Library,
            &[("singularr", &["configuration"])],
        )],
    )
    .await;
    let app = routes::router(state);
    sqlx::query("UPDATE libraries SET locations=ARRAY['/private-mount'] WHERE id='one'")
        .execute(p)
        .await
        .unwrap();
    for path in ["/api/v1/workspace", "/api/v1/libraries"] {
        assert!(
            get_ok(&app, path)
                .await
                .to_string()
                .contains("/private-mount")
        );
        let (status, _, data) =
            call(&app, "GET", path, &[("authorization", &read_key)], None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!data.to_string().contains("/private-mount"));
    }
    let first = get_ok(&app, ROUTE).await;
    assert_eq!(first["revision"], 0);
    assert!(first["configurationId"].is_null());
    assert_eq!(first["binding"]["machine"], "A");
    assert!(
        first["managers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["id"] != "sonarr")
    );
    let shows = get_ok(&app, "/api/v1/libraries/shows/configuration").await;
    assert!(
        shows["managers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["id"] != "radarr")
    );
    let choices = json!({"displayName":"Weekend films","mode":"catalog","visible":false});
    let invalid = patch(
        &first,
        json!({"displayName":"Weekend","mode":"connected","manager":"sonarr","profile":"anything","visible":true}),
    );
    assert_eq!(
        call(&app, "PATCH", ROUTE, OWNER, Some(&invalid)).await.0,
        StatusCode::BAD_REQUEST
    );
    let body = patch(&first, choices.clone());
    assert_eq!(
        call(
            &app,
            "PATCH",
            ROUTE,
            &[("authorization", &read_key)],
            Some(&body)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let editor = [("authorization", edit_key.as_str())];
    let (a, b) = tokio::join!(
        call(&app, "PATCH", ROUTE, &editor, Some(&body)),
        call(&app, "PATCH", ROUTE, &editor, Some(&body))
    );
    assert!(
        (a.0 == StatusCode::OK && b.0 == StatusCode::CONFLICT)
            || (b.0 == StatusCode::OK && a.0 == StatusCode::CONFLICT)
    );
    let saved = get_ok(&app, ROUTE).await;
    assert_eq!(saved["revision"], 1);
    assert!(saved["configurationId"].is_string());
    assert_eq!(
        get_ok(&app, "/api/v1/libraries/two/configuration").await["revision"],
        0
    );
    sqlx::query("UPDATE libraries SET name='Renamed by Plex', managed_by='other' WHERE id='one'")
        .execute(p)
        .await
        .unwrap();
    let renamed = get_ok(&app, ROUTE).await;
    assert_eq!(renamed["configurationId"], saved["configurationId"]);
    assert_eq!(renamed["observedName"], "Renamed by Plex");
    assert_eq!(renamed["choices"]["displayName"], "Weekend films");
    let listing = get_ok(&app, "/api/v1/libraries").await;
    let row = listing["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "one")
        .unwrap();
    assert_eq!(row["name"], "Weekend films");
    assert_eq!(row["management"], "catalog");
    assert_eq!(row["sidebarHidden"], true);
    assert!(row["manager"].is_null());
    let workspace = get_ok(&app, "/api/v1/workspace").await;
    let row = workspace["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "one")
        .unwrap();
    assert_eq!(row["name"], "Weekend films");
    assert_eq!(row["sidebarHidden"], true);
    let replay = patch(&renamed, choices);
    assert_eq!(
        call(&app, "PATCH", ROUTE, OWNER, Some(&replay)).await.2["revision"],
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM events WHERE kind='library_configuration_saved'"
        )
        .fetch_one(p)
        .await
        .unwrap(),
        1
    );
    let connected = first["managers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "radarr")
        .unwrap();
    let selected = connected["profiles"][0].as_str().unwrap();
    let connected_choices =
        json!({"mode":"connected","manager":"radarr","profile":selected,"visible":true});
    assert_eq!(
        call(
            &app,
            "PATCH",
            ROUTE,
            OWNER,
            Some(&patch(&renamed, connected_choices))
        )
        .await
        .2["revision"],
        2
    );
    let next = get_ok(&app, ROUTE).await;
    let native = next["nativeProfiles"][0].as_str().unwrap();
    assert_eq!(
        call(
            &app,
            "PATCH",
            ROUTE,
            OWNER,
            Some(&patch(
                &next,
                json!({"mode":"native","profile":native,"visible":true})
            ))
        )
        .await
        .2["revision"],
        3
    );
    sqlx::query("UPDATE libraries SET machine_id='B' WHERE id='one'")
        .execute(p)
        .await
        .unwrap();
    let replaced = get_ok(&app, ROUTE).await;
    assert_eq!(replaced["revision"], 0);
    assert_eq!(
        call(&app, "PATCH", ROUTE, OWNER, Some(&body)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/libraries/unverified/configuration",
            OWNER,
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM owner_library_configurations")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(count, 1);
    // A complete rediscovery can recreate the observation with the same bound identity.
    use singularr::catalog::store::{self, ServerLibraryWrite};
    let mut tx = p.begin().await.unwrap();
    store::lock_inventory(&mut tx).await.unwrap();
    store::write_server_libraries(&mut tx, "plex", &[])
        .await
        .unwrap();
    store::write_server_libraries(
        &mut tx,
        "plex",
        &[ServerLibraryWrite {
            id: "one".into(),
            name: "Returned".into(),
            kind: "movie".into(),
            integration: "plex".into(),
            section_key: "1".into(),
            managed_by: None,
            locations: vec![],
        }],
    )
    .await
    .unwrap();
    store::write_server_machine(&mut tx, "plex", Some("A"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let returned = get_ok(&app, ROUTE).await;
    assert_eq!(returned["configurationId"], saved["configurationId"]);
    assert_eq!(returned["revision"], 3);
    assert_eq!(returned["observedName"], "Returned");
    db.drop_db().await;
}

#[tokio::test]
async fn library_configuration_downgrade_keeps_owner_choices_for_the_next_upgrade() {
    let Some(db) = TestDb::bare("library_editor_rollback").await else {
        return;
    };
    let p = &db.pool;
    singularr::core::db::MIGRATOR.run_to(51, p).await.unwrap();
    sqlx::query("INSERT INTO owner_library_configurations(source,machine,section,kind,mode,visible,display_name)
        VALUES('plex','server','1','movie','catalog',true,'Saved')").execute(p).await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../rollback/0051_library_configuration.sql"
    ))
    .execute(p)
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT max(version) FROM _sqlx_migrations")
            .fetch_one(p)
            .await
            .unwrap(),
        50
    );
    singularr::core::db::MIGRATOR.run_to(51, p).await.unwrap();
    let name: String = sqlx::query_scalar("SELECT display_name FROM owner_library_configurations")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(name, "Saved");
    db.drop_db().await;
}

#[tokio::test]
async fn owned_libraries_round_trip_without_changing_files_or_discovered_sections() {
    let Some(db) = TestDb::new("defined_libraries").await else {
        return;
    };
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let family = root.join("Family");
    std::fs::create_dir_all(&family).unwrap();
    std::fs::write(family.join("held.mkv"), b"held").unwrap();
    let root_name = root.to_str().unwrap();
    let state = state_on(
        &db.pool,
        Journal::new(),
        &[("SINGULARR_NATIVE_MOVIE_ROOT", root_name)],
        Recorded::new(),
    );
    let (reader, _) = granted(
        &state,
        "Library reader",
        vec![Grant::only(Area::Library, &[])],
    )
    .await;
    let (editor, _) = granted(
        &state,
        "Limited editor",
        vec![Grant::only(
            Area::Library,
            &[("singularr", &["configuration"])],
        )],
    )
    .await;
    let app = routes::router(state);
    let base = "/api/v1/libraries";
    let folder = get_ok(&app, "/api/v1/libraries/folders?kind=movie").await;
    assert_eq!(folder["children"], json!(["Family"]));
    assert_eq!(folder["visible"], true);
    assert!(folder["availableBytes"].is_number());
    let headers = [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", "library-fixture"),
    ];
    let mut d = json!({"kind":"movie","choices":{"displayName":"Weekend","mode":"catalog","visible":true},"destinations":[{"root":root_name,"relative":"Family"}]});
    let bad = json!({"kind":"movie","choices":d["choices"],"destinations":[{"root":root_name,"relative":".."}]});
    assert_eq!(
        call(&app, "POST", base, &headers, Some(&bad.to_string()))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let unavailable = json!({"kind":"movie","choices":d["choices"],"destinations":[{"root":root_name,"relative":"Absent"}]});
    assert_eq!(
        call(&app, "POST", base, &headers, Some(&unavailable.to_string()))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &app,
            "POST",
            base,
            &[("authorization", &reader), ("idempotency-key", "read")],
            Some(&d.to_string())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/libraries/folders?kind=movie",
            &[("authorization", &reader)],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let payload = d.to_string();
    let (a, b) = tokio::join!(
        call(&app, "POST", base, &headers, Some(&payload)),
        call(&app, "POST", base, &headers, Some(&payload))
    );
    assert!(
        (a.0 == StatusCode::CREATED && b.0 == StatusCode::OK)
            || (b.0 == StatusCode::CREATED && a.0 == StatusCode::OK)
    );
    assert_eq!(a.2["id"], b.2["id"]);
    let id = a.2["id"].as_str().unwrap();
    let path = format!("{base}/{id}");
    let listed = get_ok(&app, base).await;
    assert_eq!(listed["canCreate"], true);
    assert!(
        listed["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == id && r["ownerDefined"] == true)
    );
    d["choices"]["displayName"] = json!("Weekend renamed");
    assert_eq!(
        call(&app, "POST", base, &headers, Some(&d.to_string()))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let edit = json!({"revision":1,"definition":d}).to_string();
    let auth = [("authorization", editor.as_str())];
    let (_, _, mut limited) = call(&app, "GET", &path, &auth, None).await;
    assert_eq!(limited["definition"]["destinations"], json!([]));
    limited["definition"]["choices"]["displayName"] = json!("Weekend renamed");
    let rename = json!({"revision":1,"definition":limited["definition"]}).to_string();
    let saved = call(&app, "PATCH", &path, &auth, Some(&rename)).await;
    assert_eq!(saved.0, StatusCode::OK);
    assert_eq!(saved.2["definition"]["destinations"], json!([]));
    assert_eq!(
        get_ok(&app, &path).await["definition"]["destinations"],
        d["destinations"]
    );
    let same = json!({"revision":2,"definition":limited["definition"]}).to_string();
    let echoed = call(&app, "PATCH", &path, &auth, Some(&same)).await;
    assert_eq!(echoed.0, StatusCode::OK);
    assert_eq!(echoed.2["definition"]["destinations"], json!([]));
    assert_eq!(saved.2["revision"], 2);
    assert_eq!(
        call(&app, "PATCH", &path, OWNER, Some(&edit)).await.0,
        StatusCode::CONFLICT
    );
    let mut show = d.clone();
    show["kind"] = json!("show");
    show["destinations"] = json!([]);
    let created = call(
        &app,
        "POST",
        base,
        &[OWNER[0], ("idempotency-key", "show")],
        Some(&show.to_string()),
    )
    .await;
    assert_eq!(created.0, StatusCode::CREATED);
    assert_ne!(created.2["id"], id);
    // How imports arrive: said, kept when a client leaves it out, and a copy is no choice at all.
    let shows = format!("{base}/{}", created.2["id"].as_str().unwrap());
    let mut revision = json!(1);
    for (said, kept) in [
        (Some("hardlink"), json!("hardlink")),
        (None, json!("hardlink")),
        (Some("symlink"), json!("symlink")),
        (Some("move"), json!("move")),
        (Some("copy"), json!(null)),
        (Some("copy"), json!(null)),
    ] {
        let mut definition = show.clone();
        if let Some(said) = said {
            definition["importMode"] = json!(said);
        }
        let body = json!({"revision": revision, "definition": definition}).to_string();
        let (status, _, now) = call(&app, "PATCH", &shows, OWNER, Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "{said:?}: {now}");
        assert_eq!(now["definition"]["importMode"], kept, "{said:?}");
        revision = now["revision"].clone();
    }
    assert_eq!(revision, 5, "the same choice again is no change");
    show["importMode"] = json!("borrow");
    let body = json!({"revision": revision, "definition": show}).to_string();
    let refused = call(&app, "PATCH", &shows, OWNER, Some(&body)).await.0;
    assert!(refused.is_client_error(), "{refused}");
    assert_eq!(
        call(&app, "DELETE", &format!("{path}?revision=1"), OWNER, None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    for _ in 0..2 {
        assert_eq!(
            call(&app, "DELETE", &format!("{path}?revision=2"), OWNER, None)
                .await
                .0,
            StatusCode::NO_CONTENT
        );
    }
    let again = call(&app, "POST", base, &headers, Some(&payload)).await;
    assert_eq!(again.2["archived"], true);
    assert_eq!(
        get_ok(&app, &path).await["definition"]["choices"]["displayName"],
        "Weekend renamed"
    );
    for url in [base, "/api/v1/workspace"] {
        let v = get_ok(&app, url).await;
        let rows = v["libraries"].as_array().unwrap();
        assert!(rows.iter().all(|r| r["id"] != id));
        assert!(rows.iter().any(|r| r["id"] == created.2["id"]));
    }
    for route in [path.clone(), format!("{path}?revision=1")] {
        let (status, _, limited) =
            call(&app, "GET", &route, &[("authorization", &reader)], None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(limited["definition"]["destinations"], json!([]));
    }
    let original = get_ok(&app, &format!("{path}?revision=1")).await;
    assert!(
        !original["definition"]["destinations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(original["definition"]["choices"]["displayName"], "Weekend");
    assert_eq!(original["archived"], false);
    assert_eq!(std::fs::read(family.join("held.mkv")).unwrap(), b"held");
    std::fs::remove_dir_all(root).unwrap();
    db.drop_db().await;
}

#[tokio::test]
async fn defined_library_revision_history_survives_the_0052_rollback() {
    let Some(db) = TestDb::bare("defined_library_rollback").await else {
        return;
    };
    let p = &db.pool;
    singularr::core::db::MIGRATOR.run_to(52, p).await.unwrap();
    sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition) VALUES('sample','one',$1)")
        .bind(json!({"kind":"movie","choices":{"displayName":"Saved","mode":"catalog","visible":true},"destinations":[]})).execute(p).await.unwrap();
    sqlx::query("UPDATE defined_libraries SET archived=true,revision=2 WHERE id='sample'")
        .execute(p)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0052_defined_libraries.sql"))
        .execute(p)
        .await
        .unwrap();
    singularr::core::db::MIGRATOR.run_to(52, p).await.unwrap();
    let history:Vec<(i64,bool)>=sqlx::query_as("SELECT revision,archived FROM defined_library_revisions WHERE library_id='sample' ORDER BY revision").fetch_all(p).await.unwrap();
    assert_eq!(history, vec![(1, false), (2, true)]);
    db.drop_db().await;
}

#[tokio::test]
async fn guided_library_checks_discovery_inside_the_save_transaction() {
    let Some(db) = TestDb::new("guided_library").await else {
        return;
    };
    let pool = &db.pool;
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES ('plex','plex');
        INSERT INTO libraries(id,name,kind,integration,section_key,machine_id)
        VALUES ('one','Cinema','movie','plex','1','A');",
    )
    .execute(pool)
    .await
    .unwrap();
    let app = routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));
    let first = get_ok(&app, ROUTE).await;
    let choices = json!({"displayName":"Cinema","mode":"catalog","visible":true});
    let d =
        json!({"kind":"movie","choices":choices,"destinations":[],"plexSource":first["binding"]});
    let payload = d.to_string();
    let key = [OWNER[0], ("idempotency-key", "guided")];
    let create = "/api/v1/libraries?sourceLibrary=one&sourceRevision=0";
    // A different tab changes visibility after the editor's last read.
    let change = patch(
        &first,
        json!({"displayName":"Cinema","mode":"catalog","visible":false}),
    );
    assert_eq!(
        call(&app, "PATCH", ROUTE, OWNER, Some(&change)).await.0,
        StatusCode::OK
    );
    for stale in [
        create,
        "/api/v1/libraries?sourceLibrary=two&sourceRevision=1",
        "/api/v1/libraries?sourceLibrary=one",
    ] {
        assert_eq!(
            call(&app, "POST", stale, &key, Some(&payload)).await.0,
            StatusCode::CONFLICT
        );
    }
    let fresh = "/api/v1/libraries?sourceLibrary=one&sourceRevision=1";
    let created = call(&app, "POST", fresh, &key, Some(&payload)).await;
    assert_eq!(created.0, StatusCode::CREATED);
    let id = created.2["id"].as_str().unwrap();
    let path = format!("/api/v1/libraries/{id}?sourceLibrary=one&sourceRevision=1");
    let edit = json!({"revision":1,"definition":d}).to_string();
    sqlx::query(
        "INSERT INTO libraries(id,name,kind,integration,section_key,machine_id,updated_at)
        VALUES ('other','New','movie','plex','2','A',now()+interval '1 minute')",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        call(&app, "PATCH", &path, OWNER, Some(&edit)).await.0,
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE libraries SET machine_id='replacement' WHERE id='one'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        call(&app, "PATCH", &path, OWNER, Some(&edit)).await.0,
        StatusCode::CONFLICT
    );
    let replay = call(&app, "POST", fresh, &key, Some(&payload)).await;
    assert_eq!(replay.0, StatusCode::OK);
    assert_eq!(replay.2["id"], id);
    db.drop_db().await;
}

#[tokio::test]
async fn plex_links_follow_typed_server_identity_and_release_the_section_on_archive() {
    let Some(db) = TestDb::new("plex_library_link").await else {
        return;
    };
    let pool = &db.pool;
    sqlx::raw_sql("INSERT INTO engine_state(engine,kind) VALUES ('source-a','plex'),('source-b','plex'),('other','sonarr');
        INSERT INTO libraries(id,name,kind,integration,section_key,machine_id) VALUES
        ('s1','Cinema','movie','source-a','1','original'),('s2','Cinema','movie','source-b','1','second'),
        ('s3','Cinema','show','source-a','2','original'),('s4','Cinema','movie','other','1','second');
        INSERT INTO titles(ext_key,kind,title,sort_title,tmdb_id) VALUES
        ('m1','movie','First','First',1),('m2','movie','Second','Second',2);
        INSERT INTO title_server(server,rating_key,library_id,title_id,edition)
          SELECT i.server,i.rkey,i.lib,t.id,i.edition FROM
          (VALUES ('source-a','1','s1','m1','Theatrical'),('source-a','2','s1','m1','Extended'),
                  ('source-b','1','s2','m2','Theatrical')) i(server,rkey,lib,key,edition)
          JOIN titles t ON t.ext_key=i.key;
        INSERT INTO movie_browse_titles(title_id,item,facets,search_text)
          SELECT id,jsonb_build_object('title',title,'id','movie-'||tmdb_id),'{}',title FROM titles WHERE ext_key IN ('m1','m2');
        UPDATE movie_browse_state SET ready=true;")
        .execute(pool).await.unwrap();
    let app = routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));
    let options = get_ok(&app, "/api/v1/libraries/options").await;
    let options = options["plexSources"].as_array().unwrap();
    assert_eq!(options.len(), 3);
    let source = options
        .iter()
        .find(|x| x["binding"]["source"] == "source-a" && x["binding"]["section"] == "1")
        .unwrap()["binding"]
        .clone();
    let d = json!({"kind":"movie","choices":{"displayName":"My Cinema","mode":"catalog","visible":true},"destinations":[],"plexSource":source});
    let payload = d.to_string();
    let a = [OWNER[0], ("idempotency-key", "a")];
    let b = [OWNER[0], ("idempotency-key", "b")];
    let (left, right) = tokio::join!(
        call(&app, "POST", "/api/v1/libraries", &a, Some(&payload)),
        call(&app, "POST", "/api/v1/libraries", &b, Some(&payload))
    );
    let (winner, other_key) = if left.0 == StatusCode::CREATED {
        assert_eq!(right.0, StatusCode::CONFLICT);
        (&left.2, b)
    } else {
        assert_eq!(left.0, StatusCode::CONFLICT);
        assert_eq!(right.0, StatusCode::CREATED);
        (&right.2, a)
    };
    let id = winner["id"].as_str().unwrap();
    let path = format!("/api/v1/libraries/{id}");
    let browse = format!("/api/v1/library/movies/browse?library={id}");
    let verify = get_ok(&app, &browse).await;
    assert_eq!(verify["total"], 1);
    assert_eq!(super::table_rows(&verify)[0]["title"], "First");
    let listing = get_ok(&app, "/api/v1/workspace").await;
    let entries = listing["libraries"].as_array().unwrap();
    assert!(entries.iter().any(|r| r["id"] == "s2"));
    assert!(!entries.iter().any(|r| r["id"] == "s1"));
    assert_eq!(entries.iter().find(|r| r["id"] == id).unwrap()["titles"], 1);
    // A legacy editor can rename a linked definition without clearing its source.
    let mut legacy = d.clone();
    legacy.as_object_mut().unwrap().remove("plexSource");
    legacy["choices"]["displayName"] = json!("New name");
    let edit = json!({"revision":1,"definition":legacy}).to_string();
    let updated = call(&app, "PATCH", &path, OWNER, Some(&edit)).await;
    assert_eq!(updated.0, StatusCode::OK);
    assert_eq!(updated.2["definition"]["plexSource"], source);
    sqlx::query("UPDATE libraries SET machine_id='replacement' WHERE id='s1'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get_ok(&app, &browse).await["libraryTotal"], 0);
    assert_eq!(
        get_ok(&app, &format!("{browse}&select=ids")).await["ids"],
        json!([])
    );
    sqlx::query("UPDATE libraries SET machine_id='original',name='New Plex name' WHERE id='s1'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get_ok(&app, &browse).await["total"], 1);
    let wrong = json!({"revision":2,"definition":{"plexSource":{"kind":"show", "source":"source-a","machine":"original","section":"2"},
                  "kind":"movie","choices":d["choices"],"destinations":[]}});
    assert_eq!(
        call(&app, "PATCH", &path, OWNER, Some(&wrong.to_string()))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let unlink = json!({"revision":2,"definition":legacy,"unlinkPlexSource":true});
    assert_eq!(
        call(&app, "PATCH", &path, OWNER, Some(&unlink.to_string()))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(get_ok(&app, &browse).await["total"], 0);
    assert_eq!(
        get_ok(&app, &format!("{path}?revision=2")).await["definition"]["plexSource"],
        source
    );
    let next = call(
        &app,
        "POST",
        "/api/v1/libraries",
        &other_key,
        Some(&payload),
    )
    .await;
    assert_eq!(next.0, StatusCode::CREATED);
    assert_eq!(
        call(
            &app,
            "DELETE",
            &format!(
                "/api/v1/libraries/{}?revision=1",
                next.2["id"].as_str().unwrap()
            ),
            OWNER,
            None
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        get_ok(&app, "/api/v1/workspace").await["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "s1")
    );
    db.drop_db().await;
}
