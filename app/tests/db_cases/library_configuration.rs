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
    let saved = call(&app, "PATCH", &path, OWNER, Some(&edit)).await;
    assert_eq!(saved.0, StatusCode::OK);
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
    let original = get_ok(&app, &format!("{path}?revision=1")).await;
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
