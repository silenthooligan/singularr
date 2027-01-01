//! The guide that takes a job over from Radarr or Sonarr: what it reads there, and the service's
//! own searching turned off and on again (#834).
use super::*;

const OUTLINE: &str = "/api/v1/takeovers/radarr";
const PAUSE: &str = "/api/v1/takeovers/radarr/pause";
const RESUME: &str = "/api/v1/takeovers/radarr/resume";
const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];

/// Radarr's three indexers as it lists them, each by its two switches.
fn indexers(switches: [(bool, bool); 3]) -> String {
    let rows: Vec<serde_json::Value> = switches
        .iter()
        .zip(1..)
        .map(|((rss, search), id)| {
            serde_json::json!({"id": id, "name": format!("Indexer {id}"), "enableRss": rss,
                "enableAutomaticSearch": search, "enableInteractiveSearch": true,
                "fields": [{"name": "apiKey", "value": "an-indexer-key"}]})
        })
        .collect();
    serde_json::Value::Array(rows).to_string()
}

const AS_SET: [(bool, bool); 3] = [(true, true), (true, false), (false, false)];
const ALL_OFF: [(bool, bool); 3] = [(false, false); 3];

/// A connected Radarr with something of everything the guide reads.
fn radarr(recorded: &Recorded) {
    for (path, body) in [
        ("/config/naming", r#"{"renameMovies":true}"#),
        (
            "/downloadclient",
            r#"[{"id":1,"name":"Client one","enable":true},{"id":2,"name":"Client two","enable":false}]"#,
        ),
        (
            "/importlist",
            r#"[{"id":1,"name":"A list","enabled":true,"enableAuto":false}]"#,
        ),
        (
            "/notification",
            r#"[{"id":1,"name":"Media server"},{"id":2,"name":"https://notify.example.org/hook"}]"#,
        ),
        (
            "/customformat",
            r#"[{"id":1,"name":"Good group","specifications":[{"name":"GOOD","implementation":"ReleaseGroupSpecification",
                "negate":false,"required":true,"fields":[{"name":"value","label":"Regex","value":"^(GOOD)$"}]}]},
                {"id":2,"name":"Something new","specifications":[{"name":"?","implementation":"FutureSpecification",
                "negate":false,"required":false,"fields":[{"name":"value","value":1}]}]}]"#,
        ),
        (
            "/qualityprofile",
            r#"[{"id":4,"name":"Made by hand","upgradeAllowed":true,"cutoff":3,"minFormatScore":5,"cutoffFormatScore":90,
                "minUpgradeFormatScore":1,"language":{"id":-2,"name":"Original"},
                "items":[{"quality":{"id":0,"name":"Unknown"},"items":[],"allowed":true},
                    {"quality":{"id":3,"name":"WEBDL-1080p"},"items":[],"allowed":true}],
                "formatItems":[{"format":1,"name":"Good group","score":40},{"format":2,"name":"Something new","score":7}]}]"#,
        ),
        ("/delayprofile", r#"[{"id":1},{"id":2}]"#),
        (
            "/releaseprofile",
            r#"[{"id":1,"name":"Never these","enabled":true,"required":[],"ignored":["BAD"],"indexerId":0,"tags":[]}]"#,
        ),
        ("/queue/status", r#"{"totalCount":2}"#),
        (
            "/rootfolder",
            r#"[{"id":1,"path":"/movies","accessible":true}]"#,
        ),
        (
            "/exclusions",
            r#"[{"id":1,"tmdbId":603,"movieTitle":"Example","movieYear":1999}]"#,
        ),
    ] {
        recorded.answer(Method::Get, path, 200, body);
    }
    recorded.answer(Method::Get, "/api/v3/indexer", 200, &indexers(AS_SET));
}

/// The bodies of the changes sent, in order.
fn changes(recorded: &Recorded) -> Vec<serde_json::Value> {
    recorded
        .calls_sent()
        .iter()
        .filter(|r| r.method != Method::Get)
        .map(|r| {
            assert_eq!(r.method, Method::Put);
            assert!(r.url.ends_with("/api/v3/indexer/bulk"), "{}", r.url);
            let singularr_sdk::http::Body::Json(text) = &r.body else {
                panic!("a change is JSON");
            };
            serde_json::from_str(text).unwrap()
        })
        .collect()
}

