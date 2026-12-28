//! The Native search route and the automatic decision on recorded indexer answers: the same
//! candidates and verdicts for both, the edition with the search, a title the library's media
//! server section holds without a read file, the file it holds and the title's tags, and a
//! library changed before or during the search.
use super::{
    Journal, Method, Recorded, StatusCode, TestDb, call, fixture, outbound_through, routes,
    state_on, state_over, test_allowlist,
};
use serde_json::{Value, json};
use singularr::acquire::{
    inbox,
    native::{self, Judge},
};
use singularr::core::outbound::{OutRequest, OutResponse, Outbound, Transport};
use singularr::policy::{ActivePolicy, BUILTIN, PolicySource};
use singularr_core::decision::{Holding, Profile, Wanted};
use singularr_core::edition::EditionList;
use singularr_sdk::indexers::IndexerOffer;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];
const GB: u64 = 1 << 30;

pub(super) async fn history(pool: &PgPool, reference: &Value, trigger: &str) -> Value {
    assert_eq!(reference["version"], 1, "{reference}");
    assert_eq!(reference["trigger"], trigger);
    assert!(reference["id"].is_string(), "{reference}");
    let replay =
        singularr::acquire::explanation::replay(pool, reference["id"].as_str().unwrap(), None)
            .await
            .unwrap();
    let answer = serde_json::to_value(replay).unwrap();
    assert_eq!(answer["unavailable"], Value::Null, "{answer}");
    assert_eq!(answer["trigger"], trigger);
    answer["historical"].clone()
}

async fn source(pool: &PgPool, name: &str, endpoint: &str, priority: u8) -> String {
    sqlx::query_scalar(
        "INSERT INTO native_indexers(name,protocol,endpoint,preferences) VALUES($1,'torznab',$2,$3) RETURNING id::text",
    )
    .bind(name)
    .bind(endpoint)
    .bind(json!({ "priority": priority }))
    .fetch_one(pool)
    .await
    .unwrap()
}

/// One release as a source answered it, kept as collected evidence.
async fn recorded(pool: &PgPool, source: &str, key: &str, name: &str, tmdb: Option<i64>) {
    let offer = IndexerOffer {
        item_key: key.into(),
        published: None,
        attributes: Default::default(),
        name: name.into(),
        size: Some(10 * GB),
        tmdb,
        tvdb: None,
        imdb: None,
        flags: None,
        link: None,
    };
    sqlx::query(
        "INSERT INTO release_observations(source_id,item_key,title_key,tmdb,evidence) VALUES($1::uuid,$2,'night harbor',$3,$4)",
    )
    .bind(source)
    .bind(key)
    .bind(tmdb)
    .bind(serde_json::to_value(&offer).unwrap())
    .execute(pool)
    .await
    .unwrap();
}

fn library(plex: bool) -> Value {
    let mut d = json!({"kind":"movie","choices":{"displayName":"Native films","mode":"native",
        "manager":null,"profile":"movies-hd","visible":true},"destinations":[]});
    if plex {
        d["plexSource"] = json!({"source":"plex-a","machine":"m1","section":"1","kind":"movie"});
    }
    d
}

fn named<'a>(answer: &'a Value, name: &str) -> Vec<&'a Value> {
    answer["results"]["offers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["name"] == name)
        .collect()
}

