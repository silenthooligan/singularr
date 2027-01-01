//! The saved model of quality profiles, lists and naming conventions: versions, undo, where the
//! policy in force comes from, and the routes that read and change it.
//!
//! They run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may create databases
//! on (tools/gate.sh starts one); otherwise each test says so and returns.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::core::auth::{self, Caller};
use singularr::core::config::Config;
use singularr::core::db;
use singularr::core::journal::Journal;
use singularr::core::model::{Area, Grant, NewApiKey};
use singularr::core::outbound::recorded::Recorded;
use singularr::core::outbound::{Allowlist, Outbound};
use singularr::engines::service::EngineSet;
use singularr::homemovies::service::HomeMovies;
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::policy::saved::{self, Change, Origin, SaveError};
use singularr::policy::{ActivePolicy, PolicyCell, PolicySource};
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use singularr_core::profile::{List, ListKind, Model, Stance};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt;

/// A database of its own for one test, dropped when the test ends.
struct TestDb {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDb {
    /// `None` when no test server is configured.
    async fn new(test: &str) -> Option<TestDb> {
        let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
            // The gate sets SINGULARR_TEST_DATABASE=required: a skip fails there.
            assert!(
                std::env::var("SINGULARR_TEST_DATABASE").as_deref() != Ok("required"),
                "{test}: no SINGULARR_TEST_DATABASE_URL (SINGULARR_TEST_DATABASE=required)"
            );
            eprintln!(
                "{test}: skipped, SINGULARR_TEST_DATABASE_URL is not set (see tools/gate.sh)"
            );
            return None;
        };
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("the test database server is reachable");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("mq_{test}_{nanos:x}");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .expect("create the test database");
        let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&format!("{base}/{name}"))
            .await
            .expect("connect to the test database");
        db::migrate(&pool).await.expect("the migrations apply");
        Some(TestDb { pool, admin, name })
    }

    async fn drop_db(self) {
        self.pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

fn env<'a>(extra: &[(&'a str, &'a str)]) -> BTreeMap<&'a str, &'a str> {
    let mut env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
    ]);
    env.extend(extra.iter().copied());
    env
}

const OWNER: &str = "user:owner@example.com";

fn what<'a>(action: &'a str, subject: &'a str) -> Change<'a> {
    Change {
        action,
        subject,
        actor: OWNER,
    }
}

fn group_list(id: &str, name: &str, members: &[&str]) -> List {
    List {
        id: id.to_string(),
        name: name.to_string(),
        kind: ListKind::Group,
        members: members.iter().map(|m| m.to_string()).collect(),
        ..List::default()
    }
}

#[tokio::test]
async fn every_save_is_a_version_and_an_earlier_one_can_be_restored() {
    let Some(t) = TestDb::new("profiles_versions").await else {
        return;
    };
    let journal = Journal::new();
    let config = Config::from(&env(&[])).unwrap();
    let file = ActivePolicy::builtin();
    let seed = saved::imported(&file, &config, None);
    let (_, v1, _) = saved::change(
        &t.pool,
        &journal,
        what("seeded", "policy"),
        || seed.clone(),
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(v1.version, 1);
    assert_eq!(v1.model.profiles.len(), file.policy.lanes.len());

    let (_, v2, active) = saved::change(
        &t.pool,
        &journal,
        what("list_saved", "list:tier-1"),
        Model::default,
        |m| {
            m.lists.push(group_list("tier-1", "Tier 1", &["AAA"]));
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(v2.version, 2);
    assert_eq!(active.source, PolicySource::Saved(2));
    assert!(active.policy.traits.iter().any(|t| t.id == "list.tier-1"));
    assert!(v2.model.profiles.iter().all(|p| {
        p.lists
            .ranked
            .iter()
            .any(|x| x.key == "tier-1" && x.stance == Stance::Allow)
    }));

    // Undo: version 1 again, as version 3.
    let (v3, _) = saved::restore(&t.pool, &journal, 1, OWNER, true)
        .await
        .unwrap();
    assert_eq!(v3.version, 3);
    assert_eq!(v3.model, v1.model);
    let latest = saved::latest(&t.pool).await.unwrap().unwrap();
    assert_eq!((latest.version, latest.action.as_str()), (3, "restored"));
    assert_eq!(latest.subject, "version:1");
    assert!(matches!(
        saved::restore(&t.pool, &journal, 99, OWNER, true).await,
        Err(SaveError::NotFound(_))
    ));

    // A change that does not compile is not saved.
    let refused = saved::change(
        &t.pool,
        &journal,
        what("list_saved", "list:tier-1"),
        Model::default,
        |m| {
            m.lists.push(group_list("tier-1", "Tier 1 again", &["BBB"]));
            m.lists.push(group_list("tier-1", "Tier 1 twice", &["CCC"]));
            Ok(())
        },
    )
    .await;
    assert!(matches!(refused, Err(SaveError::Invalid(_))), "{refused:?}");
    assert_eq!(saved::latest(&t.pool).await.unwrap().unwrap().version, 3);

    // One journal event per save, naming its version.
    let events: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT subject_id, body FROM events WHERE kind = 'policy_model_saved' ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[2].0, "3");
    assert_eq!(events[2].1["action"], "restored");
    assert_eq!(events[2].1["previous"], 2);

    // Putting a version in force swaps the policy every reader gets next.
    let cell = PolicyCell::handle(file.clone());
    let loaded = saved::put_in_force(&t.pool, &journal, &cell, active)
        .await
        .unwrap();
    assert!(loaded.is_some());
    assert_eq!(cell.current().source, PolicySource::Saved(2));
    let (_, changed, _) = saved::change(
        &t.pool,
        &journal,
        what("naming_saved", "naming"),
        Model::default,
        |model| {
            model.naming = vec![singularr_core::profile::Convention {
                kind: singularr_core::profile::NameKind::MovieFolder,
                template: "{Title} ({Year})".into(),
                preset: None,
                rev: 1,
                colon: singularr_core::profile::Colon::Smart,
            }];
            Ok(())
        },
    )
    .await
    .unwrap();
    let (narrow, _) = saved::restore(&t.pool, &journal, 1, "key:1:profiles", false)
        .await
        .unwrap();
    assert_eq!(narrow.model.naming, changed.model.naming);
    t.drop_db().await;
}

#[tokio::test]
async fn the_source_is_the_file_while_one_is_pinned_and_else_the_saved_model() {
    let Some(t) = TestDb::new("profiles_source").await else {
        return;
    };
    let journal = Journal::new();
    let file = ActivePolicy::builtin();

    // SINGULARR_POLICY pins a file: it stays in force, and nothing is saved.
    let pinned = env(&[("SINGULARR_POLICY", "/nonexistent/policy.toml")]);
    let config = Config::from(&pinned).unwrap();
    let settings = Settings::new(&config, &pinned, None);
    assert_eq!(saved::origin(&settings), Origin::File);
    let active = saved::starting_policy(&t.pool, &journal, &settings, &config, file.clone())
        .await
        .unwrap();
    assert_eq!(active.source, PolicySource::Builtin);
    assert!(saved::latest(&t.pool).await.unwrap().is_none());

    // No file pinned: the saved model, which starts as the file imported.
    let open = env(&[]);
    let config = Config::from(&open).unwrap();
    let settings = Settings::new(&config, &open, None);
    assert_eq!(saved::origin(&settings), Origin::Saved);
    let first = saved::starting_policy(&t.pool, &journal, &settings, &config, file.clone())
        .await
        .unwrap();
    assert_eq!(first.source, PolicySource::Saved(1));
    assert_eq!(first.policy.lanes.len(), file.policy.lanes.len());
    let again = saved::starting_policy(&t.pool, &journal, &settings, &config, file.clone())
        .await
        .unwrap();
    assert_eq!(
        (again.source, again.hash),
        (PolicySource::Saved(1), first.hash)
    );

    // The environment can fix the source either way.
    let fixed = env(&[
        ("SINGULARR_POLICY", "/nonexistent/policy.toml"),
        ("SINGULARR_POLICY_SOURCE", "saved"),
    ]);
    let config = Config::from(&fixed).unwrap();
    let settings = Settings::new(&config, &fixed, None);
    assert_eq!(saved::origin(&settings), Origin::Saved);
    t.drop_db().await;
}

const OWNER_HEADER: (&str, &str) = ("x-auth-request-email", "owner@example.com");

/// The application state over a test database, with the built-in policy in force.
fn app_state(pool: &PgPool, journal: Journal, extra: &[(&'static str, &'static str)]) -> AppState {
    let out = Outbound::with_transport(Allowlist::with_metadata_providers(), Recorded::new());
    app_state_over(pool, journal, extra, &out)
}

/// [`app_state`] with the engines calling through `out`.
fn app_state_over(
    pool: &PgPool,
    journal: Journal,
    extra: &[(&'static str, &'static str)],
    out: &Outbound,
) -> AppState {
    let env = env(extra);
    let config = Config::from(&env).unwrap();
    let out = out.clone();
    let settings = Arc::new(Settings::new(&config, &env, None));
    AppState::new(Inner {
        engines: Arc::new(EngineSet::from_config(&config, &out)),
        metadata: Arc::new(ProviderSet::from_config(&config, &out).with_locale(settings.locale())),
        owners: singularr::core::identity::Allowlist::parse(&config.bootstrap.owner_emails),
        requests: Arc::new(Requests::new(&config.request_rules)),
        music: Arc::new(MusicLibrary::new("/media/music")),
        home_movies: Arc::new(HomeMovies::new("/media/homemovies", "/media/videos")),
        settings,
        pages: Default::default(),
        native_searches: Default::default(),
        guides: Default::default(),
        search: Arc::new(singularr::search::Search::new(pool.clone(), &config, &out)),
        notify: singularr::notify::service::Notifier::new(
            pool.clone(),
            journal.clone(),
            out.clone(),
            singularr::core::smtp::recorded::Recorded::new(),
        ),
        config,
        pool: pool.clone(),
        journal,
        policy: PolicyCell::handle(ActivePolicy::builtin()),
    })
}

/// A request to the router: the status, the body as JSON (null when it is not), and as text.
async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut req = Request::builder().method(method).uri(path);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        text,
    )
}

async fn reader_key(pool: &PgPool, journal: &Journal) -> String {
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let created = auth::create_key(
        pool,
        journal,
        &owner,
        &NewApiKey {
            name: "pages".into(),
            grants: Area::EACH
                .into_iter()
                .filter(|a| *a != Area::Settings)
                .map(Grant::whole)
                .collect(),
        },
        &[],
    )
    .await
    .unwrap();
    format!("Bearer {}", created.secret)
}

fn product_policy() -> &'static str {
    Box::leak(format!("{}/../rules/policy.toml", env!("CARGO_MANIFEST_DIR")).into_boxed_str())
}