async fn allow(app: &axum::Router) {
    let (status, _, said) = call(
        app,
        "PATCH",
        "/api/v1/integrations/radarr",
        OWNER,
        Some(r#"{"actions":{"pause-search":"act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{said}");
}

#[tokio::test]
async fn the_guide_reads_what_a_manager_holds_and_changes_nothing() {
    let Some(t) = TestDb::new("takeover_outline").await else {
        return;
    };
    let recorded = Recorded::new();
    radarr(&recorded);
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
        recorded.clone(),
    );
    let (part, _) = granted(&st, "settings", vec![Grant::whole(Area::Settings)]).await;
    let (full, _) = granted(&st, "everything", vec![Grant::whole(Area::Full)]).await;
    let app = routes::router(st);
    // Three movies as last read from it: two under a profile Singularr knows, one under its own.
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES ('radarr','radarr') ON CONFLICT DO NOTHING;
         INSERT INTO libraries(id,name,kind,integration) VALUES ('radarr','Movies','movie','radarr')
           ON CONFLICT DO NOTHING;
         INSERT INTO titles(id,ext_key,kind,title,sort_title,tmdb_id) VALUES
           (1,'fixture-a','movie','First','a',510),(2,'fixture-b','movie','Second','b',511),
           (3,'fixture-c','movie','Third','c',512);
         INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored,profile) VALUES
           ('radarr',10,1,'radarr',true,'HD-1080p'),('radarr',20,2,'radarr',false,'HD-1080p'),
           ('radarr',30,3,'radarr',true,'Made by hand');",
    )
    .execute(&t.pool)
    .await
    .unwrap();

    let refused = call(&app, "GET", OUTLINE, &[("authorization", &part)], None).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    assert!(recorded.calls_sent().is_empty());

    for headers in [OWNER, &[("authorization", full.as_str())]] {
        let (status, _, view) = call(&app, "GET", OUTLINE, headers, None).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(
            view,
            serde_json::json!({
                "manager": "radarr", "name": "Radarr", "kind": "radarr",
                "titles": 3,
                "profiles": [{"name": "HD-1080p", "titles": 2, "suggested": "movies-hd", "brought": false,
                        "rules": 0, "left": [], "qualitiesLeft": [], "problem": null},
                    {"name": "Made by hand", "titles": 1, "suggested": null, "brought": false,
                        "rules": 2, "left": [{"name": "Something new", "points": 7,
                            "reason": "Unknown specification: FutureSpecification"}],
                        "qualitiesLeft": ["Unknown"], "problem": null}],
                "folders": [{"path": "/movies", "accessible": true}],
                "renames": true, "exclusions": 1,
                "indexers": [{"name": "Indexer 1", "on": true}, {"name": "Indexer 2", "on": true},
                    {"name": "Indexer 3", "on": false}],
                "clients": [{"name": "Client one", "on": true}, {"name": "Client two", "on": false}],
                "lists": [{"name": "A list", "on": true}],
                "notices": ["Media server", "Name withheld"],
                "formats": 2, "delays": 1, "releases": 1, "queue": 2,
                "searches": true, "pausedAt": null, "mayPause": false,
            })
        );
        assert!(!view.to_string().contains("an-indexer-key"));
    }
    assert!(changes(&recorded).is_empty());

    // A service that is not connected, and one of another kind.
    for other in ["sonarr", "seerr", "nothing"] {
        let path = format!("/api/v1/takeovers/{other}");
        let (status, _, said) = call(&app, "GET", &path, OWNER, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{other}: {said}");
    }
    t.drop_db().await;
}

