//! An archived library and its way back: the titles only it held are set aside with everything
//! that hangs on them and come back under the same ids, a folder or a media server section that is
//! another library's by now refuses it, and the sidebar's order and what it shows are kept apart
//! from the libraries.

use super::native_monitoring::{Fx, OWNER, native, put_ok, setup, title_id};
use super::{Area, Grant, StatusCode, call, granted};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Everything that hangs on a title, and what points at one, as it stands.
async fn standing(pool: &PgPool) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'titles', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.id) FROM titles x),
            'tags', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.title_id, x.tag) FROM title_tags x),
            'releases', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.title_id, x.file) FROM file_releases x),
            'seasons', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.id) FROM seasons x),
            'episodes', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.id) FROM episodes x),
            'editions', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.title_id, x.key) FROM title_editions x),
            'reads', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.title_id) FROM title_reads x),
            'days', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.title_id, x.what, x.season, x.episode) FROM title_days x),
            'copies', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.id) FROM copies x),
            'plays', (SELECT jsonb_agg(jsonb_build_array(x.id, x.title_id) ORDER BY x.id) FROM plays x),
            'requests', (SELECT jsonb_agg(jsonb_build_array(x.id, x.title_id) ORDER BY x.id) FROM requests x),
            'runs', (SELECT jsonb_agg(jsonb_build_array(x.id, x.title_id) ORDER BY x.id) FROM processing_runs x),
            'choices', (SELECT jsonb_agg(to_jsonb(x) ORDER BY x.tmdb_id, x.season, x.episode) FROM native_monitoring x))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn effect(fx: &Fx) -> Value {
    let path = "/api/v1/libraries/films/archive";
    let (status, _, body) = call(&fx.app, "GET", path, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn archive(fx: &Fx, id: &str, revision: i64) {
    let path = format!("/api/v1/libraries/{id}?revision={revision}");
    let (status, _, body) = call(&fx.app, "DELETE", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

async fn restore(fx: &Fx, headers: &[(&str, &str)], body: Value) -> (StatusCode, Value) {
    let path = "/api/v1/libraries/films/restore";
    let (status, _, out) = call(&fx.app, "POST", path, headers, Some(&body.to_string())).await;
    (status, out)
}

async fn listed(fx: &Fx) -> Value {
    let (status, _, body) = call(&fx.app, "GET", "/api/v1/libraries", &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn an_archived_library_comes_back_with_everything_its_titles_had() {
    let Some(fx) = setup("library_shelf").await else {
        return;
    };
    let pool = &fx.t.pool;
    for (title, on) in [
        ("movie-604", true),
        ("movie-605", true),
        ("movie-606", false),
    ] {
        put_ok(
            &fx,
            title,
            json!({"library": "films", "changes": [{"monitored": true}]}),
        )
        .await;
        if !on {
            put_ok(
                &fx,
                title,
                json!({"library": "films", "changes": [{"monitored": false}]}),
            )
            .await;
        }
    }
    let first = title_id(pool, "movie", 605).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO libraries(id,name,kind,integration) VALUES ('films','Films','movie','singularr')
           ON CONFLICT DO NOTHING;
         INSERT INTO title_tags(title_id,tag,set_by) SELECT id,'keep','owner' FROM titles WHERE tmdb_id=605;
         INSERT INTO file_releases(title_id,file,scene_name) SELECT id,'a.mkv','Second.1999.1080p-GRP' FROM titles WHERE tmdb_id=605;
         INSERT INTO seasons(title_id,season_number) SELECT id,1 FROM titles WHERE tmdb_id=605;
         INSERT INTO episodes(title_id,season_number,episode_number) SELECT id,1,1 FROM titles WHERE tmdb_id=605;
         INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,release_name,name_source,parsed,held)
           SELECT id,'films','singularr',id,id,'a.mkv','Second.1999.1080p-GRP','scene_name','{\"n\": 1.50}','{}' FROM titles WHERE tmdb_id=605;
         INSERT INTO plays(server,kind,title,started_at,title_id) SELECT 'plex','movie','Second',now(),id FROM titles WHERE tmdb_id=605;
         INSERT INTO plays(server,kind,title,started_at) VALUES ('plex','movie','Someone else''s',now());
         INSERT INTO requests(site,seerr_id,kind,tmdb_id,is_4k,request_status,media_status,status,requested_by,requested_by_id,requested_at,seasons,title_id)
           SELECT 'plex',119,'movie',605,false,'completed','available','available','Viewer',7,now(),'{}',id FROM titles WHERE tmdb_id=605;
         INSERT INTO processing_runs(id,integration,job_id,flow,state,created_at,queue_path,raw,title_id)
           SELECT 'tdarr:r1','tdarr','r1','singularr-convert','staged',now(),'/queue/a.mkv','{}',id FROM titles WHERE tmdb_id=605;",
    )
    .execute(pool)
    .await
    .unwrap();
    let before = standing(pool).await;
    let told = effect(&fx).await;
    assert_eq!(
        (
            &told["titles"],
            &told["leaving"],
            &told["own"],
            &told["underWay"]
        ),
        (&json!(3), &json!(3), &json!(true), &json!(0)),
        "{told}"
    );
    let revision = told["revision"].as_i64().unwrap();

    archive(&fx, "films", revision).await;
    assert_eq!(title_id(pool, "movie", 605).await, None);
    let plays: Vec<Option<i64>> = sqlx::query_scalar("SELECT title_id FROM plays ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(plays, [None, None]);
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/api/v1/libraries/films/archive",
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let shelf = listed(&fx).await["archived"].clone();
    assert_eq!(
        (&shelf[0]["id"], &shelf[0]["titles"], &shelf[0]["kind"]),
        (&json!("films"), &json!(3), &json!("movie")),
        "{shelf}"
    );

    // A key that may not configure libraries brings none back and is told of none.
    let (key, _) = granted(
        &fx.st,
        "reads",
        vec![Grant::only(Area::Library, &[("singularr", &["scans"])])],
    )
    .await;
    let refused = restore(
        &fx,
        &[("authorization", &key)],
        json!({"revision": revision + 1}),
    )
    .await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    // An older view of it changes nothing.
    let stale = restore(&fx, &OWNER, json!({"revision": revision})).await;
    assert_eq!(stale.0, StatusCode::CONFLICT);

    let (status, back) = restore(&fx, &OWNER, json!({"revision": revision + 1})).await;
    assert_eq!(status, StatusCode::OK, "{back}");
    assert_eq!(back["titles"], 3);
    assert_eq!(back["library"]["archived"], false);
    assert_eq!(title_id(pool, "movie", 605).await, Some(first));
    assert_eq!(standing(pool).await, before);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM shelved_titles")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert!(listed(&fx).await.get("archived").is_none());
    let twice = restore(&fx, &OWNER, json!({"revision": revision + 2})).await;
    assert_eq!(twice.0, StatusCode::CONFLICT);
    fx.t.drop_db().await;
}

/// A title another library took on meanwhile stays under its new id, and what was the old one's
/// goes to it. A media server section that is another library's refuses the way back whole.
#[tokio::test]
async fn a_library_comes_back_beside_what_took_its_place() {
    let Some(fx) = setup("library_shelf_taken").await else {
        return;
    };
    let pool = &fx.t.pool;
    let on = |library: &str| json!({"library": library, "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-604", on("films")).await;
    put_ok(&fx, "movie-605", on("films")).await;
    sqlx::raw_sql(
        "INSERT INTO title_tags(title_id,tag,set_by) SELECT id,'keep','owner' FROM titles WHERE tmdb_id=605;
         INSERT INTO plays(server,kind,title,started_at,title_id) SELECT 'plex','movie','Second',now(),id FROM titles WHERE tmdb_id=605;",
    )
    .execute(pool)
    .await
    .unwrap();
    let was = title_id(pool, "movie", 605).await;
    let revision = effect(&fx).await["revision"].as_i64().unwrap();
    archive(&fx, "films", revision).await;
    let section: Option<String> = sqlx::query_scalar(
        "SELECT definition->'plexSource'->>'section' FROM defined_libraries WHERE id='films'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('second','second',$1)",
    )
    .bind(native("movie", "Second", "movies-hd", section.as_deref()))
    .execute(pool)
    .await
    .unwrap();
    put_ok(&fx, "movie-605", on("second")).await;
    let now = title_id(pool, "movie", 605).await;
    assert!(now.is_some() && now != was);

    let held = standing(pool).await;
    let ask = json!({"revision": revision + 1});
    let (status, body) = restore(&fx, &OWNER, ask.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .contains("media server section"),
        "{body}"
    );
    assert_eq!(standing(pool).await, held);

    sqlx::query("UPDATE defined_libraries SET definition = definition - 'plexSource', revision = revision + 1 WHERE id='second'")
        .execute(pool)
        .await
        .unwrap();
    let (status, body) = restore(&fx, &OWNER, ask).await;
    assert_eq!(
        (status, &body["titles"]),
        (StatusCode::OK, &json!(1)),
        "{body}"
    );
    assert!(title_id(pool, "movie", 604).await.is_some());
    assert_eq!(title_id(pool, "movie", 605).await, now);
    let (tags, plays): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM title_tags WHERE title_id=$1 AND tag='keep'),
                (SELECT count(*) FROM plays WHERE title_id=$1)",
    )
    .bind(now)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((tags, plays), (1, 1));
    fx.t.drop_db().await;
}

/// The order and what the sidebar shows are the same for every browser and change no library.
#[tokio::test]
async fn the_sidebar_keeps_its_order_and_what_it_shows() {
    let Some(fx) = setup("library_sidebar").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES ('extras','extras',$1)",
    )
    .bind(native("movie", "Extras", "movies-hd", None))
    .execute(pool)
    .await
    .unwrap();
    let names = |list: &Value| -> Vec<(String, bool)> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|l| {
                (
                    l["id"].as_str().unwrap().to_string(),
                    l["sidebarHidden"] == true,
                )
            })
            .collect()
    };
    let before = names(&listed(&fx).await["libraries"]);
    assert!(
        before.len() > 1 && before.iter().all(|(_, hidden)| !hidden),
        "{before:?}"
    );
    let revisions = "SELECT jsonb_object_agg(id, revision) FROM defined_libraries";
    let revised: Value = sqlx::query_scalar(revisions).fetch_one(pool).await.unwrap();

    let path = "/api/v1/libraries/sidebar";
    let mut wanted: Vec<(String, bool)> = before.iter().rev().cloned().collect();
    wanted[1].1 = true;
    let rows: Vec<Value> = wanted
        .iter()
        .map(|(id, h)| json!({"id": id, "hidden": h}))
        .collect();
    let body = json!({ "libraries": rows }).to_string();
    let (key, _) = granted(
        &fx.st,
        "reads",
        vec![Grant::only(Area::Library, &[("singularr", &["scans"])])],
    )
    .await;
    let refused = call(
        &fx.app,
        "PUT",
        path,
        &[("authorization", &key)],
        Some(&body),
    )
    .await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    let twice = json!({"libraries": [{"id": "films"}, {"id": "films"}]}).to_string();
    let (status, _, _) = call(&fx.app, "PUT", path, &OWNER, Some(&twice)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, out) = call(&fx.app, "PUT", path, &OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    assert_eq!(names(&listed(&fx).await["libraries"]), wanted);
    let (_, _, home) = call(&fx.app, "GET", "/api/v1/workspace", &OWNER, None).await;
    assert_eq!(names(&home["libraries"]), wanted, "{home}");
    assert_eq!(
        sqlx::query_scalar::<_, Value>(revisions)
            .fetch_one(pool)
            .await
            .unwrap(),
        revised
    );

    // A library's own form still says whether it shows.
    let (_, _, held) = call(&fx.app, "GET", "/api/v1/libraries/extras", &OWNER, None).await;
    for visible in [false, true] {
        let (_, _, now) = call(&fx.app, "GET", "/api/v1/libraries/extras", &OWNER, None).await;
        let mut definition = held["definition"].clone();
        definition["choices"]["visible"] = json!(visible);
        let change = json!({"revision": now["revision"], "definition": definition}).to_string();
        let (status, _, out) = call(
            &fx.app,
            "PATCH",
            "/api/v1/libraries/extras",
            &OWNER,
            Some(&change),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        let row = names(&listed(&fx).await["libraries"]);
        assert!(row.contains(&("extras".into(), !visible)), "{row:?}");
    }
    fx.t.drop_db().await;
}
