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