#[tokio::test]
async fn a_managers_profile_comes_over_with_its_points_and_its_language() {
    let Some(t) = TestDb::new("takeover_profiles").await else {
        return;
    };
    let recorded = Recorded::new();
    radarr(&recorded);
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
        recorded.clone(),
    );
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES ('radarr','radarr') ON CONFLICT DO NOTHING;
         INSERT INTO libraries(id,name,kind,integration) VALUES ('radarr','Movies','movie','radarr')
           ON CONFLICT DO NOTHING;
         INSERT INTO titles(id,ext_key,kind,title,sort_title,tmdb_id) VALUES
           (1,'fixture-a','movie','First','a',510);
         INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored,profile) VALUES
           ('radarr',10,1,'radarr',true,'Made by hand');",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (part, _) = granted(&st, "settings", vec![Grant::whole(Area::Settings)]).await;
    let app = routes::router(st);
    let path = "/api/v1/takeovers/radarr/profiles";
    let one = Some(r#"{"profiles":["Made by hand"]}"#);
    let refused = call(&app, "POST", path, &[("authorization", &part)], one).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    for (body, want) in [
        (r#"{"profiles":[]}"#, StatusCode::BAD_REQUEST),
        (r#"{"profiles":["Nothing"]}"#, StatusCode::BAD_REQUEST),
    ] {
        let (status, _, said) = call(&app, "POST", path, OWNER, Some(body)).await;
        assert_eq!(status, want, "{said}");
    }

    let (status, _, first) = call(&app, "POST", path, OWNER, one).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        first["profiles"],
        serde_json::json!([{"name": "Made by hand", "id": "from-radarr-p4", "label": "Made by hand",
            "changed": true, "rules": 2}])
    );
    let (_, _, view) = call(&app, "GET", OUTLINE, OWNER, None).await;
    assert_eq!(view["profiles"][0]["suggested"], "from-radarr-p4");
    assert_eq!(view["profiles"][0]["brought"], true);
    let (status, _, made) = call(&app, "GET", "/api/v1/profiles/from-radarr-p4", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let text = made.to_string();
    assert!(text.contains("radarr:Made by hand"), "{text}");
    // Asked again, it stays as it is.
    let (_, _, again) = call(&app, "POST", path, OWNER, one).await;
    assert_eq!(again["profiles"][0]["changed"], false, "{again}");
    assert!(changes(&recorded).is_empty());
    t.drop_db().await;
}

#[tokio::test]
async fn a_manager_s_own_searching_goes_off_and_comes_back_as_it_was() {
    let Some(t) = TestDb::new("takeover_pause").await else {
        return;
    };
    let recorded = Recorded::new();
    radarr(&recorded);
    recorded.answer(Method::Put, "/indexer/bulk", 202, "[]");
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
        recorded.clone(),
    );
    let (part, _) = granted(&st, "settings", vec![Grant::whole(Area::Settings)]).await;
    let app = routes::router(st);
    let post = |path: &'static str| call(&app, "POST", path, OWNER, None);

    // Not by a key with one area, not before the owner allows it, and there is nothing to undo yet.
    let refused = call(&app, "POST", PAUSE, &[("authorization", &part)], None).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    assert_eq!(post(PAUSE).await.0, StatusCode::FORBIDDEN);
    allow(&app).await;
    // A refused change leaves no turn behind: the next one is never told that another is running.
    for _ in 0..25 {
        let (status, _, said) = post(RESUME).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(said.to_string().contains("did not turn"), "{said}");
    }
    assert!(changes(&recorded).is_empty());

    // Off: the two that searched, in one call; the one that was off stays out of it.
    let listed = |switches| {
        recorded.answer_once(
            Method::Get,
            "/api/v3/indexer",
            200,
            &indexers(switches),
            &[],
        );
    };
    listed(AS_SET);
    listed(AS_SET);
    recorded.answer(Method::Get, "/api/v3/indexer", 200, &indexers(ALL_OFF));
    let (status, _, view) = post(PAUSE).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["searches"], false);
    assert!(view["pausedAt"].is_string());
    assert_eq!(
        changes(&recorded),
        [serde_json::json!({"ids": [1, 2], "enableRss": false, "enableAutomaticSearch": false})]
    );

    // Again: nothing is left to turn off, and what was kept stays.
    let (status, _, view) = post(PAUSE).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(changes(&recorded).len(), 1);

    // Someone turns one on in Radarr: it goes off too, and joins what the first pause kept.
    let third = [(false, false), (false, false), (true, true)];
    listed(third);
    listed(third);
    assert_eq!(post(PAUSE).await.0, StatusCode::OK);
    assert_eq!(
        changes(&recorded)[1..],
        [serde_json::json!({"ids": [3], "enableRss": false, "enableAutomaticSearch": false})]
    );
    let kept: serde_json::Value =
        sqlx::query_scalar("SELECT indexers FROM service_pauses WHERE integration='radarr'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(kept.as_array().unwrap().len(), 3, "{kept}");

    // On again, each as it was.
    listed(ALL_OFF);
    recorded.answer(
        Method::Get,
        "/api/v3/indexer",
        200,
        &indexers([(true, true), (true, false), (true, true)]),
    );
    let (status, _, view) = post(RESUME).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["searches"], true);
    assert!(view["pausedAt"].is_null());
    assert_eq!(
        changes(&recorded)[2..],
        [
            serde_json::json!({"ids": [2], "enableRss": true, "enableAutomaticSearch": false}),
            serde_json::json!({"ids": [3, 1], "enableRss": true, "enableAutomaticSearch": true}),
        ]
    );
    assert_eq!(post(RESUME).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        actors_of(&t.pool, "service_search_paused").await,
        ["user:owner@example.com", "user:owner@example.com"]
    );
    assert_eq!(
        actors_of(&t.pool, "service_search_resumed").await,
        ["user:owner@example.com"]
    );
    t.drop_db().await;
}