#[tokio::test]
async fn the_interactive_list_and_the_automatic_choice_read_the_same_candidates() {
    let Some(db) = TestDb::new("native_decision").await else {
        return;
    };
    let pool = &db.pool;
    sqlx::raw_sql(
        "INSERT INTO titles(ext_key,kind,title,sort_title,tmdb_id,year)
           VALUES ('movie:tmdb:4242','movie','Night Harbor','Night Harbor',4242,2019);
         INSERT INTO engine_state(engine,kind) VALUES ('plex-a','plex');
         INSERT INTO libraries(id,name,kind,integration,section_key,machine_id)
           VALUES ('s1','Cinema','movie','plex-a','1','m1');
         INSERT INTO title_server(server,rating_key,library_id,title_id)
           SELECT 'plex-a','1','s1',id FROM titles WHERE ext_key='movie:tmdb:4242';",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES('films','films',$1),('linked','linked',$2)",
    )
    .bind(library(false))
    .bind(library(true))
    .execute(pool)
    .await
    .unwrap();
    let a = source(pool, "Fixture A", "https://a.example/api", 30).await;
    let b = source(pool, "Fixture B", "https://b.example/api", 10).await;
    let plain = "Night.Harbor.2019.1080p.BluRay.x265-GRP";
    let cut = "Night.Harbor.2019.Directors.Cut.1080p.BluRay.x265-GRP";
    recorded(pool, &a, "a1", plain, Some(4242)).await;
    recorded(pool, &b, "b1", plain, Some(4242)).await;
    recorded(
        pool,
        &a,
        "a2",
        "Night.Harbor.2019.1080p.WEB-DL.x265-GRP",
        Some(4242),
    )
    .await;
    recorded(
        pool,
        &a,
        "a3",
        "Night.Harbor.2010.1080p.BluRay.x265-GRP",
        None,
    )
    .await;
    recorded(pool, &a, "a4", cut, Some(4242)).await;
    let app = routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));
    let path = |library: &str, revision: i64, more: &str| {
        format!(
            "/api/v1/titles/movie-4242/native-releases?library={library}&revision={revision}{more}"
        )
    };

    // The interactive answer: every offer judged, the duplicate taken from the preferred source.
    let (status, _, answer) = call(&app, "GET", &path("films", 1, ""), OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let offers = answer["results"]["offers"].as_array().unwrap();
    assert_eq!(offers.len(), 5, "{answer}");
    assert_eq!(answer["current"]["state"], "none");
    let decision = &answer["decision"];
    let reference = &answer["explanation"];
    let before = history(pool, reference, "interactive").await;
    assert_eq!(before["decision"], *decision);
    assert_eq!(before["minimumGain"], 50);
    assert_eq!(before["minimumScore"], -1000);
    for (i, offer) in offers.iter().enumerate() {
        for field in [
            "score", "parts", "reasons", "outcome", "accepted", "source", "identity",
        ] {
            assert_eq!(before["offers"][i][field], offer[field], "{field}");
        }
    }
    let id = reference["id"].as_str().unwrap();
    let uri = format!("/api/v1/acquire/decisions/{id}/replay");
    let proposed = BUILTIN.replacen("min_score = -1000", "min_score = 100000", 1);
    let (status, _, comparison) = call(
        &app,
        "POST",
        &uri,
        OWNER,
        Some(&json!({"proposedPolicy":proposed}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{comparison}");
    assert_eq!(comparison["historical"], before);
    assert_eq!(comparison["excludedByClient"], 0);
    let sources = comparison["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    assert!(
        sources
            .iter()
            .all(|s| s["status"] == "Answered" && s.get("connector").is_none())
    );
    assert_eq!(comparison["preview"]["minimumScore"], 100000);
    assert_eq!(comparison["preview"]["decision"]["action"], "hold");
    assert_ne!(comparison["preview"]["policyHash"], before["policyHash"]);
    assert_eq!(
        comparison["preview"]["offers"][0]["score"],
        before["offers"][0]["score"]
    );
    let raw: String = sqlx::query_scalar("SELECT evidence FROM native_decisions WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
    for excluded in [
        "item_key",
        "https://",
        "release_observations",
        "\"a1\"",
        "\"b1\"",
    ] {
        assert!(!raw.contains(excluded), "{excluded}");
    }
    sqlx::query("UPDATE native_decisions SET evidence='{}' WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    let (_, _, tampered) = call(&app, "POST", &uri, OWNER, Some("{}")).await;
    assert_eq!(tampered["unavailable"], "changedEvidence");
    assert!(tampered["historical"].is_null());
    sqlx::query("UPDATE native_decisions SET evidence=$2 WHERE id=$1")
        .bind(id)
        .bind(&raw)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(decision["action"], "take", "{decision}");
    assert_eq!(decision["reason"]["code"], "no_file");
    let taken = &offers[decision["offer"].as_u64().unwrap() as usize];
    assert_eq!(
        (taken["name"].as_str(), taken["source"].as_str()),
        (Some(plain), Some("Fixture B"))
    );
    assert!(named(&answer, plain).iter().all(|o| o["accepted"] == true));
    let other_year = named(&answer, "Night.Harbor.2010.1080p.BluRay.x265-GRP")[0];
    assert_eq!(other_year["accepted"], false);
    assert_eq!(other_year["score"], Value::Null);
    assert_eq!(other_year["reasons"][0]["code"], "other_year");
    assert_eq!(other_year["reasons"][0]["kind"], "identity");
    assert_eq!(taken["matchedBy"], "id");
    assert!(
        taken["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["label"] == "HEVC" && p["counted"] == true),
        "{taken}"
    );

    // The same candidates through the same functions, as the automatic search calls them.
    let active = ActivePolicy::builtin();
    let lane = active.policy.lane("movies-hd").unwrap();
    let wanted = Wanted {
        title: "Night Harbor".into(),
        year: Some(2019),
        tmdb: Some(4242),
        ..Wanted::default()
    };
    let judge = Judge {
        wanted: &wanted,
        policy: &active.policy,
        policy_hash: &active.hash,
        lane,
        editions: EditionList::shipped(),
        holding: &Holding::Nothing,
    };
    let results = inbox::scored(pool, &judge).await.unwrap();
    let profile = Profile {
        lane,
        policy: &active.hash,
    };
    let decided = native::decide(&results, Some(profile), &Holding::Nothing, 1, 1);
    assert_eq!(serde_json::to_value(&decided).unwrap(), answer["decision"]);
    assert_eq!(
        serde_json::to_value(results.view()).unwrap()["offers"],
        answer["results"]["offers"]
    );

    // The edition travels with the search: only the cut asked for is taken.
    let (status, _, answer) = call(
        &app,
        "GET",
        &path("films", 1, "&edition=Director%27s%20Cut"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["edition"], "Director's Cut");
    let cut_history = history(pool, &answer["explanation"], "interactive").await;
    assert_eq!(cut_history["decision"], answer["decision"]);
    assert!(
        cut_history["offers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["reasons"][0]["code"] == "other_edition")
    );
    let offers = answer["results"]["offers"].as_array().unwrap();
    let taken = &offers[answer["decision"]["offer"].as_u64().unwrap() as usize];
    assert_eq!(taken["name"], cut);
    assert_eq!(taken["edition"], "Director's Cut");
    assert!(taken["editionEvidence"].is_string(), "{taken}");
    for o in named(&answer, plain) {
        assert_eq!(o["reasons"][0]["code"], "other_edition", "{o}");
    }

    // A title the library's media server section holds, with no file read: nothing is taken.
    let (status, _, answer) = call(&app, "GET", &path("linked", 1, ""), OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["current"]["state"], "unread");
    assert_eq!(answer["decision"]["action"], "hold");
    assert_eq!(answer["decision"]["reason"]["code"], "current_unknown");
    assert_eq!(
        history(pool, &answer["explanation"], "interactive").await["holding"],
        "unread"
    );
    assert_eq!(answer["decision"]["offer"], Value::Null);

    // A changed library revision: the search is refused before anything is chosen.
    let (status, _, answer) = call(&app, "GET", &path("films", 2, ""), OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(answer["title"], "Library changed");
    sqlx::query("UPDATE defined_libraries SET revision=2 WHERE id='films'")
        .execute(pool)
        .await
        .unwrap();
    let (status, _, answer) = call(&app, "GET", &path("films", 1, ""), OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(answer["title"], "Library changed");
    assert_eq!(history(pool, reference, "interactive").await, before);
    sqlx::query("UPDATE native_decisions SET recorded_at=now()-interval '31 days' WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    let (status, _, missing) = call(&app, "POST", &uri, OWNER, Some("{}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(missing["unavailable"], "missingOrExpired");
    sqlx::query(
        "INSERT INTO native_decisions (id,evidence)
        SELECT lpad(i::text,64,'0'),'{}' FROM generate_series(1,260) i",
    )
    .execute(pool)
    .await
    .unwrap();
    let (_, _, after) = call(&app, "GET", &path("films", 2, ""), OWNER, None).await;
    assert!(after["explanation"]["id"].is_string(), "{after}");
    let size: i64 = sqlx::query_scalar("SELECT count(*) FROM native_decisions")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(size, 256);
    let (_, _, missing) = call(&app, "POST", &uri, OWNER, Some("{}")).await;
    assert_eq!(missing["unavailable"], "missingOrExpired");
    db.drop_db().await;
}

const HELD: &str = "Night.Harbor.2019.1080p.WEB-DL.x265-GRP";
const BETTER: &str = "Night.Harbor.2019.1080p.BluRay.x265-GRP";

/// A title the media server section of the library `linked` holds as one WEB-DL file.
async fn held_title(pool: &PgPool) {
    sqlx::raw_sql(
        "INSERT INTO titles(ext_key,kind,title,sort_title,tmdb_id,year)
           VALUES ('movie:tmdb:4242','movie','Night Harbor','Night Harbor',4242,2019);
         INSERT INTO engine_state(engine,kind) VALUES ('plex-a','plex');
         INSERT INTO libraries(id,name,kind,integration,section_key,machine_id)
           VALUES ('s1','Cinema','movie','plex-a','1','m1');
         INSERT INTO title_server(server,rating_key,library_id,title_id)
           SELECT 'plex-a','1','s1',id FROM titles WHERE ext_key='movie:tmdb:4242';
         INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
                            release_name,name_source,size_bytes,parsed,held)
           SELECT id,'s1','plex-a',1,1,'Night Harbor (2019)/Night.Harbor.2019.1080p.WEB-DL.x265-GRP.mkv',
                  'Night.Harbor.2019.1080p.WEB-DL.x265-GRP','scene',8589934592,'{}','{}'
           FROM titles WHERE ext_key='movie:tmdb:4242';",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES('linked','linked',$1)",
    )
    .bind(library(true))
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_held_file_and_the_title_s_tags_decide_the_native_choice() {
    let Some(db) = TestDb::new("native_holding").await else {
        return;
    };
    let pool = &db.pool;
    held_title(pool).await;
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
         VALUES ('linked','movie',4242,true,'fixture')",
    )
    .execute(pool)
    .await
    .unwrap();
    let managers: i64 = sqlx::query_scalar("SELECT count(*) FROM title_engines")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(managers, 0);
    let a = source(pool, "Fixture A", "https://a.example/api", 10).await;
    recorded(pool, &a, "a1", BETTER, Some(4242)).await;
    let state = state_on(pool, Journal::new(), &[], Recorded::new());
    let kept = format!(
        "{BUILTIN}\n[[protections]]\nid = \"keep\"\nlabel = \"a title tagged keep is left as it is\"\nwhy = \"Kept as it was imported.\"\ntags = [\"keep\"]\n"
    );
    state
        .policy
        .replace(ActivePolicy::from_text(&kept, PolicySource::Builtin).unwrap());
    let app = routes::router(state);
    let path = "/api/v1/titles/movie-4242/native-releases?library=linked&revision=1";

    // The file of the library's media server section is read and compared with.
    let (status, _, answer) = call(&app, "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let current = &answer["current"];
    assert_eq!(current["state"], "files", "{answer}");
    assert_eq!(current["files"][0]["name"], format!("{HELD}.mkv"));
    assert_eq!(current["files"][0]["quality"], "WEBDL-1080p");
    assert_eq!(current["files"][0]["score"], 100);
    assert_eq!(answer["decision"]["action"], "take", "{answer}");
    assert_eq!(answer["decision"]["reason"]["code"], "better_quality");

    let held_ref = answer["explanation"].clone();
    let historical = history(pool, &held_ref, "interactive").await;
    assert_eq!(historical["files"][0]["score"], 100);
    assert_eq!(historical["minimumGain"], 50);
    // The title's tag in its manager protects that file, as in the Connected decision.
    sqlx::query(
        "INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,tags)
         SELECT 'radarr',7,id,'s1','{keep}' FROM titles WHERE ext_key='movie:tmdb:4242'",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, _, answer) = call(&app, "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let offer = named(&answer, BETTER)[0];
    assert_eq!(offer["accepted"], false, "{offer}");
    assert_eq!(offer["reasons"][0]["code"], "protected", "{offer}");
    assert_eq!(answer["decision"]["action"], "hold");
    assert_eq!(answer["decision"]["reason"]["code"], "protected");
    let veto = history(pool, &answer["explanation"], "interactive").await;
    assert_eq!(veto["decision"]["reason"]["code"], "protected");
    assert_eq!(history(pool, &held_ref, "interactive").await, historical);
    db.drop_db().await;
}

/// A transport that answers from recorded answers and, before its first call to an address that
/// holds `part`, runs one statement: a library edited while a search runs.
struct Meddling {
    answers: Arc<Recorded>,
    pool: PgPool,
    part: &'static str,
    statement: &'static str,
    done: AtomicBool,
}

#[async_trait::async_trait]
impl Transport for Meddling {
    async fn send(&self, url: reqwest::Url, req: &OutRequest) -> Result<OutResponse, String> {
        if url.as_str().contains(self.part) && !self.done.swap(true, Ordering::SeqCst) {
            sqlx::query(self.statement)
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        Transport::send(self.answers.as_ref(), url, req).await
    }

    fn sleeps(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn a_library_edited_while_the_search_runs_is_not_decided_on() {
    let Some(db) = TestDb::new("native_reread").await else {
        return;
    };
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES('films','films',$1)",
    )
    .bind(library(false))
    .execute(pool)
    .await
    .unwrap();
    let answers = Recorded::new();
    answers.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/603?append_to_response=",
        200,
        &fixture("tmdb_movie_603.json"),
    );
    // The title is not in the catalog: the search reads it from the metadata provider after the
    // library was checked, and the library changes meanwhile.
    let out = outbound_through(Arc::new(Meddling {
        answers,
        pool: pool.clone(),
        part: "/movie/603",
        statement: "UPDATE defined_libraries SET revision=revision+1 WHERE id='films'",
        done: AtomicBool::new(false),
    }));
    let app = routes::router(state_over(
        pool,
        Journal::new(),
        &[("SINGULARR_TMDB_TOKEN", "test-token")],
        &out,
    ));
    let path = |revision: i64| {
        format!("/api/v1/titles/movie-603/native-releases?library=films&revision={revision}")
    };
    let (status, _, answer) = call(&app, "GET", &path(1), OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["title"], "Search settings changed");
    // At the library's revision now, nothing changes during the search.
    let (status, _, answer) = call(&app, "GET", &path(2), OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["decision"]["reason"]["code"], "no_releases");
    db.drop_db().await;
}

const PROWLARR: &str = "http://192.0.2.63:9696";

/// The answers of a Prowlarr with one movie indexer, which offers one release of the title.
fn prowlarr_answers(release: &str, automatic: bool) -> Arc<Recorded> {
    let answers = Recorded::new();
    let at = |path: &str| format!("{PROWLARR}{path}");
    let indexers = json!([{"id": 1, "name": "Fixture", "enable": true, "appProfileId": 7,
        "protocol": "torrent", "supportsSearch": true,
        "capabilities": {"movieSearchParams": ["q"], "tvSearchParams": []}}]);
    // Every search can see the offer, but only an automatic source can be chosen.
    let profiles =
        json!([{"id": 7, "enableInteractiveSearch": true, "enableAutomaticSearch": automatic}]);
    let offers = json!([{"indexerId": 1, "guid": "fixture-1", "title": release, "size": 10 * GB, "tmdbId": 4242}]);
    answers.answer(
        Method::Get,
        &at("/api/v1/indexer"),
        200,
        &indexers.to_string(),
    );
    answers.answer(
        Method::Get,
        &at("/api/v1/appprofile"),
        200,
        &profiles.to_string(),
    );
    answers.answer(Method::Get, &at("/api/v1/indexerstatus"), 200, "[]");
    answers.answer(Method::Get, &at("/api/v1/search"), 200, &offers.to_string());
    answers
}

#[tokio::test]
async fn a_file_imported_while_the_search_runs_holds_the_choice() {
    changed_holding("native_held_now", true).await;
}

#[tokio::test]
async fn interactive_only_offers_also_notice_a_file_imported_during_search() {
    changed_holding("native_manual_held_now", false).await;
}

async fn changed_holding(name: &str, automatic: bool) {
    let Some(db) = TestDb::new(name).await else {
        return;
    };
    let pool = &db.pool;
    held_title(pool).await;
    // While Prowlarr answers, a second file of the title arrives in the section.
    let mut allow = test_allowlist();
    allow
        .allow_integration("prowlarr", PROWLARR, singularr_connector_prowlarr::calls())
        .unwrap();
    let out = Outbound::with_transport(
        allow,
        Arc::new(Meddling {
            answers: prowlarr_answers(BETTER, automatic),
            pool: pool.clone(),
            part: "/api/v1/search",
            statement: "INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
                            relative_path,release_name,name_source,size_bytes,parsed,held)
                        SELECT id,'s1','plex-a',1,2,
                               'Night Harbor (2019)/Night.Harbor.2019.1080p.BluRay.x265-HELD.mkv',
                               'Night.Harbor.2019.1080p.BluRay.x265-HELD','scene',8589934592,'{}','{}'
                        FROM titles WHERE ext_key='movie:tmdb:4242'",
            done: AtomicBool::new(false),
        }),
    );
    let app = routes::router(state_over(
        pool,
        Journal::new(),
        &[
            ("PROWLARR_URL", PROWLARR),
            ("PROWLARR_API_KEY", "test-indexers"),
        ],
        &out,
    ));
    let path =
        "/api/v1/titles/movie-4242/native-releases?library=linked&revision=1&source=prowlarr";
    let (status, _, answer) = call(&app, "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // The release was judged against the file held when the search began, and beats it...
    let offer = named(&answer, BETTER)[0];
    assert_eq!(offer["outcome"]["code"], "better_quality", "{offer}");
    assert_eq!(answer["current"]["files"].as_array().unwrap().len(), 1);
    // ...but the files held now are others: the choice holds.
    assert_eq!(answer["decision"]["action"], "hold", "{answer}");
    assert_eq!(answer["decision"]["reason"]["code"], "current_changed");
    // Searched again, the release is judged against both files: no upgrade over the Blu-ray.
    let (status, _, answer) = call(&app, "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["current"]["files"].as_array().unwrap().len(), 2);
    assert_eq!(
        answer["decision"]["reason"]["code"],
        if automatic {
            "none_accepted"
        } else {
            "not_automatic"
        },
        "{answer}"
    );
    db.drop_db().await;
}

/// Materialize a real comparison for the restore rehearsal. Use a catalog title already
/// present in its snapshot so no metadata service or credentials are required.
pub(super) async fn seed_history(pool: &PgPool) -> (Value, Value) {
    let tmdb: i64 = sqlx::query_scalar(
        "SELECT tmdb_id FROM titles WHERE kind='movie' AND tmdb_id IS NOT NULL ORDER BY id LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('replay','replay',$1)",
    )
    .bind(library(false))
    .execute(pool)
    .await
    .unwrap();
    let app = routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));
    let (status, _, answer) = call(
        &app,
        "GET",
        &format!("/api/v1/titles/movie-{tmdb}/native-releases?library=replay&revision=1"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let reference = answer["explanation"].clone();
    let before = history(pool, &reference, "interactive").await;
    (reference, before)
}

#[tokio::test]
async fn the_history_cache_alone_is_discarded_on_rollback() {
    let Some(db) = TestDb::new("decision_rollback").await else {
        return;
    };
    sqlx::query("INSERT INTO native_decisions(id,evidence) VALUES(repeat('a',64),'{}')")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(concat!(
        include_str!("../../rollback/0130_library_file_changes.sql"),
        include_str!("../../rollback/0129_library_replacements.sql"),
        include_str!("../../rollback/0128_scheduled_search.sql"),
        include_str!("../../rollback/0127_request_watchlists.sql"),
        include_str!("../../rollback/0126_request_issues.sql"),
        include_str!("../../rollback/0125_request_availability.sql"),
        include_str!("../../rollback/0124_viewer_withdrawals.sql"),
        include_str!("../../rollback/0123_seerr_migration.sql"),
        include_str!("../../rollback/0122_request_updates.sql"),
        include_str!("../../rollback/0121_request_targets.sql"),
        include_str!("../../rollback/0120_request_approvals.sql"),
        include_str!("../../rollback/0119_monitoring_transfer.sql"),
        include_str!("../../rollback/0118_plex_enrollment.sql"),
        include_str!("../../rollback/0117_readable_episode_parts.sql"),
        include_str!("../../rollback/0116_episode_identity.sql"),
        include_str!("../../rollback/0115_section_evidence.sql"),
        include_str!("../../rollback/0114_native_decisions.sql")
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let dropped:bool=sqlx::query_scalar("SELECT to_regclass('native_decisions') IS NULL AND (SELECT max(version) FROM _sqlx_migrations)=113")
        .fetch_one(&db.pool).await.unwrap();
    assert!(dropped);
    singularr::core::db::MIGRATOR
        .run_to(114, &db.pool)
        .await
        .unwrap();
    let size: i64 = sqlx::query_scalar("SELECT count(*) FROM native_decisions")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(size, 0);
    db.drop_db().await;
}

#[test]
fn decision_offers_use_their_own_openapi_schema() {
    let doc: Value = serde_json::to_value(routes::openapi()).unwrap();
    let defs = &doc["components"]["schemas"];
    let reference = defs["DecisionAssessment"]["properties"]["offers"]["items"]["$ref"]
        .as_str()
        .unwrap();
    let fields = &doc.pointer(reference.strip_prefix('#').unwrap()).unwrap()["properties"];
    for key in [
        "automatic",
        "score",
        "parts",
        "reasons",
        "identity",
        "floor",
        "accepted",
    ] {
        assert!(fields.get(key).is_some(), "{key}");
    }
}
