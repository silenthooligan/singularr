//! The guide that takes a job over from the service that did it: what it reads there (#834), and the
//! service's own work turned off and on again (#844).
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
                "profiles": [{"name": "HD-1080p", "titles": 2, "suggested": "movies-hd", "brought": false, "exact": false,
                        "rules": 0, "left": [], "qualitiesLeft": [], "problem": null},
                    {"name": "Made by hand", "titles": 1, "suggested": null, "brought": false, "exact": false,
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
    assert_eq!(view["profiles"][0]["exact"], true);
    // Asked again, it stays as it is.
    let (_, _, again) = call(&app, "POST", path, OWNER, one).await;
    assert_eq!(again["profiles"][0]["changed"], false, "{again}");
    assert!(changes(&recorded).is_empty());
    t.drop_db().await;
}

#[tokio::test]
async fn files_score_as_in_the_manager_once_its_points_are_written_over_the_profile_here() {
    let Some(t) = TestDb::new("takeover_scores").await else {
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
           (1,'fixture-a','movie','First','a',510), (2,'fixture-b','movie','Second','b',511),
           (3,'fixture-c','movie','Third','c',512);
         INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,monitored,profile) VALUES
           ('radarr',10,1,'radarr',true,'Made by hand'), ('radarr',11,2,'radarr',true,'Made by hand'),
           ('radarr',12,3,'radarr',true,'Made by hand');
         INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,lane,relative_path,
             release_name,scene_name,name_source,parsed,held,arr_score,mq_score,assessed_with,arr_custom_formats,verdict)
         VALUES (1,'radarr','radarr',10,1,'movies-hd','A/a.mkv','A.2024.1080p.WEB-DL-GOOD','A.2024.1080p.WEB-DL-GOOD','scene_name','{}','{}',40,40,'old',
                 '{}',null),
             (2,'radarr','radarr',11,2,'movies-hd','B/b.mkv','B.2024.1080p.WEB-DL-GOOD','B.2024.1080p.WEB-DL-GOOD','scene_name','{}','{}',40,15,'old',
                 '{Good group}','{\"lane\":\"movies-hd\",\"score\":15,\"quality\":null,\"rank\":null,\"matched_unscored\":[\"rule.quiet\"],\"trace\":[{\"trait_id\":\"rule.mine\",\"label\":\"A rule of its own\",\"category\":\"other\",\"points\":15,\"why\":\"\",\"evidence\":\"\"},{\"trait_id\":\"rule.nil\",\"label\":\"Worth nothing\",\"category\":\"other\",\"points\":0,\"why\":\"\",\"evidence\":\"\"}]}'),
             (3,'radarr','radarr',12,3,'movies-hd','C/c.mkv','C.2024.1080p.WEB-DL-GOOD','C.2024.1080p.WEB-DL-GOOD','scene_name','{}','{}',40,null,'old',
                 '{}',null);",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (part, _) = granted(&st, "settings", vec![Grant::whole(Area::Settings)]).await;
    let app = routes::router(st.clone());
    let scores = "/api/v1/takeovers/radarr/scores";
    let refused = call(&app, "GET", scores, &[("authorization", &part)], None).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    let (status, _, _) = call(&app, "GET", "/api/v1/takeovers/plex/scores", OWNER, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, view) = call(&app, "GET", scores, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    // The one without a score here is not compared, and nothing was scored under these profiles yet.
    assert_eq!(
        view,
        serde_json::json!({"files": 2, "same": 1, "lower": 1, "waiting": 2, "others": [{"title": "Second",
            "season": null, "episodes": [], "there": 40, "here": 15, "onlyThere": ["Good group"],
            "onlyHere": ["A rule of its own"]}]})
    );

    // A profile of Singularr's own stands for Radarr's.
    let (status, _, said) = call(
        &app,
        "POST",
        "/api/v1/profiles",
        OWNER,
        Some(r#"{"name":"Mine","target":{"kind":"movie","resolution":"1080p"},"managerProfiles":["radarr:Made by hand"]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{said}");
    let (_, _, view) = call(&app, "GET", OUTLINE, OWNER, None).await;
    assert_eq!(view["profiles"][0]["suggested"], said["id"], "{view}");
    assert_eq!(view["profiles"][0]["exact"], false);
    let over = Some(r#"{"profiles":["Made by hand"],"exact":true}"#);
    let path = "/api/v1/takeovers/radarr/profiles";
    let (status, _, made) = call(&app, "POST", path, OWNER, over).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(
        made["profiles"],
        serde_json::json!([{"name": "Made by hand", "id": said["id"], "label": "Mine",
            "changed": true, "rules": 2}])
    );
    let (_, _, view) = call(&app, "GET", OUTLINE, OWNER, None).await;
    assert_eq!(view["profiles"][0]["suggested"], said["id"]);
    assert_eq!(view["profiles"][0]["exact"], true, "{view}");
    // The library's own reading of a file counts before what the service tells of it.
    let hash = st.policy.current().hash.clone();
    sqlx::query(
        "INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,lane,relative_path,
             release_name,scene_name,name_source,parsed,held,mq_score,assessed_with)
         VALUES (2,'radarr','singularr',2,22,'mine','Movies/B/b.mkv','B.2024.1080p.WEB-DL-GOOD','B.2024.1080p.WEB-DL-GOOD','scene_name','{}','{}',40,$1)",
    )
    .bind(format!("{}:list:build", &hash[..16]))
    .execute(&t.pool)
    .await
    .unwrap();
    // The files are scored again in the background; until then the answer says how many wait.
    let mut view = serde_json::Value::Null;
    for _ in 0..200 {
        (_, _, view) = call(&app, "GET", scores, OWNER, None).await;
        if view["waiting"] == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        view,
        serde_json::json!({"files": 3, "same": 3, "lower": 0, "waiting": 0, "others": []})
    );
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
    assert_eq!(
        view["parts"],
        serde_json::json!([{"id": "1", "name": "Indexer 1", "on": false, "also": null},
            {"id": "2", "name": "Indexer 2", "on": false, "also": null},
            {"id": "3", "name": "Indexer 3", "on": false, "also": null}])
    );
    assert_eq!(view["kept"], serde_json::json!(["Indexer 1", "Indexer 2"]));
    assert!(view["pausedAt"].is_string() && view["mayPause"] == true);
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
        sqlx::query_scalar("SELECT kept FROM service_pauses WHERE integration='radarr'")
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
    assert!(
        view["parts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["on"] == true)
    );
    assert!(view["pausedAt"].is_null() && view["kept"] == serde_json::json!([]));
    assert_eq!(
        changes(&recorded)[2..],
        [
            serde_json::json!({"ids": [2], "enableRss": true, "enableAutomaticSearch": false}),
            serde_json::json!({"ids": [3, 1], "enableRss": true, "enableAutomaticSearch": true}),
        ]
    );
    assert_eq!(post(RESUME).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        actors_of(&t.pool, "service_work_paused").await,
        ["user:owner@example.com", "user:owner@example.com"]
    );
    assert_eq!(
        actors_of(&t.pool, "service_work_resumed").await,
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
            "SELECT coalesce(sum(jsonb_array_length(kept)),0) FROM service_pauses",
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
        said["detail"]
            .as_str()
            .unwrap()
            .contains("did not turn off Indexer 1 and Indexer 2"),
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

/// One service with a job of Singularr's: what it reads like while it works and once it is off, and
/// how often one look at its work and one change read each answer.
struct Worker {
    id: &'static str,
    action: &'static str,
    env: Vec<(&'static str, &'static str)>,
    /// A path, its answer on and off, and how often a pause reads it before the change.
    answers: Vec<(&'static str, serde_json::Value, serde_json::Value, usize)>,
    /// Each change: method, end of the path, and what it carries, off and on again.
    off: Vec<(Method, &'static str, &'static str)>,
    on: Vec<(Method, &'static str, &'static str)>,
    kept: &'static [&'static str],
}

fn workers() -> Vec<Worker> {
    let providers = |list: serde_json::Value| serde_json::json!({"general": {"enabled_providers": list}, "auth": {"apikey": "a-service-key"}});
    let cleaner = |on: bool, more: serde_json::Value| {
        let mut all = serde_json::json!({"enabled": on, "cronExpression": "0 0 * * * ?",
            "useAdvancedScheduling": false});
        all.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        all
    };
    let rule = |on: bool| {
        serde_json::json!([{"id": 1, "name": "Watched", "isActive": on, "collectionId": 7,
            "dataType": "movie", "collection": {"arrAction": 0, "deleteAfterDays": 3}, "rules": []}])
    };
    let same = |v: serde_json::Value| (v.clone(), v);
    let collections = same(serde_json::json!([{"id": 7, "title": "Watched", "mediaCount": 2}]));
    let none = same(serde_json::json!([]));
    let people = |ask: u32| {
        serde_json::json!({"pageInfo": {"results": 3}, "results": [
            {"id": 1, "permissions": 2, "plexUsername": "Owner", "email": "owner@example.com"},
            {"id": 2, "permissions": 2, "plexUsername": "Helper", "email": "helper@example.com"},
            {"id": 3, "permissions": 128 + ask, "plexUsername": "Guest", "email": "guest@example.com"}]})
    };
    let main = |ask: u32| serde_json::json!({"apiKey": "a-service-key", "defaultPermissions": ask, "defaultQuotas": {}});
    vec![
        Worker {
            id: "bazarr",
            action: "pause-work",
            env: vec![
                ("BAZARR_URL", "http://subtitles.test:6767"),
                ("BAZARR_API_KEY", "k"),
            ],
            answers: vec![(
                "/api/system/settings",
                providers(serde_json::json!(["opensubtitlescom", "whisperai"])),
                providers(serde_json::json!([])),
                2,
            )],
            off: vec![(
                Method::Post,
                "/api/system/settings",
                "settings-general-enabled_providers=",
            )],
            on: vec![(
                Method::Post,
                "/api/system/settings",
                "settings-general-enabled_providers=opensubtitlescom&settings-general-enabled_providers=whisperai",
            )],
            kept: &["OpenSubtitles.com", "Whisper"],
        },
        Worker {
            id: "maintainerr",
            action: "pause-work",
            env: vec![("MAINTAINERR_URL", "http://cleanup.test:6246")],
            answers: vec![
                ("/api/rules", rule(true), rule(false), 2),
                ("/api/collections", collections.0, collections.1, 0),
            ],
            off: vec![(Method::Get, "/api/collections/deactivate/7", "")],
            on: vec![(Method::Get, "/api/collections/activate/7", "")],
            kept: &["Watched"],
        },
        Worker {
            id: "cleanuparr",
            action: "pause-work",
            env: vec![
                ("CLEANUPARR_URL", "http://downloads.test:11011"),
                ("CLEANUPARR_API_KEY", "k"),
            ],
            answers: vec![
                (
                    "/api/configuration/queue_cleaner",
                    cleaner(true, serde_json::json!({"failedImport": {"maxStrikes": 3}})),
                    cleaner(
                        false,
                        serde_json::json!({"failedImport": {"maxStrikes": 3}}),
                    ),
                    4,
                ),
                (
                    "/api/configuration/download_cleaner",
                    cleaner(true, serde_json::json!({"clients": []})),
                    cleaner(false, serde_json::json!({"clients": []})),
                    4,
                ),
                ("/api/queue-rules/stall", none.0.clone(), none.1.clone(), 0),
                ("/api/queue-rules/slow", none.0, none.1, 0),
            ],
            off: vec![
                (
                    Method::Put,
                    "/api/configuration/queue_cleaner",
                    r#"{"cronExpression":"0 0 * * * ?","enabled":false,"failedImport":{"maxStrikes":3},"useAdvancedScheduling":false}"#,
                ),
                (
                    Method::Put,
                    "/api/configuration/download_cleaner",
                    r#"{"cronExpression":"0 0 * * * ?","enabled":false,"useAdvancedScheduling":false}"#,
                ),
            ],
            on: vec![
                (
                    Method::Put,
                    "/api/configuration/queue_cleaner",
                    r#"{"cronExpression":"0 0 * * * ?","enabled":true,"failedImport":{"maxStrikes":3},"useAdvancedScheduling":false}"#,
                ),
                (
                    Method::Put,
                    "/api/configuration/download_cleaner",
                    r#"{"cronExpression":"0 0 * * * ?","enabled":true,"useAdvancedScheduling":false}"#,
                ),
            ],
            kept: &["Failed, stalled and slow downloads", "Finished downloads"],
        },
        Worker {
            id: "seerr",
            action: "pause-requests",
            env: vec![
                ("SEERR_URL", "http://requests.test:5055"),
                ("SEERR_API_KEY", "k"),
            ],
            answers: vec![
                ("/api/v1/user?", people(32), people(0), 2),
                ("/api/v1/settings/main", main(32 + 1024), main(0), 2),
            ],
            off: vec![
                (
                    Method::Post,
                    "/api/v1/user/3/settings/permissions",
                    r#"{"permissions":128}"#,
                ),
                (
                    Method::Post,
                    "/api/v1/settings/main",
                    r#"{"defaultPermissions":0}"#,
                ),
            ],
            on: vec![
                (
                    Method::Post,
                    "/api/v1/user/3/settings/permissions",
                    r#"{"permissions":160}"#,
                ),
                (
                    Method::Post,
                    "/api/v1/settings/main",
                    r#"{"defaultPermissions":1056}"#,
                ),
            ],
            kept: &["Guest", "People who sign in for the first time"],
        },
    ]
}

/// The changes sent: everything but the reads the worker lists.
fn sent(recorded: &Recorded, w: &Worker) -> Vec<(Method, String, String)> {
    use singularr_sdk::http::Body;
    let base = w.env[0].1;
    recorded
        .calls_sent()
        .iter()
        .filter(|r| r.method != Method::Get || r.url.contains("activate/"))
        .map(|r| {
            let body = match &r.body {
                Body::None => String::new(),
                Body::Json(text) => text.clone(),
                Body::Form(f) => f
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("&"),
                _ => panic!("another body"),
            };
            (
                r.method,
                r.url.strip_prefix(base).unwrap().to_string(),
                body,
            )
        })
        .collect()
}

fn planned(changes: &[(Method, &str, &str)]) -> Vec<(Method, String, String)> {
    changes
        .iter()
        .map(|(m, p, b)| (*m, (*p).to_string(), (*b).to_string()))
        .collect()
}

/// Bazarr, Maintainerr, Cleanuparr and Seerr: what each does is listed, goes off once the owner
/// allows it, and comes back as it was.
#[tokio::test]
async fn each_service_s_own_work_goes_off_and_comes_back() {
    let Some(t) = TestDb::new("takeover_work").await else {
        return;
    };
    for w in workers() {
        let recorded = Recorded::new();
        for (path, on, off, before) in &w.answers {
            for _ in 0..*before + 1 {
                recorded.answer_once(Method::Get, path, 200, &on.to_string(), &[]);
            }
            recorded.answer(Method::Get, path, 200, &off.to_string());
        }
        for (method, path, _) in &w.off {
            recorded.answer(*method, path, 200, r#"{"apiKey":"a-service-key"}"#);
        }
        for (method, path, _) in &w.on {
            recorded.answer(*method, path, 200, "{}");
        }
        let out = reaching(&w.env, recorded.clone());
        let st = state_with_instance(&t.pool, Journal::new(), &w.env, &out, None);
        let app = routes::router(st);
        let at = |end: &str| format!("/api/v1/takeovers/{}/{end}", w.id);

        let refused = call(&app, "POST", &at("pause"), OWNER, None).await;
        assert_eq!(refused.0, StatusCode::FORBIDDEN, "{}", w.id);
        let said = refused.2["detail"].as_str().unwrap().to_string();
        assert!(said.contains("first: Turn "), "{said}");
        assert!(sent(&recorded, &w).is_empty());

        let (status, _, view) = call(&app, "GET", &at("work"), OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{}: {view}", w.id);
        assert_eq!(
            (&view["action"], &view["mayPause"]),
            (&w.action.into(), &false.into())
        );
        let names: Vec<&str> = view["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["on"] == true)
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, w.kept, "{}", w.id);
        assert!(view["pausedAt"].is_null());

        let grant = format!(r#"{{"actions":{{"{}":"act"}}}}"#, w.action);
        let path = format!("/api/v1/integrations/{}", w.id);
        let (status, _, said) = call(&app, "PATCH", &path, OWNER, Some(&grant)).await;
        assert_eq!(status, StatusCode::OK, "{said}");

        let (status, _, view) = call(&app, "POST", &at("pause"), OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{}: {view}", w.id);
        assert_eq!(sent(&recorded, &w), planned(&w.off), "{}", w.id);
        assert_eq!(view["kept"], serde_json::json!(w.kept), "{}", w.id);
        assert!(view["pausedAt"].is_string() && view["mayPause"] == true);
        assert!(!view.to_string().contains("a-service-key"));
        let kept: String =
            sqlx::query_scalar("SELECT kept::text FROM service_pauses WHERE integration=$1")
                .bind(w.id)
                .fetch_one(&t.pool)
                .await
                .unwrap();
        assert!(
            !kept.contains("a-service-key") && !kept.contains("@example.com"),
            "{kept}"
        );

        // Off already: nothing more is sent, and what was on stays kept.
        let (status, _, _) = call(&app, "POST", &at("pause"), OWNER, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(sent(&recorded, &w).len(), w.off.len());

        for (path, on, off, _) in &w.answers {
            recorded.answer_once(Method::Get, path, 200, &off.to_string(), &[]);
            recorded.answer(Method::Get, path, 200, &on.to_string());
        }
        let (status, _, view) = call(&app, "POST", &at("resume"), OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{}: {view}", w.id);
        assert_eq!(
            sent(&recorded, &w)[w.off.len()..],
            planned(&w.on),
            "{}",
            w.id
        );
        assert!(view["pausedAt"].is_null() && view["kept"] == serde_json::json!([]));
        let again = call(&app, "POST", &at("resume"), OWNER, None).await;
        assert_eq!(again.0, StatusCode::BAD_REQUEST);
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM service_pauses")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(actors_of(&t.pool, "service_work_resumed").await.len(), 4);
    t.drop_db().await;
}

/// Only the parts named go off. A change the service refuses is not called a lost answer, and it
/// leaves nothing that looks turned off.
#[tokio::test]
async fn a_part_goes_off_alone_and_a_refused_change_is_said() {
    let Some(t) = TestDb::new("takeover_part").await else {
        return;
    };
    let recorded = Recorded::new();
    radarr(&recorded);
    recorded.answer(Method::Put, "/indexer/bulk", 401, "{}");
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
        recorded.clone(),
    );
    let app = routes::router(st);
    allow(&app).await;
    for body in ["{", r#"{"indexers":["1"]}"#, r#"{"parts":"1"}"#] {
        let (status, _, _) = call(&app, "POST", PAUSE, OWNER, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    // A part it does not have: nothing to do, and nothing is sent.
    let none = Some(r#"{"parts":["9"]}"#);
    assert_eq!(
        call(&app, "POST", PAUSE, OWNER, none).await.0,
        StatusCode::OK
    );
    assert!(changes(&recorded).is_empty());

    let one = Some(r#"{"parts":["2"]}"#);
    let (status, _, said) = call(&app, "POST", PAUSE, OWNER, one).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(
        said["detail"]
            .as_str()
            .unwrap()
            .starts_with("Radarr did not take the change"),
        "{said}"
    );
    let path = "/api/v1/takeovers/radarr/work";
    let (_, _, view) = call(&app, "GET", path, OWNER, None).await;
    assert!(
        view["pausedAt"].is_null() && view["kept"] == serde_json::json!([]),
        "{view}"
    );

    recorded.answer(Method::Put, "/indexer/bulk", 202, "[]");
    for _ in 0..2 {
        recorded.answer_once(Method::Get, "/api/v3/indexer", 200, &indexers(AS_SET), &[]);
    }
    let after = indexers([(true, true), (false, false), (false, false)]);
    recorded.answer(Method::Get, "/api/v3/indexer", 200, &after);
    let (status, _, view) = call(&app, "POST", PAUSE, OWNER, one).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["kept"], serde_json::json!(["Indexer 2"]));
    assert_eq!(
        changes(&recorded).last().unwrap(),
        &serde_json::json!({"ids": [2], "enableRss": false, "enableAutomaticSearch": false})
    );
    t.drop_db().await;
}

/// The way out a start with these variables has: its own services and no other.
pub(super) fn reaching(env: &[(&str, &str)], recorded: Arc<Recorded>) -> Outbound {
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