#[tokio::test]
async fn an_answer_lost_on_the_way_loses_nothing() {
    let Some(t) = TestDb::new("takeover_lost").await else {
        return;
    };
    let recorded = Recorded::new();
    radarr(&recorded);
    recorded.fail(
        Method::Put,
        "/indexer/bulk",
        singularr_sdk::error::TIMED_OUT,
    );
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
        recorded.clone(),
    );
    let app = routes::router(st);
    allow(&app).await;
    let kept = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT coalesce(sum(jsonb_array_length(indexers)),0) FROM service_pauses",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap()
    };

    // The change may have arrived: what was on is kept either way.
    let (status, _, said) = call(&app, "POST", PAUSE, OWNER, None).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{said}");
    assert_eq!(kept().await, 2);

    // Radarr takes the change and keeps searching all the same: said, not hidden.
    recorded.answer_once(Method::Put, "/indexer/bulk", 202, "[]", &[]);
    let (status, _, said) = call(&app, "POST", PAUSE, OWNER, None).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(
        said["detail"].as_str().unwrap().contains("still searches"),
        "{said}"
    );
    assert_eq!(kept().await, 2);

    // It had arrived after all: the way back turns both on again, and only then forgets them.
    recorded.answer(Method::Get, "/api/v3/indexer", 200, &indexers(ALL_OFF));
    let (status, _, _) = call(&app, "POST", RESUME, OWNER, None).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(kept().await, 2);

    // The migration's way back refuses while something is kept.
    let mut db = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(crate::rollbacks::back_to(170))
        .execute(&mut *db)
        .await
        .unwrap();
    let error = sqlx::raw_sql(include_str!("../../rollback/0170_service_pauses.sql"))
        .execute(&mut *db)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *db).await.unwrap();
    assert!(error.to_string().contains("still paused"), "{error}");
    drop(db);
    t.drop_db().await;
}

/// The way out a start with these variables has: its own services and no other.
fn reaching(env: &[(&str, &str)], recorded: Arc<Recorded>) -> Outbound {
    let mut all = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
    all.extend(env.iter().copied());
    let config = Config::from(&all).unwrap();
    Outbound::with_transport(
        singularr::engines::service::allowlist(&config).unwrap(),
        recorded,
    )
}