#[tokio::test]
async fn the_routes_read_change_and_refuse_as_the_source_says() {
    let Some(t) = TestDb::new("profiles_routes").await else {
        return;
    };
    let journal = Journal::new();
    let file = product_policy();
    let state = app_state(&t.pool, journal.clone(), &[("SINGULARR_POLICY", file)]);
    let app = routes::router(state.clone());
    let owner = [OWNER_HEADER];

    // A pinned file: read into the model, read-only.
    let (status, view, _) = call(&app, "GET", "/api/v1/profiles", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["source"]["kind"], "file");
    assert_eq!(view["source"]["fileEnv"], "SINGULARR_POLICY");
    assert_eq!(view["editable"], false);
    let profiles = view["profiles"].as_array().unwrap();
    assert!(!profiles.is_empty());
    assert!(
        profiles
            .iter()
            .all(|p| p["summary"].as_str().is_some_and(|s| !s.is_empty()))
    );
    assert!(view["options"]["groups"].as_array().unwrap().len() >= 7);
    let first = profiles[0]["id"].as_str().unwrap().to_string();

    // A change is refused with a problem that names the file.
    let (status, problem, _) = call(
        &app,
        "PUT",
        &format!("/api/v1/profiles/{first}"),
        &owner,
        Some(profiles[0].clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert!(
        problem["detail"].as_str().unwrap().contains(file),
        "{problem}"
    );

    // A key without the `settings` grant changes nothing: it may not import.
    let key = reader_key(&t.pool, &journal).await;
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/policy/import",
        &[("authorization", key.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/profiles",
        &[("authorization", key.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A dry run saves nothing; it says how many lists each way of gathering them makes and what
    // that changes on the library's files (none here).
    let (status, tiers, _) = call(
        &app,
        "POST",
        "/api/v1/policy/import?mode=tiers&dryRun=true",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tiers}");
    assert_eq!(
        (tiers["dryRun"].clone(), tiers["mode"].clone()),
        (json!(true), json!("tiers"))
    );
    assert_eq!(
        (tiers["releases"].clone(), tiers["acceptChanged"].clone()),
        (json!(0), json!(0))
    );
    let (status, exact, _) = call(
        &app,
        "POST",
        "/api/v1/policy/import?dryRun=true",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{exact}");
    assert_eq!(exact["mode"], "exact");
    assert!(exact["lists"].as_u64().unwrap() >= tiers["lists"].as_u64().unwrap());
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/policy/import?mode=closest",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, view, _) = call(&app, "GET", "/api/v1/profiles", &owner, None).await;
    assert_eq!(view["source"]["kind"], "file");

    // Import: the file becomes version 1 of the saved model, which is the source from now on.
    let (status, imported, _) = call(&app, "POST", "/api/v1/policy/import", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(imported["version"], 1);
    assert_eq!(imported["source"]["kind"], "saved");
    assert_eq!(imported["source"]["settingSource"], "saved");
    let (_, view, _) = call(&app, "GET", "/api/v1/profiles", &owner, None).await;
    assert_eq!(
        (view["editable"].clone(), view["version"].clone()),
        (json!(true), json!(1))
    );
    let (_, policy, _) = call(&app, "GET", "/api/v1/policy", &owner, None).await;
    assert_eq!(policy["source"], "saved:1");

    // A list: members trimmed, once each; every profile has it, allowed.
    let (status, list, _) = call(
        &app,
        "POST",
        "/api/v1/lists",
        &owner,
        Some(json!({"name": "Tier 1", "kind": "group", "members": ["AAA", " AAA ", "", "BBB"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{list}");
    assert_eq!(list["id"], "tier-1");
    assert_eq!(list["members"], json!(["AAA", "BBB"]));
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/lists",
        &owner,
        Some(json!({"members": ["X"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The profile ranks the list first; its line says so; the compiled numbers come on request.
    let (_, profile, _) = call(
        &app,
        "GET",
        &format!("/api/v1/profiles/{first}"),
        &owner,
        None,
    )
    .await;
    assert!(profile["compiled"]["ladder"].is_array(), "{profile}");
    let mut edited = profile.clone();
    let ranked = edited["lists"]["ranked"].as_array_mut().unwrap();
    for pick in ranked.iter_mut() {
        if pick["key"] == "tier-1" {
            pick["stance"] = json!("prefer");
        }
    }
    let (status, saved, _) = call(
        &app,
        "PUT",
        &format!("/api/v1/profiles/{first}"),
        &owner,
        Some(edited.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(
        saved["summary"].as_str().unwrap().contains("Tier 1 first"),
        "{saved}"
    );
    assert_eq!(saved["rev"], profile["rev"].as_i64().unwrap() + 1);

    // Validation: Stop at below Accept from; an option no group has.
    let mut wrong = edited.clone();
    wrong["target"]["sources"] = json!([["Remux"], ["BluRay"], ["WebDl"], ["WebRip"], ["Tv"]]);
    wrong["target"]["acceptFrom"] = json!("BluRay");
    wrong["target"]["stopAt"] = json!("WebDl");
    let (status, problem, _) = call(
        &app,
        "PUT",
        &format!("/api/v1/profiles/{first}"),
        &owner,
        Some(wrong),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert!(
        problem["detail"].as_str().unwrap().contains("Stop at"),
        "{problem}"
    );
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/profiles",
        &owner,
        Some(json!({"name": "Odd", "picture": {"range": [{"key": "nope", "stance": "prefer"}]}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A new profile from a name alone, and a copy of it.
    let (status, created, _) = call(
        &app,
        "POST",
        "/api/v1/profiles",
        &owner,
        Some(json!({"name": "Movies 4K", "target": {"kind": "movie", "resolution": "2160p"}})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["id"], "movies-4k");
    assert_eq!(created["target"]["resolution"], "2160p");
    let sdr = created["picture"]["range"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["key"] == "sdr")
        .unwrap();
    assert_eq!(sdr["stance"], "avoid");
    let (status, copy, _) = call(
        &app,
        "POST",
        "/api/v1/profiles/movies-4k/duplicate",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{copy}");
    assert_eq!(copy["id"], "movies-4k-copy");
    let (status, _, _) = call(
        &app,
        "DELETE",
        "/api/v1/profiles/movies-4k-copy",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The preview ranks under the draft, with the reasons in the profile's words.
    let (status, preview, _) = call(
        &app,
        "POST",
        "/api/v1/profiles/preview",
        &owner,
        Some(json!({
            "profile": edited,
            "releases": ["Movie.2020.1080p.BluRay.x264-NOBODY", "Movie.2020.1080p.BluRay.x264-BBB", "Movie.2020.HDCAM.x264-BBB"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let ranking = preview["ranking"].as_array().unwrap();
    assert_eq!(ranking.len(), 3);
    assert!(
        ranking[0]["name"].as_str().unwrap().ends_with("-BBB"),
        "{preview}"
    );
    let reasons: Vec<&str> = ranking[0]["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["text"].as_str().unwrap())
        .collect();
    assert!(reasons.contains(&"Release groups: Tier 1"), "{reasons:?}");
    assert_eq!(ranking[2]["accepted"], false);

    // Unlisted: what the download client holds that no list names.
    sqlx::query(
        "INSERT INTO downloads (client, hash, name, state) VALUES
           ('qbittorrent', 'h1', 'Movie.2020.1080p.WEB-DL.DDP5.1.H.264-SMURF', 'downloading'),
           ('qbittorrent', 'h2', 'Movie.2021.1080p.WEB-DL.DDP5.1.H.264-AAA', 'downloading')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (status, unlisted, _) = call(&app, "GET", "/api/v1/lists/unlisted", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{unlisted}");
    let names: Vec<&str> = unlisted["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"SMURF") && !names.contains(&"AAA"),
        "{names:?}"
    );
    let (status, _, _) = call(
        &app,
        "PUT",
        "/api/v1/lists/tier-1",
        &owner,
        Some(json!({"name": "Tier 1", "kind": "group", "members": ["AAA", "BBB", "SMURF"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, unlisted, _) = call(&app, "GET", "/api/v1/lists/unlisted", &owner, None).await;
    assert!(
        !unlisted["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["name"] == "SMURF"),
        "{unlisted}"
    );
    let (_, lists, _) = call(&app, "GET", "/api/v1/lists", &owner, None).await;
    let tier = &lists["lists"][0];
    assert_eq!(tier["usedBy"][0]["profile"], first.as_str(), "{lists}");

    // Versions: every change is one; restoring 1 undoes them; the export loads as a policy.
    let (_, versions, _) = call(&app, "GET", "/api/v1/policy/versions", &owner, None).await;
    let list = versions["versions"].as_array().unwrap();
    assert!(list.len() >= 6, "{versions}");
    assert_eq!(list[0]["inForce"], true);
    let (status, restored, _) = call(
        &app,
        "POST",
        "/api/v1/policy/versions/1/restore",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    let (_, profile, _) = call(
        &app,
        "GET",
        &format!("/api/v1/profiles/{first}"),
        &owner,
        None,
    )
    .await;
    assert!(
        !profile["summary"].as_str().unwrap().contains("Tier 1"),
        "{profile}"
    );
    let (status, _, text) = call(&app, "GET", "/api/v1/policy/export", &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(singularr_core::Policy::from_toml(&text).is_ok(), "{text}");

    // Back to the file: the policy in force follows the setting at once, and changes are
    // refused again.
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/settings",
        &owner,
        Some(json!({"values": {"system.policySource": "file"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, policy, _) = call(&app, "GET", "/api/v1/policy", &owner, None).await;
    assert!(
        policy["source"].as_str().unwrap().starts_with("file:"),
        "{policy}"
    );
    let (status, _, _) = call(&app, "DELETE", "/api/v1/lists/tier-1", &owner, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    t.drop_db().await;
}

#[tokio::test]
async fn naming_is_saved_with_a_version_and_previewed_on_the_library_s_files() {
    let Some(t) = TestDb::new("profiles_naming").await else {
        return;
    };
    let journal = Journal::new();
    let state = app_state(
        &t.pool,
        journal.clone(),
        &[("SINGULARR_POLICY", product_policy())],
    );
    let app = routes::router(state.clone());
    let owner = [OWNER_HEADER];

    // One movie file of the library, named the detailed way.
    let name = "10 Cloverfield Lane (2016) {imdb-tt1179933} [Bluray-1080p][DV HDR10][EAC3 Atmos 5.1][x265]-SM737.mkv";
    let held = serde_json::to_value(singularr_core::naming::parse_library_name(name).to_release())
        .unwrap();
    sqlx::query(
        "INSERT INTO libraries (id, name) VALUES ('test-movies', 'Movies') ON CONFLICT DO NOTHING",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, imdb_id, title, sort_title, year)
         VALUES ('movie:tmdb:333371', 'movie', 333371, 'tt1179933', '10 Cloverfield Lane', '10 cloverfield lane', 2016)
         RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id, relative_path,
                             release_name, name_source, parsed, held)
         VALUES ($1, 'test-movies', 'radarr', 1, 1, $2, $2, 'file', $3, $3)",
    )
    .bind(title)
    .bind(name)
    .bind(&held)
    .execute(&t.pool)
    .await
    .unwrap();

    let (status, naming, _) = call(&app, "GET", "/api/v1/naming", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{naming}");
    assert_eq!(naming["conventions"].as_array().unwrap().len(), 5);
    let presets: Vec<_> = naming["presets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|preset| preset["id"].as_str())
        .collect();
    for id in ["detailed", "plex", "jellyfin", "emby", "kodi"] {
        assert!(presets.contains(&id), "{id}: {presets:?}");
    }
    let detailed = naming["conventions"][1]["template"]
        .as_str()
        .unwrap()
        .to_string();

    // The library's file is named the detailed way; the Plex way differs.
    let (status, preview, _) = call(
        &app,
        "POST",
        "/api/v1/naming/preview",
        &owner,
        Some(json!({"kind": "movieFile", "template": detailed})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["mismatches"]["total"], 1);
    assert_eq!(preview["mismatches"]["count"], 0, "{preview}");
    assert_eq!(preview["items"][0]["matches"], true);
    let plex = "{Title} ({Year}) {edition-{Edition}}";
    let (_, preview, _) = call(
        &app,
        "POST",
        "/api/v1/naming/preview",
        &owner,
        Some(json!({"kind": "movieFile", "template": plex, "titles": ["movie-333371"]})),
    )
    .await;
    assert_eq!(preview["mismatches"]["count"], 1);
    assert_eq!(preview["items"][0]["result"], "10 Cloverfield Lane (2016)");

    // Saved by the owner, with a version, while the policy file stays in force.
    let (status, problem, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &owner,
        Some(json!({"template": "{Titel} ({Year})"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    let (status, saved, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &owner,
        Some(json!({"template": plex, "preset": "plex"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        (saved["preset"].clone(), saved["version"].clone()),
        (json!("plex"), json!(1))
    );
    let (_, naming, _) = call(&app, "GET", "/api/v1/naming", &owner, None).await;
    assert_eq!(naming["conventions"][1]["template"], plex);
    let (_, policy, _) = call(&app, "GET", "/api/v1/policy", &owner, None).await;
    assert!(
        !policy["source"].as_str().unwrap().starts_with("saved"),
        "{policy}"
    );
    let (status, _, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/nothing",
        &owner,
        Some(json!({"template": plex})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The colon rule (#778): what a colon in a title becomes in a name. A movie whose title has
    // one.
    let second: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, imdb_id, title, sort_title, year)
         VALUES ('movie:tmdb:954', 'movie', 954, 'tt0117060', 'Mission: Impossible', 'mission impossible', 1996)
         RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let name =
        "Mission - Impossible (1996) {imdb-tt0117060} [Bluray-1080p][EAC3 5.1][x264]-GRP.mkv";
    let held = serde_json::to_value(singularr_core::naming::parse_library_name(name).to_release())
        .unwrap();
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id, relative_path,
                             release_name, name_source, parsed, held)
         VALUES ($1, 'test-movies', 'radarr', 2, 2, $2, $2, 'file', $3, $3)",
    )
    .bind(second)
    .bind(name)
    .bind(&held)
    .execute(&t.pool)
    .await
    .unwrap();
    let short = "{Title} ({Year})";
    let named = |colon: Option<&str>| {
        let mut body = json!({"kind": "movieFile", "template": short, "titles": ["movie-954"]});
        if let Some(colon) = colon {
            body["colon"] = json!(colon);
        }
        body
    };
    // Each rule as the managers write it. A preview that names none is written by the rule in
    // force: smart, for a convention saved without one.
    for (colon, result, by) in [
        (None, "Mission - Impossible (1996)", "smart"),
        (Some("smart"), "Mission - Impossible (1996)", "smart"),
        (Some("delete"), "Mission Impossible (1996)", "delete"),
        (Some("dash"), "Mission- Impossible (1996)", "dash"),
        (
            Some("spaceDash"),
            "Mission - Impossible (1996)",
            "spaceDash",
        ),
        (
            Some("spaceDashSpace"),
            "Mission - Impossible (1996)",
            "spaceDashSpace",
        ),
    ] {
        let (status, preview, _) = call(
            &app,
            "POST",
            "/api/v1/naming/preview",
            &owner,
            Some(named(colon)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        assert_eq!(
            preview["items"][0]["result"], result,
            "{colon:?}: {preview}"
        );
        assert_eq!(preview["colon"], by, "{colon:?}");
    }
    let (status, problem, _) = call(
        &app,
        "POST",
        "/api/v1/naming/preview",
        &owner,
        Some(named(Some("emDash"))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");

    // Saved with the template. One of Singularr's presets names no rule and stays the
    // convention's preset; a save that names no rule keeps the one saved; a name that is no rule
    // saves nothing.
    let (status, saved, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &owner,
        Some(json!({"template": plex, "preset": "plex", "colon": "delete"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        (
            saved["colon"].clone(),
            saved["preset"].clone(),
            saved["version"].clone()
        ),
        (json!("delete"), json!("plex"), json!(2))
    );
    let (_, naming, _) = call(&app, "GET", "/api/v1/naming", &owner, None).await;
    assert_eq!(naming["conventions"][1]["colon"], "delete", "{naming}");
    assert_eq!(naming["conventions"][0]["colon"], "smart", "{naming}");
    let (_, preview, _) = call(
        &app,
        "POST",
        "/api/v1/naming/preview",
        &owner,
        Some(named(None)),
    )
    .await;
    assert_eq!(
        preview["items"][0]["result"], "Mission Impossible (1996)",
        "{preview}"
    );
    assert_eq!(preview["colon"], "delete");
    let (status, saved, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &owner,
        Some(json!({"template": short})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        (saved["colon"].clone(), saved["version"].clone()),
        (json!("delete"), json!(3))
    );
    let (status, problem, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &owner,
        Some(json!({"template": short, "colon": "emDash"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    let (_, naming, _) = call(&app, "GET", "/api/v1/naming", &owner, None).await;
    assert_eq!(
        naming["version"], 3,
        "a refused save saves nothing: {naming}"
    );
    t.drop_db().await;
}

/// A library shaped like a real one, for the naming preview: `movies` movies with one file each
/// (each with the custom format IMAX Enhanced), and `shows` shows of two seasons of `per_season`
/// episodes each, every file with the release and the media info its manager reports, named the
/// detailed way. The episode files are stored in the library's order (by title, season, episode),
/// so their ids follow it, and the first `odd` of them are named with another release group: the
/// detailed preset finds exactly those. Seeded in a few statements.
async fn seed_library(pool: &PgPool, movies: i64, shows: i64, per_season: i64, odd: i64) {
    let movie = "Movie 1 (2001) {imdb-tt0000001} [Bluray-1080p Proper][DV HDR10][EAC3 Atmos 5.1][x265]-GROUP.mkv";
    let episode = "Show 1 (2001) - S01E01 - Episode 1 [WEBDL-1080p][EAC3 5.1][h264]-GROUP.mkv";
    let held = |name: &str| {
        serde_json::to_value(singularr_core::naming::parse_library_name(name).to_release()).unwrap()
    };
    let info = json!({
        "audioBitrate": 768000, "audioChannels": 5.1, "audioCodec": "EAC3 Atmos",
        "audioLanguages": "eng/ger", "audioStreamCount": 2, "videoBitDepth": 10,
        "videoBitrate": 9_800_000, "videoCodec": "x265", "videoFps": 23.976,
        "videoDynamicRange": "HDR", "videoDynamicRangeType": "DV HDR10",
        "resolution": "1920x800", "runTime": "1:58:12", "scanType": "Progressive",
        "subtitles": "eng/ger/fre/spa"
    });
    let episode_info = json!({
        "audioBitrate": 640000, "audioChannels": 5.1, "audioCodec": "EAC3",
        "audioLanguages": "eng", "audioStreamCount": 1, "videoBitDepth": 8,
        "videoBitrate": 5_200_000, "videoCodec": "h264", "videoFps": 23.976,
        "videoDynamicRange": "", "resolution": "1920x1080", "runTime": "43:10",
        "scanType": "Progressive", "subtitles": "eng"
    });
    let run = |sql: &'static str, bind: Option<i64>| {
        let pool = pool.clone();
        async move {
            let q = sqlx::query(sql);
            match bind {
                Some(n) => q.bind(n),
                None => q,
            }
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    run(
        "INSERT INTO libraries (id, name) VALUES ('seed-movies', 'Movies'), ('seed-shows', 'Shows')
         ON CONFLICT DO NOTHING",
        None,
    )
    .await;
    run(
        "INSERT INTO titles (ext_key, kind, tmdb_id, imdb_id, title, sort_title, year)
         SELECT 'movie:tmdb:' || g, 'movie', g, 'tt' || lpad(g::text, 7, '0'), 'Movie ' || g,
                'movie ' || lpad(g::text, 6, '0'), 1950 + g % 70
         FROM generate_series(1, $1::bigint) g",
        Some(movies),
    )
    .await;
    run(
        "INSERT INTO titles (ext_key, kind, tmdb_id, tvdb_id, imdb_id, title, sort_title, year)
         SELECT 'show:tvdb:' || g, 'show', 500000 + g, 300000 + g,
                'tt' || lpad((900000 + g)::text, 7, '0'), 'Show ' || g, 'show ' || lpad(g::text, 6, '0'),
                1990 + g % 30
         FROM generate_series(1, $1::bigint) g",
        Some(shows),
    )
    .await;
    run(
        "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, path)
         SELECT CASE kind WHEN 'movie' THEN 'radarr' ELSE 'sonarr' END, id, id,
                CASE kind WHEN 'movie' THEN 'seed-movies' ELSE 'seed-shows' END,
                CASE kind WHEN 'movie' THEN '/movies/' || title || ' (' || year || ') {tmdb-' || tmdb_id || '}'
                          ELSE '/tv/' || title || ' (' || year || ') {tvdb-' || tvdb_id || '}' END
         FROM titles WHERE ext_key LIKE 'movie:tmdb:%' OR ext_key LIKE 'show:tvdb:%'",
        None,
    )
    .await;
    run(
        "INSERT INTO episodes (title_id, season_number, episode_number, name)
         SELECT t.id, s, e, 'Episode ' || e
         FROM titles t, generate_series(1, 2) s, generate_series(1, $1::bigint) e
         WHERE t.kind = 'show' AND t.ext_key LIKE 'show:tvdb:%'",
        Some(per_season),
    )
    .await;
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id, relative_path,
                             release_name, name_source, parsed, held, media_info, arr_quality,
                             arr_proper, arr_group, size_bytes, arr_custom_formats)
         SELECT t.id, 'seed-movies', 'radarr', t.id, t.id, n, n, 'file', $1, $1, $2, 'Bluray-1080p',
                true, 'GROUP', 8000000000, ARRAY['IMAX Enhanced']
         FROM titles t,
              LATERAL (SELECT t.title || ' (' || t.year || ') {imdb-' || t.imdb_id ||
                              '} [Bluray-1080p Proper][DV HDR10][EAC3 Atmos 5.1][x265]-GROUP.mkv' AS n) x
         WHERE t.kind = 'movie' AND t.ext_key LIKE 'movie:tmdb:%'",
    )
    .bind(held(movie))
    .bind(&info)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id, relative_path,
                             release_name, name_source, parsed, held, media_info, arr_quality,
                             arr_group, season_number, episode_numbers, size_bytes)
         SELECT t.id, 'seed-shows', 'sonarr', t.id, e.id, n, n, 'file', $1, $1, $2, 'WEBDL-1080p',
                'GROUP', e.season_number, ARRAY[e.episode_number], 1500000000
         FROM episodes e JOIN titles t ON t.id = e.title_id,
              LATERAL (SELECT 'Season ' || lpad(e.season_number::text, 2, '0') || '/' || t.title || ' (' || t.year ||
                              ') - S' || lpad(e.season_number::text, 2, '0') || 'E' || lpad(e.episode_number::text, 2, '0') ||
                              ' - ' || e.name || ' [WEBDL-1080p][EAC3 5.1][h264]-GROUP.mkv' AS n) x
         WHERE t.kind = 'show' AND t.ext_key LIKE 'show:tvdb:%'
         ORDER BY t.sort_title, e.season_number, e.episode_number",
    )
    .bind(held(episode))
    .bind(&episode_info)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE copies SET relative_path = replace(relative_path, '-GROUP.mkv', '-OTHER.mkv')
         WHERE id IN (SELECT id FROM copies WHERE engine = 'sonarr' ORDER BY id LIMIT $1)",
    )
    .bind(odd)
    .execute(pool)
    .await
    .unwrap();
}

/// A line the gate's summary keeps, as `requests-speed` writes its own.
async fn compare_profile(
    app: &axum::Router,
    profile: &Value,
    title: Option<&str>,
    releases: &[&str],
) -> Value {
    let (status, result, _) = call(
        app,
        "POST",
        "/api/v1/profiles/preview",
        &[OWNER_HEADER],
        Some(json!({"profile": profile, "title": title, "releases": releases})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    result
}

fn input(preview: &Value, number: i64) -> &Value {
    preview["ranking"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["input"] == number)
        .unwrap()
}

#[tokio::test]
async fn profile_comparison_keeps_ranking_separate_from_replacement() {
    let Some(t) = TestDb::new("profiles_compare").await else {
        return;
    };
    let recorded = Recorded::new();
    let out = Outbound::with_transport(Allowlist::with_metadata_providers(), recorded.clone());
    let app = routes::router(app_state_over(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_POLICY", product_policy()),
            ("SINGULARR_TMDB_TOKEN", "fixture"),
        ],
        &out,
    ));
    seed_library(&t.pool, 1, 1, 2, 0).await;
    let (status, selected, _) = call(
        &app,
        "GET",
        "/api/v1/titles?kind=movie&q=Movie&per_page=6",
        &[OWNER_HEADER],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(selected["items"][0]["id"].is_number(), "{selected}");
    assert!(recorded.urls_seen().is_empty());
    let (_, saved, _) = call(&app, "GET", "/api/v1/profiles", &[OWNER_HEADER], None).await;
    let profiles = saved["profiles"].as_array().unwrap();
    let profile = |id: &str| profiles.iter().find(|p| p["id"] == id).unwrap();
    let movie = profile("movies-hd");
    let title = Some("movie-1");
    let names = [
        "Movie.1.1951.1080p.WEB-DL.x264-GRP",
        "Movie.1.1951.1080p.BluRay.REMUX.x265-GRP",
    ];
    let sample = compare_profile(&app, movie, None, &[]).await;
    assert_eq!(sample["sample"], true);
    assert!(sample["ranking"][0]["current"].is_null());
    let plain = compare_profile(&app, movie, None, &names).await;
    assert_eq!(plain["sample"], false);
    assert!(input(&plain, 1)["current"].is_null());
    let original = input(&plain, 1);
    assert_eq!(original["saved"]["score"], original["score"]);
    let mut changed = movie.clone();
    let minimum = original["floor"].as_i64().unwrap();
    changed["scores"]["minimum"] = json!(minimum);
    let boundary =
        compare_profile(&app, &changed, None, &[names[0], names[0], "Unidentified"]).await;
    assert_eq!(input(&boundary, 1)["accepted"], true, "{boundary}");
    assert_eq!(input(&boundary, 2)["floor"], json!(minimum));
    assert_eq!(input(&boundary, 3)["why"], "Quality unknown");
    assert!(input(&boundary, 3)["rank"].is_null());
    changed["scores"]["minimum"] = json!(minimum + 1);
    let rejected = compare_profile(&app, &changed, None, &names).await;
    assert_eq!(input(&rejected, 1)["accepted"], false);
    assert_eq!(input(&rejected, 1)["saved"]["accepted"], true);
    assert_eq!(input(&rejected, 1)["saved"]["score"], original["score"]);

    // A name without audio evidence cannot outrank an otherwise equal
    // release by dodging a format penalty. No preference changes are saved.
    let mut risk = movie.clone();
    risk["sound"]["formats"] = json!([{"key":"aac","stance":"avoid","points":-75}]);
    risk["scores"]["minimum"] = json!(-500_000);
    let audio = compare_profile(
        &app,
        &risk,
        None,
        &[
            "Movie.1.1951.1080p.WEB-DL.x264-GRP",
            "Movie.1.1951.1080p.WEB-DL.DTS.x264-GRP",
            "Movie.1.1951.1080p.WEB-DL.AAC.x264-GRP",
        ],
    )
    .await;
    let unknown = input(&audio, 1);
    assert!(
        unknown["uncertain"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["points"] == -75),
        "{unknown}"
    );
    assert!(unknown["floor"].as_i64().unwrap() <= unknown["score"].as_i64().unwrap() - 75);
    assert!(
        input(&audio, 3)["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["points"] == -75)
    );
    assert!(input(&audio, 2)["floor"].as_i64() > unknown["floor"].as_i64());

    let ranked = compare_profile(&app, movie, title, &names).await;
    assert_eq!(ranked["ranking"][0]["input"], 2, "{ranked}");
    let first = &input(&ranked, 1)["current"];
    assert_eq!(first["decision"], "keep", "{first}");
    assert_eq!(first["reason"], "Lower quality", "{first}");
    let second = &input(&ranked, 2)["current"];
    assert_eq!(second["decision"], "upgrade", "{second}");
    assert!(second["score"].is_number());
    assert!(second["quality"].is_string());
    assert!(second["file"].as_str().unwrap().ends_with(".mkv"));

    // A better source still ranks first when the held file has reached both cutoffs.
    let mut draft = movie.clone();
    draft["scores"]["cutoff"] = json!(0);
    draft["scores"]["cutoffQuality"] = json!("Bluray-1080p");
    let ranked = compare_profile(&app, &draft, title, &names).await;
    assert_eq!(ranked["ranking"][0]["input"], 2);
    assert_eq!(input(&ranked, 2)["current"]["decision"], "keep", "{ranked}");
    assert_eq!(input(&ranked, 2)["current"]["reason"], "Cutoff met");
    assert_eq!(input(&ranked, 2)["saved"]["current"]["decision"], "upgrade");

    let wrong = compare_profile(
        &app,
        movie,
        title,
        &[
            "Other.1951.1080p.BluRay.REMUX.x265-GRP",
            "Movie.1.1951.Directors.Cut.1080p.BluRay.REMUX.x265-GRP",
        ],
    )
    .await;
    for i in [1, 2] {
        assert_eq!(
            input(&wrong, i)["current"]["decision"],
            "unknown",
            "{wrong}"
        );
    }

    sqlx::query("UPDATE copies SET edition_label = 'Unrated Extended' WHERE engine = 'radarr'")
        .execute(&t.pool)
        .await
        .unwrap();
    let combined = compare_profile(
        &app,
        movie,
        title,
        &["Movie.1.1951.Unrated.Extended.1080p.BluRay.REMUX.x265-GRP"],
    )
    .await;
    assert_eq!(
        input(&combined, 1)["current"]["decision"],
        "upgrade",
        "{combined}"
    );

    let show = profile("shows-hd");
    let episodes = [
        "Show.1.1991.S01E02.1080p.BluRay.x265-GRP",
        "Show.1.1991.S01E08.1080p.BluRay.x265-GRP",
    ];
    // A change of media type has no saved decision for the new kind of file.
    let mut switched = show.clone();
    switched["id"] = movie["id"].clone();
    let cross = compare_profile(&app, &switched, Some("show-500001"), &episodes).await;
    assert_eq!(cross["differentKind"], true);
    assert_eq!(input(&cross, 1)["current"]["decision"], "upgrade");
    assert!(
        cross["ranking"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["saved"].is_null())
    );
    let narrow = json!({"profile":show,"title":"show-500001","limit":1,"releases":episodes});
    let (_, later, _) = call(
        &app,
        "POST",
        "/api/v1/profiles/preview",
        &[OWNER_HEADER],
        Some(narrow.clone()),
    )
    .await;
    assert_eq!(later["ranking"].as_array().unwrap().len(), 3);
    assert_eq!(input(&later, 1)["current"]["decision"], "upgrade");
    let ranked = compare_profile(&app, show, Some("show-500001"), &episodes).await;
    let current = &input(&ranked, 1)["current"];
    assert_eq!(current["decision"], "upgrade", "{current}");
    let name = current["file"].as_str().unwrap();
    assert!(name.contains("S01E02") && !name.contains('/'), "{name}");
    assert_eq!(input(&ranked, 2)["current"]["decision"], "unknown");
    sqlx::query(
        "UPDATE copies SET episode_numbers = ARRAY[2,3]
         WHERE engine = 'sonarr' AND season_number = 1 AND episode_numbers = ARRAY[2]",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let shared = compare_profile(&app, show, Some("show-500001"), &episodes).await;
    assert_eq!(
        input(&shared, 1)["current"]["reason"],
        "Shared episode file"
    );
    sqlx::query("UPDATE copies SET episode_numbers = ARRAY[2] WHERE engine = 'sonarr' AND season_number = 1")
        .execute(&t.pool).await.unwrap();
    let (_, duplicate, _) = call(
        &app,
        "POST",
        "/api/v1/profiles/preview",
        &[OWNER_HEADER],
        Some(narrow),
    )
    .await;
    assert_eq!(
        input(&duplicate, 1)["current"]["reason"],
        "Multiple matching files"
    );
    let (_, after, _) = call(&app, "GET", "/api/v1/profiles", &[OWNER_HEADER], None).await;
    assert_eq!(after["profiles"], saved["profiles"]);
    assert_eq!(after["version"], saved["version"]);
    t.drop_db().await;
}

#[tokio::test]
async fn profile_comparison_uses_tags_from_every_manager_and_refuses_conflicting_ids() {
    let Some(t) = TestDb::new("profiles_context").await else {
        return;
    };
    let policy = singularr_core::policy::Policy::from_toml(
        r#"
name = "Preview"
version = "1"
[[traits]]
id = "tag.favorite"
label = "Favorite titles"
category = "custom"
why = "The title carries the favorite tag."
when = { title_tag = ["favorite"] }

[[lanes]]
id = "movies-hd"
label = "Movies"
ladder = [["Remux-1080p"], ["Bluray-1080p"]]
min_score = 50
upgrade_step = 1
points = { "tag.favorite" = 100 }

[[protections]]
id = "keep"
label = "Protected title"
why = "Keep the current file."
tags = ["keep"]
"#,
    )
    .unwrap();
    let journal = Journal::new();
    let config = Config::from(&env(&[])).unwrap();
    let seed = saved::imported_as(&policy, &config, None, Default::default());
    saved::change(
        &t.pool,
        &journal,
        what("seeded", "policy"),
        || seed,
        |_| Ok(()),
    )
    .await
    .unwrap();
    let app = routes::router(app_state(&t.pool, journal, &[]));
    seed_library(&t.pool, 1, 0, 0, 0).await;
    let (_, view, _) = call(&app, "GET", "/api/v1/profiles", &[OWNER_HEADER], None).await;
    let profile = &view["profiles"][0];
    let names = ["Movie.1.1951.1080p.BluRay.REMUX.x265-GRP"];
    let local: i64 = sqlx::query_scalar("SELECT id FROM titles WHERE tmdb_id = 1")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, tags)
         VALUES ('second', 99, $1, 'seed-movies', ARRAY['favorite','keep'])",
    )
    .bind(local)
    .execute(&t.pool)
    .await
    .unwrap();
    let plain = compare_profile(&app, profile, None, &names).await;
    assert_eq!(input(&plain, 1)["score"], 0);
    let result = compare_profile(&app, profile, Some("movie-1"), &names).await;
    let given = input(&result, 1);
    assert_eq!(given["score"], 100, "{given}");
    assert_eq!(given["accepted"], true);
    assert_eq!(given["current"]["reason"], "Protected", "{given}");
    assert_eq!(given["current"]["decision"], "keep");
    assert!(
        result["ranking"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["score"] == 100)
    );

    sqlx::query(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('duplicate:1', 'movie', 1, 'Other', 'other', 2020)",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/profiles/preview",
        &[OWNER_HEADER],
        Some(json!({"profile": profile, "title": "movie-1", "releases": names})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let exact = compare_profile(&app, profile, Some(&local.to_string()), &names).await;
    assert_eq!(input(&exact, 1)["current"]["reason"], "Protected");
    t.drop_db().await;
}

#[tokio::test]
async fn rename_preview_covers_physical_files_and_keeps_the_full_episode_set() {
    let Some(t) = TestDb::new("rename_season").await else {
        return;
    };
    seed_library(&t.pool, 1, 1, 51, 0).await;
    sqlx::raw_sql(
        "DELETE FROM copies WHERE season_number = 2;
         UPDATE copies SET episode_numbers = ARRAY[51,52] WHERE episode_numbers = ARRAY[51];",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(app_state(&t.pool, Journal::new(), &[]));
    let owner = [OWNER_HEADER];
    let path = "/api/v1/titles/show-500001/rename-preview";
    let (status, result, text) = call(&app, "GET", path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(result["source"], "detailed");
    assert_eq!(result["checked"], 51);
    assert_eq!(result["partial"], false);
    assert!(!text.contains("Season 01/") && !text.contains("/tv/"));
    let rows = result["items"].as_array().unwrap();
    assert_eq!(rows.len(), 51);
    let shared: Vec<_> = rows
        .iter()
        .filter(|r| r["episodes"] == json!([51, 52]))
        .collect();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0]["status"], "changed", "{}", shared[0]);
    assert!(
        shared[0]["proposed"]
            .as_str()
            .unwrap()
            .contains("S01E51E52")
    );
    // The title page can resolve a show by TVDB alone and return its local id.
    let local: i64 =
        sqlx::query_scalar("UPDATE titles SET tmdb_id = NULL WHERE tvdb_id = 300001 RETURNING id")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    let local_path = format!("/api/v1/titles/title-{local}/rename-preview");
    let (status, local_result, _) = call(&app, "GET", &local_path, &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(local_result["checked"], 51);
    assert_eq!(local_result["items"][0]["copyId"], rows[0]["copyId"]);
    assert_eq!(
        call(&app, "GET", path, &owner, None).await.0,
        StatusCode::NOT_FOUND
    );
    for id in [
        "movie-500001",
        "movie-900001",
        "show-1",
        "title-0",
        "missing",
    ] {
        let path = format!("/api/v1/titles/{id}/rename-preview");
        let (status, _, _) = call(&app, "GET", &path, &owner, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{id}");
    }
    let (status, _, _) = call(&app, "GET", path, &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    t.drop_db().await;
}

#[tokio::test]
async fn rename_preview_checks_neighbors_in_each_folder_and_preserves_editions() {
    let Some(t) = TestDb::new("rename_movie").await else {
        return;
    };
    seed_library(&t.pool, 1, 0, 0, 0).await;
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex-a', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
           VALUES ('m1', 'Movies', 'movie', 'plex-a', '1', 'server');
         UPDATE copies SET relative_path = 'private/movie.mkv';
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held)
         SELECT c.title_id, c.library_id, c.engine, c.engine_title_id, x.id, x.path,
                c.release_name, c.name_source, c.parsed, c.held
         FROM copies c, (VALUES (501, 'private/Movie 1 (1951).mkv'), (502, 'other/second.mkv'),
           (503, 'private/a.mp4'), (504, 'private/b.mp4'), (505, 'private/disc.iso'),
           (506, 'private/long.mkv'), (507, 'private/short.mkv'), (508, 'native/old.MKV')) x(id,path);
         UPDATE copies SET edition_marked = true, edition_label =
           CASE engine_file_id WHEN 506 THEN 'Extended' ELSE 'Theatrical' END
           WHERE engine_file_id IN (506,507);
         UPDATE copies SET engine = 'plex-a', library_id = 'm1' WHERE engine_file_id = 508;",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(app_state(&t.pool, Journal::new(), &[]));
    let owner = [OWNER_HEADER];
    let (status, saved, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &owner,
        Some(json!({"template": "{Title} {(Year)}"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let path = "/api/v1/titles/movie-1/rename-preview";
    let (status, result, text) = call(&app, "GET", path, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(result["source"], "saved");
    assert_eq!(result["checked"], 9);
    assert!(!text.contains("private/") && !text.contains("/movies/"));
    let rows = result["items"].as_array().unwrap();
    let file = |name: &str| rows.iter().find(|r| r["current"] == name).unwrap();
    assert_eq!(file("movie.mkv")["owner"], "Manager");
    assert_eq!(file("movie.mkv")["reason"], "Name already in use");
    assert_eq!(file("Movie 1 (1951).mkv")["status"], "unchanged");
    assert_eq!(file("second.mkv")["status"], "changed");
    assert_eq!(file("a.mp4")["reason"], "Same proposed name");
    assert_eq!(file("b.mp4")["status"], "conflict");
    assert_eq!(file("disc.iso")["status"], "skipped");
    assert_eq!(file("old.MKV")["owner"], "Native");
    assert_eq!(file("old.MKV")["proposed"], "Movie 1 (1951).MKV");
    for (name, edition) in [("long.mkv", "Extended"), ("short.mkv", "Theatrical")] {
        assert_eq!(file(name)["edition"], edition);
        assert!(file(name)["proposed"].as_str().unwrap().contains(edition));
        assert_eq!(file(name)["status"], "changed");
    }
    // A file found by a folder scan also occupies a name. It is never
    // actionable, even when its id is the same number as a tracked copy's.
    sqlx::query(
        "INSERT INTO untracked_files
          (title_id, engine, library_id, path, file_name, edition_key, edition_label)
         SELECT title_id, engine, library_id, path || '/other/Movie 1 (1951).mkv',
                'Movie 1 (1951).mkv', 'default', 'Default'
         FROM title_engines WHERE engine = 'radarr'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (_, with_scan, text) = call(&app, "GET", path, &owner, None).await;
    assert!(!text.contains("/other/") && !text.contains("/movies/"));
    assert_eq!(with_scan["checked"], 10);
    let rows = with_scan["items"].as_array().unwrap();
    let tracked = rows.iter().find(|r| r["current"] == "second.mkv").unwrap();
    assert_eq!(tracked["reason"], "Name already in use");
    let extra = rows.iter().find(|r| r["owner"] == "Untracked").unwrap();
    assert!(extra["copyId"].is_null() && extra["untrackedId"].is_number());
    assert_eq!(extra["status"], "skipped");
    assert!(extra["proposed"].is_null());
    sqlx::query("UPDATE untracked_files SET path = replace(path, '/other/', '/separate/')")
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, apart, _) = call(&app, "GET", path, &owner, None).await;
    let tracked = apart["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["current"] == "second.mkv")
        .unwrap();
    assert_eq!(tracked["status"], "changed");
    sqlx::raw_sql(
        "UPDATE copies SET relative_path = '/videos/old.MKV' WHERE engine = 'plex-a';
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
           VALUES ('m2', 'Family films', 'movie', 'plex-a', '2', 'server');
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held)
         SELECT title_id, 'm2', engine, engine_title_id + 1, 509, '/videos/Movie 1 (1951).mkv',
                release_name, name_source, parsed, held FROM copies WHERE engine = 'plex-a';",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (_, overlap, _) = call(&app, "GET", path, &owner, None).await;
    let native = overlap["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["current"] == "old.MKV")
        .unwrap();
    assert_eq!(native["status"], "conflict");
    sqlx::query(
        "UPDATE copies SET relative_path = '/different/old.MKV' WHERE engine_file_id = 508",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let (_, apart, _) = call(&app, "GET", path, &owner, None).await;
    let native = apart["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["current"] == "old.MKV")
        .unwrap();
    assert_eq!(native["status"], "changed");
    sqlx::query("UPDATE titles SET year = NULL")
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, result, _) = call(&app, "GET", path, &owner, None).await;
    assert!(
        result["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "skipped")
    );
    t.drop_db().await;
}

#[tokio::test]
async fn rename_preview_limits_large_titles_and_never_queries_the_manager() {
    let Some(t) = TestDb::new("rename_cap").await else {
        return;
    };
    seed_library(&t.pool, 1, 1, 1001, 0).await;
    let (state, radarr) = with_radarr(&t.pool, None, None);
    let app = routes::router(state);
    let owner = [OWNER_HEADER];
    let path = "/api/v1/titles/show-500001/rename-preview";
    let (status, result, _) = call(&app, "GET", path, &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["checked"], 2000);
    assert_eq!(result["partial"], true);
    let rows = result["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2000);
    assert!(rows.iter().all(|r| r["status"] != "changed"));
    assert!(
        rows.iter()
            .any(|r| r["reason"] == "Incomplete collision check")
    );
    assert!(saved::latest(&t.pool).await.unwrap().is_none());

    // Save the fixture before connecting a manager. Saving needs live settings.
    let setup = routes::router(app_state(&t.pool, Journal::new(), &[]));
    let (status, version, _) = call(
        &setup,
        "PUT",
        "/api/v1/naming/movieFile",
        &owner,
        Some(json!({"template": "{Title} [{Custom Formats}]"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{version}");
    let movie = "/api/v1/titles/movie-1/rename-preview";
    let (status, result, _) = call(&app, "GET", movie, &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        result["items"][0]["reason"],
        "Manager format settings required"
    );
    assert_eq!(saved::latest(&t.pool).await.unwrap().unwrap().version, 1);
    assert!(radarr.calls.lock().unwrap().is_empty());
    t.drop_db().await;
}

fn report(line: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "== naming-preview: {line}");
}

/// A preview through the router, as the owner: its status, its answer and how long it took.
async fn preview_answer(
    app: &axum::Router,
    body: Value,
) -> (StatusCode, Value, std::time::Duration) {
    let at = std::time::Instant::now();
    let (status, v, _) = call(
        app,
        "POST",
        "/api/v1/naming/preview",
        &[OWNER_HEADER],
        Some(body),
    )
    .await;
    (status, v, at.elapsed())
}

/// A preview that answers: its answer and how long it took.
async fn preview(app: &axum::Router, body: Value) -> (Value, std::time::Duration) {
    let (status, v, took) = preview_answer(app, body).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    (v, took)
}

/// `GET /api/v1/naming` as the owner: its answer and how long it took.
async fn naming_page(app: &axum::Router) -> (Value, std::time::Duration) {
    let at = std::time::Instant::now();
    let (status, v, _) = call(app, "GET", "/api/v1/naming", &[OWNER_HEADER], None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    (v, at.elapsed())
}

/// Whether the naming page offers a preset.
fn offers(page: &Value, preset: &str) -> bool {
    page["presets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == preset)
}

/// Every episode file read whole, every column, in the library's order: what each preview read
/// before it read a bounded part, and what a preview's time is held against.
async fn full_read(pool: &PgPool) -> std::time::Duration {
    let at = std::time::Instant::now();
    let files = sqlx::query_as::<_, singularr::catalog::store::HeldFile>(
        "SELECT c.id AS copy_id, c.title_id, t.title, t.year, t.kind, t.tmdb_id, t.tvdb_id,
                t.imdb_id, c.season_number, c.episode_numbers, c.relative_path,
                te.path AS folder, e.name AS episode_title, c.size_bytes,
                c.edition_label, c.edition_marked, c.held, c.indexer_flags, c.media_info, c.languages,
                t.original_language, COALESCE(te.tags, '{}') AS tags, c.arr_quality,
                c.arr_proper, c.arr_repack, c.arr_group, c.arr_edition, c.arr_custom_formats
         FROM copies c
         JOIN titles t ON t.id = c.title_id
         LEFT JOIN title_engines te
                ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
         LEFT JOIN episodes e
                ON e.title_id = c.title_id AND e.season_number = c.season_number
               AND e.episode_number = c.episode_numbers[1]
         WHERE t.kind = 'show'
         ORDER BY t.sort_title, c.season_number NULLS FIRST, c.episode_numbers, c.id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(files.len(), 20_000);
    at.elapsed()
}

/// Every preset of each kind previewed on a library of 5,000 movie files and 20,000 episode files
/// (5,000 movie folders, 400 series folders, 800 season folders), 500 of the episode files named
/// with another release group. Each preview reads `PASS` names at most: its time is held against
/// one whole read of the episode files (what each preview did before), not against a clock, so a
/// busy runner cannot fail it, and the five the Naming tab sends when it opens take less than three
/// such reads. Titles named by the caller get their own names. The times go to the gate's summary.
#[tokio::test]
async fn every_preset_previews_a_bounded_part_of_a_large_library() {
    let Some(t) = TestDb::new("naming_large").await else {
        return;
    };
    use singularr::api::naming::PASS;
    use singularr_core::convention::PRESETS;
    use singularr_core::profile::NameKind;
    use std::time::Duration;
    let app = routes::router(app_state(&t.pool, Journal::new(), &[]));
    seed_library(&t.pool, 5_000, 400, 25, 500).await;
    let full = full_read(&t.pool).await.min(full_read(&t.pool).await);
    report(&format!(
        "every episode file read whole, as each preview did before: {} ms",
        full.as_millis()
    ));
    let mut episodes = Vec::new();
    for kind in NameKind::ALL {
        let total: i64 = match kind {
            NameKind::MovieFolder | NameKind::MovieFile => 5_000,
            NameKind::SeriesFolder => 400,
            NameKind::SeasonFolder => 800,
            NameKind::EpisodeFile => 20_000,
        };
        let mut times = Vec::new();
        for p in PRESETS {
            let (v, took) = preview(
                &app,
                json!({"kind": kind.key(), "template": p.template(kind), "limit": 8}),
            )
            .await;
            let m = &v["mismatches"];
            let what = format!("{} {}: {v}", kind.key(), p.id);
            assert_eq!(v["source"], "library", "{what}");
            assert_eq!(m["total"], total, "{what}");
            assert_eq!(m["checked"], total.min(PASS), "{what}");
            assert!(m["next"].is_null(), "{what}");
            assert_eq!(v["items"].as_array().unwrap().len(), 8, "{what}");
            assert!(v["formats"].is_null(), "{what}");
            // The library was named the detailed way (500 episode files aside); Kodi's names
            // differ, but for its seasons.
            if p.id == "detailed" && kind != NameKind::EpisodeFile {
                assert_eq!(m["count"], 0, "{what}");
            }
            if p.id == "kodi" && kind != NameKind::SeasonFolder {
                assert_eq!(m["count"], m["checked"], "{what}");
            }
            if kind == NameKind::EpisodeFile {
                episodes.push(took);
            }
            times.push(format!("{} {} ms", p.id, took.as_millis()));
            assert!(
                took < Duration::from_secs(10),
                "{} {}: {took:?}",
                kind.key(),
                p.id
            );
        }
        report(&format!(
            "{} ({total} names): {}",
            kind.key(),
            times.join(", ")
        ));
    }
    // Each reads a part: the median episode-file preview is quicker than one whole read.
    episodes.sort();
    let median = episodes[episodes.len() / 2];
    assert!(median < full, "median {median:?}, a whole read {full:?}");

    // The tab opening: a preview of each kind at once.
    let at = std::time::Instant::now();
    let opened = futures::future::join_all(NameKind::ALL.into_iter().map(|kind| {
        preview(
            &app,
            json!({"kind": kind.key(), "template": PRESETS[0].template(kind), "limit": 8}),
        )
    }))
    .await;
    let together = at.elapsed();
    assert_eq!(opened.len(), 5);
    report(&format!(
        "the tab opening, five at once: {} ms",
        together.as_millis()
    ));
    assert!(together < full * 3, "{together:?}, a whole read {full:?}");

    // Titles named by the caller: their own names, in the library's order.
    let (v, _) = preview(
        &app,
        json!({"kind": "movieFile", "template": "{Title}", "titles": ["movie-42"]}),
    )
    .await;
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{v}");
    assert_eq!(items[0]["titleId"], "movie-42");
    let (v, _) = preview(
        &app,
        json!({"kind": "episodeFile", "template": "{Title}", "titles": ["show-500007"], "limit": 3}),
    )
    .await;
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{v}");
    assert!(items.iter().all(|i| i["titleId"] == "show-500007"), "{v}");
    assert!(
        items[0]["current"].as_str().unwrap().contains("S01E01"),
        "{v}"
    );

    t.drop_db().await;
}

/// The sample of a large library is spread over it and the same at every preview. The 500 episode
/// files named otherwise are the first 500 in the library's order and by id: the first 2,000 names
/// hold all of them; a sample spread over the 20,000 holds about 50, the same ones each time.
#[tokio::test]
async fn the_sample_of_a_large_library_is_spread_and_stable() {
    let Some(t) = TestDb::new("naming_spread").await else {
        return;
    };
    use singularr_core::convention::PRESETS;
    use singularr_core::profile::NameKind;
    let app = routes::router(app_state(&t.pool, Journal::new(), &[]));
    seed_library(&t.pool, 5_000, 400, 25, 500).await;
    let detailed =
        json!({"kind": "episodeFile", "template": PRESETS[0].template(NameKind::EpisodeFile)});
    let (a, _) = preview(&app, detailed.clone()).await;
    let (b, _) = preview(&app, detailed.clone()).await;
    let found = a["mismatches"]["count"].as_i64().unwrap();
    assert!((10..=150).contains(&found), "{found} of 2,000: {a}");
    assert_eq!(
        a["mismatches"], b["mismatches"],
        "the same sample each time"
    );

    t.drop_db().await;
}

/// The whole of a large library, a part at a time after the last id read (`after`): every file
/// once, exactly the 500 named otherwise, no part counting the library again, and no empty part
/// at the end.
#[tokio::test]
async fn a_large_library_is_checked_whole_a_part_at_a_time() {
    let Some(t) = TestDb::new("naming_walk").await else {
        return;
    };
    use singularr_core::convention::PRESETS;
    use singularr_core::profile::NameKind;
    let app = routes::router(app_state(&t.pool, Journal::new(), &[]));
    seed_library(&t.pool, 5_000, 400, 25, 500).await;
    let (mut after, mut checked, mut count, mut parts) = (0_i64, 0_i64, 0_i64, 0);
    let at = std::time::Instant::now();
    loop {
        let (v, _) = preview(&app, json!({"kind": "episodeFile", "template": PRESETS[0].template(NameKind::EpisodeFile), "after": after})).await;
        let m = &v["mismatches"];
        assert!(m["total"].is_null(), "{v}");
        checked += m["checked"].as_i64().unwrap();
        count += m["count"].as_i64().unwrap();
        parts += 1;
        match m["next"].as_i64() {
            Some(next) => {
                assert!(next > after, "{v}");
                after = next;
            }
            None => break,
        }
    }
    report(&format!(
        "20,000 episode files in {parts} parts: {} ms",
        at.elapsed().as_millis()
    ));
    assert_eq!((checked, count, parts), (20_000, 500, 10));

    t.drop_db().await;
}

/// A template longer than a name can be is refused before anything is read.
#[tokio::test]
async fn a_template_longer_than_a_name_is_refused() {
    let Some(t) = TestDb::new("naming_long").await else {
        return;
    };
    let app = routes::router(app_state(&t.pool, Journal::new(), &[]));
    let (status, problem, _) = preview_answer(
        &app,
        json!({"kind": "movieFile", "template": "{Title}".repeat(147)}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    let (status, problem, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &[OWNER_HEADER],
        Some(json!({"template": "{Title}".repeat(147)})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    t.drop_db().await;
}

/// Radarr's address in these tests.
const RADARR: &str = "http://192.0.2.61:7979";

/// A Radarr that answers how it names files and its custom formats from the recorded answers, each
/// after its own delay, or never (`None`), and notes each call as it starts.
struct Scripted {
    recorded: Arc<Recorded>,
    naming: Option<std::time::Duration>,
    formats: Option<std::time::Duration>,
    calls: std::sync::Mutex<Vec<String>>,
}

impl Scripted {
    /// How many calls to a path ending so have started.
    fn asked(&self, path: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.ends_with(path))
            .count()
    }
}

#[async_trait::async_trait]
impl singularr::core::outbound::Transport for Scripted {
    async fn send(
        &self,
        url: reqwest::Url,
        req: &singularr::core::outbound::OutRequest,
    ) -> Result<singularr::core::outbound::OutResponse, String> {
        self.calls.lock().unwrap().push(url.path().to_string());
        let wait = if url.path().ends_with("/config/naming") {
            self.naming
        } else if url.path().ends_with("/customformat") {
            self.formats
        } else {
            Some(std::time::Duration::ZERO)
        };
        match wait {
            None => std::future::pending().await,
            Some(wait) => {
                tokio::time::sleep(wait).await;
                singularr::core::outbound::Transport::send(self.recorded.as_ref(), url, req).await
            }
        }
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// The application state with one Radarr, which says how it names files after `naming` and lists
/// its custom formats after `formats` (`None`: never); and that Radarr, to count its calls.
fn with_radarr(
    pool: &PgPool,
    naming: Option<std::time::Duration>,
    formats: Option<std::time::Duration>,
) -> (AppState, Arc<Scripted>) {
    with_radarr_saying(
        pool,
        include_str!("fixtures/radarr_naming.json"),
        naming,
        formats,
    )
}

/// The same with a Radarr that answers how it names files with `said`.
fn with_radarr_saying(
    pool: &PgPool,
    said: &str,
    naming: Option<std::time::Duration>,
    formats: Option<std::time::Duration>,
) -> (AppState, Arc<Scripted>) {
    use singularr::core::outbound::Method;
    let recorded = Recorded::new();
    recorded.answer(Method::Get, "/api/v3/config/naming", 200, said);
    recorded.answer(
        Method::Get,
        "/api/v3/customformat",
        200,
        include_str!("fixtures/radarr_customformat.json"),
    );
    let mut allow = Allowlist::with_metadata_providers();
    allow.allow_engine("radarr", RADARR, &[]).unwrap();
    let radarr = Arc::new(Scripted {
        recorded,
        naming,
        formats,
        calls: std::sync::Mutex::new(Vec::new()),
    });
    let out = Outbound::with_transport(allow, radarr.clone());
    let state = app_state_over(
        pool,
        Journal::new(),
        &[("RADARR_URL", RADARR), ("RADARR_API_KEY", "fixture")],
        &out,
    );
    assert_eq!(state.engines.arrs.len(), 1, "Radarr is configured");
    (state, radarr)
}

/// Radarr's movie folder format in Singularr's tokens (`fixtures/radarr_naming.json`).
const RADARR_FOLDER: &str = "{Clean Title} ({Year}) {tmdb-{TmdbId}}";

/// A manager slower than the limit: the page answers within the limit with the product's
/// conventions, the manager's answer is kept when it comes, and the next page has it at once. Its
/// custom formats are asked apart and kept the same way.
#[tokio::test]
async fn a_manager_slower_than_the_limit_is_read_when_its_answer_comes() {
    let Some(t) = TestDb::new("naming_late").await else {
        return;
    };
    use std::time::Duration;
    let late = Some(Duration::from_secs(4));
    let app = routes::router(with_radarr(&t.pool, late, late).0);
    let (first, took) = naming_page(&app).await;
    assert!(
        took >= Duration::from_millis(2500) && took < Duration::from_millis(3900),
        "{took:?}"
    );
    assert_eq!(first["conventions"][0]["preset"], "detailed", "{first}");
    assert!(!offers(&first, "from-radarr"), "{first}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (second, took) = naming_page(&app).await;
    assert!(
        took < Duration::from_secs(1),
        "kept, not asked again: {took:?}"
    );
    assert_eq!(
        second["conventions"][0]["preset"], "from-radarr",
        "{second}"
    );
    assert_eq!(second["conventions"][0]["template"], RADARR_FOLDER);
    assert!(offers(&second, "from-radarr"), "{second}");

    seed_library(&t.pool, 3, 0, 0, 0).await;
    let formats = json!({"kind": "movieFile", "template": "{Title} {[Custom Formats]}"});
    let (v, took) = preview(&app, formats.clone()).await;
    assert!(took < Duration::from_millis(3900), "{took:?}");
    assert_eq!(v["formats"]["read"], false, "{v}");
    assert_eq!(v["items"][0]["result"], "Movie 1", "{v}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (v, took) = preview(&app, formats).await;
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(v["formats"]["read"], true, "{v}");
    assert_eq!(v["items"][0]["result"], "Movie 1 [IMAX Enhanced]", "{v}");
    t.drop_db().await;
}

/// A manager's naming comes with what it makes of a colon in a title (#778): the conventions taken
/// from it write a colon its way, its preset says so, and its preset stays a convention's only
/// with that rule.
#[tokio::test]
async fn a_manager_s_colon_rule_comes_with_its_naming() {
    let Some(t) = TestDb::new("naming_colon").await else {
        return;
    };
    use std::time::Duration;
    let said = include_str!("fixtures/radarr_naming.json").replace("\"smart\"", "\"delete\"");
    assert!(
        said.contains("\"colonReplacementFormat\": \"delete\""),
        "{said}"
    );
    let state = with_radarr_saying(&t.pool, &said, Some(Duration::ZERO), Some(Duration::ZERO)).0;
    let app = routes::router(state);
    let (page, _) = naming_page(&app).await;
    // Radarr's two kinds are named its way, colons too; the shows' side has no manager.
    for kind in 0..2 {
        assert_eq!(page["conventions"][kind]["preset"], "from-radarr", "{page}");
        assert_eq!(page["conventions"][kind]["colon"], "delete", "{page}");
    }
    assert_eq!(page["conventions"][2]["colon"], "smart", "{page}");
    let preset = |id: &str| {
        page["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id}: {page}"))
    };
    let radarr = preset("from-radarr");
    assert_eq!(
        (radarr["colon"].clone(), radarr["colonUnmatched"].clone()),
        (json!("delete"), json!(false))
    );
    // One of Singularr's presets names no rule.
    assert!(preset("detailed").get("colon").is_none());

    // A preview that names no rule is written Radarr's way while nothing is saved.
    sqlx::query(
        "INSERT INTO libraries (id, name) VALUES ('test-movies', 'Movies') ON CONFLICT DO NOTHING",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let second: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, imdb_id, title, sort_title, year)
         VALUES ('movie:tmdb:954', 'movie', 954, 'tt0117060', 'Mission: Impossible', 'mission impossible', 1996)
         RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let name =
        "Mission - Impossible (1996) {imdb-tt0117060} [Bluray-1080p][EAC3 5.1][x264]-GRP.mkv";
    let held = serde_json::to_value(singularr_core::naming::parse_library_name(name).to_release())
        .unwrap();
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id, relative_path,
                             release_name, name_source, parsed, held)
         VALUES ($1, 'test-movies', 'radarr', 2, 2, $2, $2, 'file', $3, $3)",
    )
    .bind(second)
    .bind(name)
    .bind(&held)
    .execute(&t.pool)
    .await
    .unwrap();
    let (v, _) = preview(
        &app,
        json!({"kind": "movieFile", "template": "{Title} ({Year})", "titles": ["movie-954"]}),
    )
    .await;
    assert_eq!(v["items"][0]["result"], "Mission Impossible (1996)", "{v}");
    assert_eq!(v["colon"], "delete", "{v}");

    // Radarr's preset with another rule is the person's own convention; with Radarr's rule, or
    // with none named, it stays Radarr's.
    for (colon, kept, saved_colon) in [
        (Some("smart"), Value::Null, "smart"),
        (Some("delete"), json!("from-radarr"), "delete"),
        (None, json!("from-radarr"), "delete"),
    ] {
        let mut body = json!({"template": RADARR_FOLDER, "preset": "from-radarr"});
        if let Some(colon) = colon {
            body["colon"] = json!(colon);
        }
        let (status, saved, _) = call(
            &app,
            "PUT",
            "/api/v1/naming/movieFolder",
            &[OWNER_HEADER],
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(
            (saved["preset"].clone(), saved["colon"].clone()),
            (kept, json!(saved_colon)),
            "{colon:?}"
        );
    }
    // The side's other kind was saved with the first save, as Radarr names it.
    let (page, _) = naming_page(&app).await;
    assert_eq!(
        (
            page["conventions"][1]["preset"].clone(),
            page["conventions"][1]["colon"].clone()
        ),
        (json!("from-radarr"), json!("delete")),
        "{page}"
    );
    t.drop_db().await;
}

/// A manager that says how it names files but not which custom formats it names: the page has
/// its naming at once; a preview of a template with custom formats waits the limit once, names
/// the files without them and says whose could not be read.
#[tokio::test]
async fn the_naming_is_kept_when_only_the_custom_formats_do_not_come() {
    let Some(t) = TestDb::new("naming_formats_silent").await else {
        return;
    };
    use std::time::Duration;
    let app = routes::router(with_radarr(&t.pool, Some(Duration::ZERO), None).0);
    let (page, took) = naming_page(&app).await;
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert_eq!(page["conventions"][0]["preset"], "from-radarr", "{page}");
    assert_eq!(page["conventions"][0]["template"], RADARR_FOLDER);
    seed_library(&t.pool, 3, 0, 0, 0).await;
    let (v, took) = preview(
        &app,
        json!({"kind": "movieFile", "template": "{Title} {[Custom Formats]}"}),
    )
    .await;
    assert!(
        took >= Duration::from_millis(2500) && took < Duration::from_millis(4500),
        "{took:?}"
    );
    assert_eq!(v["formats"]["read"], false, "{v}");
    assert_eq!(v["formats"]["unread"][0]["id"], "radarr", "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 3, "{v}");
    assert_eq!(v["items"][0]["result"], "Movie 1", "{v}");
    t.drop_db().await;
}

/// A save asks the managers afresh rather than taking what is kept: one that answers late is
/// waited for, and the kinds the saved model named not are saved as it names them.
#[tokio::test]
async fn a_save_waits_for_the_manager_it_needs() {
    let Some(t) = TestDb::new("naming_save_late").await else {
        return;
    };
    use std::time::Duration;
    let app =
        routes::router(with_radarr(&t.pool, Some(Duration::from_secs(4)), Some(Duration::ZERO)).0);
    // The page gave up on Radarr after the limit; its answer comes a second later.
    let (page, _) = naming_page(&app).await;
    assert_eq!(page["conventions"][0]["preset"], "detailed", "{page}");
    let plex = "{Title} ({Year}) {edition-{Edition}}";
    let (status, saved, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &[OWNER_HEADER],
        Some(json!({"template": plex, "preset": "plex"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (page, _) = naming_page(&app).await;
    assert_eq!(page["conventions"][1]["template"], plex, "{page}");
    assert_eq!(page["conventions"][0]["preset"], "from-radarr", "{page}");
    assert_eq!(page["conventions"][0]["template"], RADARR_FOLDER, "{page}");
    t.drop_db().await;
}

/// A save that needs a manager which does not answer is refused with 503, naming the manager, and
/// nothing is saved.
#[tokio::test]
async fn a_save_is_refused_while_a_manager_it_needs_does_not_answer() {
    let Some(t) = TestDb::new("naming_save_silent").await else {
        return;
    };
    use std::time::Duration;
    let app = routes::router(with_radarr(&t.pool, None, None).0);
    let at = std::time::Instant::now();
    let (status, problem, _) = call(
        &app,
        "PUT",
        "/api/v1/naming/movieFile",
        &[OWNER_HEADER],
        Some(json!({"template": "{Title} ({Year})"})),
    )
    .await;
    let took = at.elapsed();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{problem}");
    assert_eq!(problem["code"], "singularr.manager_unanswered", "{problem}");
    assert_eq!(problem["managers"][0]["id"], "radarr", "{problem}");
    assert!(took < Duration::from_millis(4500), "{took:?}");
    let (page, _) = naming_page(&app).await;
    assert!(page["version"].is_null(), "nothing was saved: {page}");
    t.drop_db().await;
}

/// A template that names custom formats while the manager does not answer at all: an empty library
/// does not wait for it; a library's preview waits the short limit once and says whose formats
/// could not be read; within the next seconds it answers at once with the same word; Retry
/// (`fresh`) asks again; a template without custom formats and the naming page ask nothing of it
/// they do not need.
#[tokio::test]
async fn a_manager_that_does_not_answer_holds_the_preview_only_briefly() {
    let Some(t) = TestDb::new("naming_no_answer").await else {
        return;
    };
    use std::time::Duration;
    let app = routes::router(with_radarr(&t.pool, None, None).0);
    let formats = json!({"kind": "movieFile", "template": "{Title} ({Year}) {[Custom Formats]}"});

    let (empty, took) = preview(&app, formats.clone()).await;
    assert_eq!(empty["source"], "samples", "{empty}");
    assert!(
        took < Duration::from_secs(1),
        "no wait for an empty library: {took:?}"
    );

    seed_library(&t.pool, 3, 0, 0, 0).await;
    let (v, took) = preview(&app, formats.clone()).await;
    assert!(
        took >= Duration::from_millis(1500) && took < Duration::from_millis(4500),
        "{took:?}"
    );
    assert_eq!(v["source"], "library", "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 3, "{v}");
    assert_eq!(v["formats"]["read"], false, "{v}");
    let unread = v["formats"]["unread"].as_array().unwrap();
    assert_eq!(unread.len(), 1, "{v}");
    assert_eq!(unread[0]["id"], "radarr");
    assert!(
        unread[0]["name"].as_str().is_some_and(|n| !n.is_empty()),
        "{v}"
    );

    let (again, kept) = preview(&app, formats.clone()).await;
    assert!(
        kept < Duration::from_secs(1),
        "kept, not asked again: {kept:?}"
    );
    assert_eq!(again["formats"], v["formats"]);
    let mut retry = formats.clone();
    retry["fresh"] = json!(true);
    let (retried, asked) = preview(&app, retry).await;
    assert!(
        asked >= Duration::from_millis(2500),
        "Retry asks again: {asked:?}"
    );
    assert_eq!(retried["formats"]["read"], false, "{retried}");
    report(&format!(
        "a manager that does not answer: first {} ms, again {} ms, Retry {} ms",
        took.as_millis(),
        kept.as_millis(),
        asked.as_millis()
    ));

    let (plain, took) = preview(
        &app,
        json!({"kind": "movieFile", "template": "{Title} ({Year})"}),
    )
    .await;
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert!(plain["formats"].is_null(), "{plain}");
    // The page asks how it names files, a question of its own: the limit once, then at once.
    let (page, took) = naming_page(&app).await;
    assert!(
        took >= Duration::from_millis(2500) && took < Duration::from_millis(4500),
        "{took:?}"
    );
    assert_eq!(page["conventions"][0]["preset"], "detailed", "{page}");
    assert!(!offers(&page, "from-radarr"), "{page}");
    let (_, took) = naming_page(&app).await;
    assert!(took < Duration::from_secs(1), "{took:?}");
    t.drop_db().await;
}

/// At most six previews run at once: a seventh that finds no turn within its wait is refused with
/// 429 `singularr.busy`, and the six answer.
#[tokio::test]
async fn previews_beyond_those_that_may_run_at_once_are_refused() {
    let Some(t) = TestDb::new("naming_busy").await else {
        return;
    };
    let app = routes::router(with_radarr(&t.pool, None, None).0);
    seed_library(&t.pool, 3, 0, 0, 0).await;
    // Each asks the silent manager afresh and holds its turn for the limit.
    let held =
        json!({"kind": "movieFile", "template": "{Title} {[Custom Formats]}", "fresh": true});
    let answers =
        futures::future::join_all((0..7).map(|_| preview_answer(&app, held.clone()))).await;
    let refused: Vec<&Value> = answers
        .iter()
        .filter(|(status, _, _)| *status == StatusCode::TOO_MANY_REQUESTS)
        .map(|(_, v, _)| v)
        .collect();
    assert_eq!(refused.len(), 1, "{answers:?}");
    assert_eq!(refused[0]["code"], "singularr.busy");
    assert_eq!(
        answers
            .iter()
            .filter(|(status, _, _)| *status == StatusCode::OK)
            .count(),
        6
    );
    t.drop_db().await;
}

/// A manager that answers in 4 s, a second over the limit, every time. Six previews at once, half
/// of them Retries, ask it once and give up at the limit. Typing then ends with its custom formats
/// shown: the next preview has the answer that came a second later. A Retry ends with them shown
/// too: right after, it takes the answer that came after the failure without asking again; once
/// `ASK_EVERY` has passed, it asks again, that ask runs late as well, and the last answer is used.
#[tokio::test]
async fn a_manager_a_second_over_the_limit_is_read_and_asked_once_for_a_burst() {
    let Some(t) = TestDb::new("naming_slow_formats").await else {
        return;
    };
    use std::time::Duration;
    let late = Some(Duration::from_secs(4));
    let (state, radarr) = with_radarr(&t.pool, late, late);
    let app = routes::router(state);
    seed_library(&t.pool, 3, 0, 0, 0).await;
    let typed = json!({"kind": "movieFile", "template": "{Title} {[Custom Formats]}"});
    let mut retry = typed.clone();
    retry["fresh"] = json!(true);
    let shown = |v: &Value| v["items"][0]["result"] == "Movie 1 [IMAX Enhanced]";

    let burst = futures::future::join_all((0..6).map(|i| {
        preview(
            &app,
            if i % 2 == 0 {
                typed.clone()
            } else {
                retry.clone()
            },
        )
    }))
    .await;
    for (v, took) in &burst {
        assert_eq!(v["formats"]["read"], false, "nothing came yet: {v}");
        assert!(*took < Duration::from_millis(4500), "{took:?}");
    }
    assert_eq!(radarr.asked("/customformat"), 1, "one ask for the burst");

    // The answer comes a second after the limit; the next preview has it at once.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (v, took) = preview(&app, typed.clone()).await;
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(v["formats"]["read"], true, "{v}");
    assert!(shown(&v), "{v}");
    // A Retry right after: asked a moment ago, it takes the answer that came after the failure.
    let (v, took) = preview(&app, retry.clone()).await;
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert!(shown(&v), "{v}");
    assert_eq!(radarr.asked("/customformat"), 1, "no ask within ASK_EVERY");

    // A Retry once ASK_EVERY has passed asks again; that ask runs late, and the last answer is used.
    tokio::time::sleep(Duration::from_secs(7)).await;
    let (v, took) = preview(&app, retry).await;
    assert!(
        took >= Duration::from_millis(2500),
        "it asked again: {took:?}"
    );
    assert_eq!(v["formats"]["read"], true, "{v}");
    assert!(shown(&v), "{v}");
    assert_eq!(radarr.asked("/customformat"), 2, "one ask more");
    report(&format!(
        "a manager a second over the limit: a burst of six asked it once; a Retry after ASK_EVERY {} ms, with its formats",
        took.as_millis()
    ));
    t.drop_db().await;
}

/// A library with no file of a kind previews the product's sample titles and says so; an unknown
/// token is named all the same.
#[tokio::test]
async fn an_empty_library_previews_the_sample_titles() {
    let Some(t) = TestDb::new("naming_samples").await else {
        return;
    };
    use singularr_core::convention::PRESETS;
    use singularr_core::profile::NameKind;
    let app = routes::router(app_state(&t.pool, Journal::new(), &[]));
    for kind in NameKind::ALL {
        let (v, _) = preview(
            &app,
            json!({"kind": kind.key(), "template": PRESETS[0].template(kind)}),
        )
        .await;
        assert_eq!(v["source"], "samples", "{v}");
        assert_eq!(v["mismatches"]["total"], 0, "{v}");
        let items = v["items"].as_array().unwrap();
        assert!(!items.is_empty(), "{v}");
        for i in items {
            assert!(i["current"].is_null() && i["matches"].is_null(), "{v}");
            assert!(i["result"].as_str().is_some_and(|r| !r.is_empty()), "{v}");
        }
    }
    let (v, _) = preview(
        &app,
        json!({"kind": "movieFile", "template": "{Title} ({Year})"}),
    )
    .await;
    assert_eq!(
        v["items"][1]["result"], "The Movie Title - Part Two (2014) {edition-Director's Cut}",
        "the edition marked as the media server reads it: {v}"
    );
    let (v, _) = preview(
        &app,
        json!({"kind": "episodeFile", "template": "{Titel} S{Season:00}E{Episode:00}"}),
    )
    .await;
    assert_eq!(v["unknown"], json!(["Titel"]));
    assert_eq!(v["source"], "samples");
    t.drop_db().await;
}
