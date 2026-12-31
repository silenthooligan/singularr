//! Readiness is a projection. It must not start a search or turn a discovery
//! choice into ownership of a library.
use super::{
    Area, Grant, Journal, PLEX, Recorded, StatusCode, TestDb, call, get_ok, granted, routes,
    state_on,
};
use serde_json::{Value, json};

const ROUTE: &str = "/api/v1/libraries/readiness";
const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];

fn record<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["definitionId"] == id)
        .unwrap()
}

#[tokio::test]
async fn a_section_choice_is_not_a_definition_and_never_grants_authority() {
    let Some(db) = TestDb::new("library_readiness").await else {
        return;
    };
    let pool = &db.pool;
    let transport = Recorded::new();
    let state = state_on(
        pool,
        Journal::new(),
        &[
            ("PLEX_URL", PLEX),
            ("PLEX_TOKEN", "fixture-credential"),
            ("RADARR_API_KEY", "movie-credential"),
        ],
        transport.clone(),
    );
    let (reader, _) = granted(
        &state,
        "Library reader",
        vec![Grant::only(Area::Library, &[])],
    )
    .await;
    let (other, _) = granted(&state, "Other reader", vec![Grant::only(Area::Stats, &[])]).await;
    let app = routes::router(state);
    assert_eq!(get_ok(&app, ROUTE).await["records"], json!([]));
    sqlx::raw_sql("INSERT INTO engine_state(engine,kind) VALUES ('plex','plex'),('other','jellyfin');
        INSERT INTO integration_health(integration,pass,ok,last_ok_at) VALUES('plex','server',true,now());
        INSERT INTO libraries(id,name,kind,integration,machine_id,section_key,locations) VALUES
         ('plex-1','Cinema','movie','plex','machine-private','1',ARRAY['/private-mount']),
         ('second','Cinema','movie','other','machine-other','1','{}'),
         ('shows','TV','show','plex','machine-private','2','{}'),('unbound','Older','movie','plex',NULL,'3','{}');
        INSERT INTO owner_library_configurations(source,machine,section,kind,mode,visible,profile) VALUES
         ('other','machine-other','1','movie','native',true,'movies-hd');")
        .execute(pool).await.unwrap();
    let movie = json!({"kind":"movie","choices":{"mode":"native","profile":"movies-hd","displayName":"Cinema","visible":true},"destinations":[],
        "plexSource":{"source":"plex","machine":"machine-private","section":"1","kind":"movie"}});
    let catalog = json!({"kind":"movie","choices":{"mode":"catalog","displayName":"Archive","visible":true},"destinations":[]});
    let connected = json!({"kind":"movie","choices":{"mode":"connected","manager":"radarr","displayName":"Managed","visible":true},"destinations":[]});
    sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition,archived) VALUES
       ('first','first',$1,false),('catalog','catalog',$2,false),('connected','connected',$3,false),('old','old',$2,true)")
       .bind(movie).bind(catalog).bind(connected).execute(pool).await.unwrap();
    let counts = || async {
        sqlx::query_as::<_,(i64,i64,i64)>("SELECT (SELECT count(*) FROM events),(SELECT count(*) FROM defined_libraries),(SELECT count(*) FROM owner_library_configurations)").fetch_one(pool).await.unwrap()
    };
    let before = counts().await;
    let report = get_ok(&app, ROUTE).await;
    let rows = report["records"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    let unbound = rows
        .iter()
        .find(|r| r["sourceLibrary"] == "unbound")
        .unwrap();
    assert_eq!(unbound["link"], "unverified");
    assert_eq!(unbound["discovery"]["state"], "unknown");
    assert!(unbound.get("observed").is_none());
    let first = record(&report, "first");
    assert_eq!(first["link"], "matched");
    assert_eq!(first["sourceLibrary"], "plex-1");
    assert_eq!(first["observed"]["machine"], "machine-private");
    assert_eq!(first["monitoring"]["state"], "ready");
    assert_eq!(first["search"]["state"], "ready");
    assert_eq!(first["submission"]["torrent"]["reason"], "clientMissing");
    assert_eq!(first["import"]["reason"], "destinationRequired");
    assert_eq!(first["discovery"]["state"], "ready");
    assert!(first["discovery"]["observedAt"].is_string());
    assert_eq!(first["playback"]["state"], "unknown");
    assert_eq!(first["processing"]["state"], "disabled");
    let discovered = rows
        .iter()
        .find(|r| r["sourceLibrary"] == "second")
        .unwrap();
    assert_eq!(discovered["identity"], "sectionOnly");
    assert_eq!(discovered["mode"], "native");
    assert!(discovered["revision"].is_null());
    assert_eq!(discovered["search"]["reason"], "definitionRequired");
    assert_eq!(
        rows.iter().find(|r| r["sourceLibrary"] == "shows").unwrap()["mode"],
        "discovery"
    );
    assert_eq!(
        record(&report, "catalog")["import"]["reason"],
        "catalogOnly"
    );
    assert_eq!(record(&report, "old")["identity"], "archived");
    assert_eq!(
        record(&report, "connected")["submission"]["torrent"]["state"],
        "delegated"
    );
    let (status, _, data) = call(&app, "GET", ROUTE, &[("authorization", &reader)], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        data["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("sourceLibrary").is_none() && r.get("observed").is_none())
    );
    assert!(!data.to_string().contains("plex-1"));
    let limited = record(&data, "first");
    assert_eq!(limited["search"]["state"], "restricted");
    assert_eq!(limited["import"]["state"], "restricted");
    for hidden in [
        "/private-mount",
        "machine-private",
        "machine-other",
        "fixture-credential",
        "movie-credential",
        "radarr",
    ] {
        assert!(!data.to_string().contains(hidden));
    }
    for headers in [
        &[("x-auth-request-email", "viewer@example.org")][..],
        &[("authorization", other.as_str())][..],
        &[],
    ] {
        let (status, _, data) = call(&app, "GET", ROUTE, headers, None).await;
        assert!(matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ));
        assert!(data.get("records").is_none());
    }
    assert_eq!(before, counts().await);
    // A saved choice survives changes to the server type. A section of any media
    // server binds a definition; one of another service does not, even if it
    // reuses all four identity fields.
    for (kind, link) in [("emby", "matched"), ("radarr", "missing")] {
        sqlx::query("UPDATE engine_state SET kind=$1 WHERE engine='plex'")
            .bind(kind)
            .execute(pool)
            .await
            .unwrap();
        let other = get_ok(&app, ROUTE).await;
        assert_eq!(record(&other, "first")["link"], link, "{kind}");
    }
    let other = get_ok(&app, ROUTE).await;
    assert!(
        other["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["sourceLibrary"] == "plex-1" && r["identity"] == "sectionOnly")
    );
    sqlx::query("UPDATE engine_state SET kind='plex' WHERE engine='plex'")
        .execute(pool)
        .await
        .unwrap();
    assert!(transport.calls_sent().is_empty());
    sqlx::query("UPDATE libraries SET updated_at=now() WHERE id='shows'")
        .execute(pool)
        .await
        .unwrap();
    let partial = get_ok(&app, ROUTE).await;
    assert_eq!(
        record(&partial, "first")["discovery"]["reason"],
        "sectionNotListed"
    );
    assert_eq!(
        record(&partial, "first")["discovery"]["observedAt"],
        first["discovery"]["observedAt"]
    );
    assert_eq!(
        partial["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["sourceLibrary"] == "shows")
            .unwrap()["discovery"]["state"],
        "ready"
    );
    sqlx::query("UPDATE libraries SET updated_at=now() WHERE integration='plex'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE integration_health SET ok=false,last_run_at='2025-04-05T06:07:08Z'")
        .execute(pool)
        .await
        .unwrap();
    let failed = get_ok(&app, ROUTE).await;
    let discovery = &record(&failed, "first")["discovery"];
    assert_eq!(discovery["reason"], "serverReadFailed");
    assert_eq!(discovery["observedAt"], "2025-04-05T06:07:08Z");
    sqlx::raw_sql("UPDATE integration_health SET ok=true,last_run_at=now()-interval '7 days', last_ok_at=now()-interval '7 days';
        UPDATE libraries SET name='New name' WHERE id='plex-1';").execute(pool).await.unwrap();
    let renamed = get_ok(&app, ROUTE).await;
    assert_eq!(
        record(&renamed, "first")["discovery"]["reason"],
        "serverReadExpired"
    );
    sqlx::query(
        "INSERT INTO libraries(id,name,kind,integration,machine_id,section_key)
      VALUES ('duplicate','Cinema','movie','plex','machine-private','1')",
    )
    .execute(pool)
    .await
    .unwrap();
    let duplicate = get_ok(&app, ROUTE).await;
    assert_eq!(record(&duplicate, "first")["link"], "ambiguous");
    assert!(record(&duplicate, "first")["sourceLibrary"].is_null());
    assert_eq!(
        record(&duplicate, "first")["search"]["reason"],
        "ambiguousSection"
    );
    sqlx::query("UPDATE libraries SET machine_id='moved' WHERE integration='plex'")
        .execute(pool)
        .await
        .unwrap();
    let changed = get_ok(&app, ROUTE).await;
    assert_eq!(record(&changed, "first")["link"], "missing");
    assert_eq!(record(&changed, "first")["discovery"]["state"], "stale");
    assert_eq!(record(&changed, "first")["search"]["state"], "ready");
    assert_eq!(
        get_ok(&app, &format!("{ROUTE}?library=missing")).await["records"][0]["identity"],
        "missing"
    );
    assert_eq!(
        call(&app, "GET", &format!("{ROUTE}?revision=1"), OWNER, None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    super::restore_hold::held_by_restore(pool, &Journal::new()).await;
    let held = get_ok(&app, ROUTE).await;
    assert_eq!(
        record(&held, "first")["submission"]["torrent"]["reason"],
        "restoreHold"
    );
    assert_eq!(record(&held, "first")["import"]["reason"], "restoreHold");
    assert_eq!(
        call(&app, "GET", ROUTE, &[("authorization", &reader)], None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    db.drop_db().await;
}

#[tokio::test]
async fn the_report_agrees_with_the_command_when_revisions_or_profiles_change() {
    let Some(fx) = super::native_auto_search::setup("readiness_revision").await else {
        return;
    };
    let report = format!("{ROUTE}?library=films&revision=1");
    let search = "/api/v1/titles/movie-603/native-releases?library=films&revision=1";
    let ready = get_ok(&fx.app, &report).await;
    for p in ["torrent", "usenet"] {
        assert_eq!(record(&ready, "films")["submission"][p]["state"], "ready");
    }
    let disabled = routes::router(state_on(
        &fx.t.pool,
        Journal::new(),
        &[("SINGULARR_SYNC_ENABLED", "false")],
        Recorded::new(),
    ));
    let off = get_ok(&disabled, &report).await;
    assert_eq!(record(&off, "films")["search"]["reason"], "syncDisabled");
    assert!(
        !call(&disabled, "GET", search, OWNER, None)
            .await
            .0
            .is_success()
    );
    sqlx::query("UPDATE defined_libraries SET revision=revision+1,definition=jsonb_set(definition,'{choices,profile}','\"missing\"') WHERE id='films'").execute(&fx.t.pool).await.unwrap();
    let gone = get_ok(&fx.app, &report.replace("revision=1", "revision=2")).await;
    assert_eq!(
        record(&gone, "films")["search"]["reason"],
        "profileUnavailable"
    );
    assert_eq!(
        call(
            &fx.app,
            "GET",
            &search.replace("revision=1", "revision=2"),
            OWNER,
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let stale = get_ok(&fx.app, &report).await;
    assert_eq!(record(&stale, "films")["identity"], "changed");
    assert_eq!(record(&stale, "films")["revision"], 2);
    assert_eq!(record(&stale, "films")["search"]["state"], "stale");
    assert_eq!(
        call(&fx.app, "GET", search, OWNER, None).await.0,
        StatusCode::CONFLICT
    );
    fx.t.drop_db().await;
}

/// PostgreSQL counts executions of prepared statements in this session.
/// Use a single connection for the route and both samples. Exclude the
/// counter itself and transaction control statements.
async fn statements(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT coalesce(sum(generic_plans+custom_plans),0)::bigint
        FROM pg_prepared_statements WHERE statement NOT LIKE '%pg_prepared_statements%'
        AND upper(ltrim(statement)) ~ '^(SELECT|WITH)'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn measured(app: &axum::Router, expected: usize, pool: &sqlx::PgPool) -> i64 {
    let before = statements(pool).await;
    let report = get_ok(app, ROUTE).await;
    assert_eq!(report["records"].as_array().unwrap().len(), expected);
    statements(pool).await - before
}

#[tokio::test]
async fn inventory_reads_are_constant_across_one_and_many_libraries() {
    let Some(db) = TestDb::new("bounded_readiness").await else {
        return;
    };
    let pool = &db.pool;
    let session = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let app = routes::router(state_on(&session, Journal::new(), &[], Recorded::new()));
    let insert = |from: i32, to: i32| async move {
        sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition)
        SELECT 'id-'||i,'creation-'||i,jsonb_build_object('kind','movie',
        'choices',jsonb_build_object('mode','native','displayName','Library '||i,'profile','movies-hd','visible',true),
        'destinations','[]'::jsonb) FROM generate_series($1::int,$2::int) i")
        .bind(from).bind(to).execute(pool).await.unwrap();
    };
    insert(1, 1).await;
    get_ok(&app, ROUTE).await;
    let one = measured(&app, 1, &session).await;
    insert(2, 250).await;
    let many = measured(&app, 250, &session).await;
    println!("Library readiness statements per request: 1 library {one}, 250 libraries {many}");
    assert!((4..=16).contains(&one), "unexpected query count: {one}");
    assert_eq!(one, many);
    session.close().await;
    db.drop_db().await;
}