/// A connected Maintainerr is read for the guide: its rules in words, what it did last, and the
/// titles it never removes, by the catalog's own names.
#[tokio::test]
async fn a_cleanup_service_is_read_for_the_guide() {
    const PLAN: &str = "/api/v1/takeovers/maintainerr/plan";
    let Some(t) = TestDb::new("takeover_plan").await else {
        return;
    };
    let recorded = Recorded::new();
    let rule = serde_json::json!({"operator": null, "action": 2, "firstVal": [0, 43], "section": 0,
        "customVal": {"ruleTypeId": 3, "value": "1"}});
    for (path, body) in [
        (
            "/api/rules/constants",
            serde_json::json!({"applications": [{"id": 0, "name": "Plex", "props": [
                {"id": 43, "name": "isWatched", "humanName": "Is Watched", "type": {"key": "3"}}]}]}),
        ),
        (
            "/api/rules/exclusion",
            serde_json::json!([{"id": 1, "mediaServerId": "501", "tmdbId": null, "parent": null},
                {"id": 2, "mediaServerId": "9", "tmdbId": 777, "parent": null},
                {"id": 3, "mediaServerId": "404", "tmdbId": 404, "parent": null}]),
        ),
        (
            "/api/collections/logs/1/content/1",
            serde_json::json!({"totalSize": 1, "items": [{"id": 1,
                "timestamp": "2026-12-30T04:00:12.000Z", "message": "Added \"The Lake\""}]}),
        ),
        (
            "/api/collections",
            serde_json::json!([{"id": 1, "title": "Watched", "mediaCount": 3}]),
        ),
        (
            "/api/rules",
            serde_json::json!([{"id": 1, "name": "Watched", "isActive": true, "collectionId": 1,
                "dataType": "movie", "collection": {"arrAction": 0, "deleteAfterDays": 3},
                "rules": [{"ruleJson": rule.to_string(), "isActive": true}]}]),
        ),
    ] {
        recorded.answer(Method::Get, path, 200, &body.to_string());
    }
    let env = [("MAINTAINERR_URL", "http://cleanup.test:6246")];
    let out = reaching(&env, recorded.clone());
    let st = state_with_instance(&t.pool, Journal::new(), &env, &out, None);
    let app = routes::router(st);
    sqlx::raw_sql(
        "INSERT INTO titles(id,ext_key,kind,title,sort_title,year,tmdb_id) VALUES
            (1,'a','show','Kept show','kept show',2020,11),
            (2,'b','movie','Kept movie','kept movie',2021,777),
            (3,'c','show','Same number','same number',2022,777);
         INSERT INTO title_server(server,rating_key,title_id,library_id) VALUES ('plex','501',1,'1');",
    )
    .execute(&t.pool)
    .await
    .unwrap();

    let (status, _, said) = call(&app, "GET", PLAN, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(
        (&said["kind"], &said["name"]),
        (
            &serde_json::json!("maintainerr"),
            &serde_json::json!("Maintainerr")
        )
    );
    let read = &said["plan"]["removals"]["rules"][0];
    assert_eq!(read["conditions"][0], "Plex: is Watched is yes");
    assert_eq!(
        (&read["reason"], &read["waitDays"], &read["waiting"]),
        (
            &serde_json::json!("watched"),
            &serde_json::json!(3),
            &serde_json::json!(3)
        )
    );
    assert_eq!(said["lately"][0]["what"], "Added \"The Lake\"");
    let kept: Vec<&str> = said["kept"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["title"].as_str().unwrap())
        .collect();
    assert_eq!(kept, ["Kept show", "Kept movie"]);
    assert_eq!(said["keptUnknown"], 1);

    let (_, _, list) = call(&app, "GET", "/api/v1/takeovers", OWNER, None).await;
    assert_eq!(
        list,
        serde_json::json!([{"service": "maintainerr", "kind": "maintainerr", "working": true}])
    );

    // Nothing is sent but reads, and only the owner reads it.
    assert!(
        recorded
            .calls_sent()
            .iter()
            .all(|r| r.method == Method::Get)
    );
    let other = [("x-auth-request-email", "someone@example.com")];
    let (status, _, _) = call(&app, "GET", PLAN, &other, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "GET", "/api/v1/takeovers/bazarr/plan", OWNER, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    t.drop_db().await;
}

/// Of a connected Tautulli the guide says how much of its history is here.
#[tokio::test]
async fn the_copied_plays_are_counted_for_the_guide() {
    let Some(t) = TestDb::new("takeover_plays").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "cmd=get_history",
        200,
        r#"{"response":{"result":"success","data":{"recordsFiltered":12,"recordsTotal":12,"data":[]}}}"#,
    );
    let env = [
        ("TAUTULLI_URL", "http://plays.test:8181"),
        ("TAUTULLI_API_KEY", "k"),
    ];
    let out = reaching(&env, recorded.clone());
    let st = state_with_instance(&t.pool, Journal::new(), &env, &out, None);
    let app = routes::router(st);
    sqlx::raw_sql(
        "INSERT INTO plays(server,kind,title,started_at,tautulli_id,history_id) VALUES
            ('plex','movie','One','2024-05-01T10:00:00Z',1,NULL),
            ('plex','movie','Two','2025-05-01T10:00:00Z',2,NULL),
            ('plex','movie','Three','2026-05-01T10:00:00Z',NULL,3);",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let path = "/api/v1/takeovers/tautulli/plan";
    let (status, _, said) = call(&app, "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(
        said["plays"],
        serde_json::json!({"there": 12, "here": 2, "since": "2024-05-01T10:00:00Z", "wholeAt": null})
    );
    t.drop_db().await;
}
