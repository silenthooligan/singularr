//! What holds a title Native monitoring names, and when that title arrives and leaves (the
//! security review of #188, with the owner's decision on B3): a title found by another id takes
//! the TMDB id its choice is kept by; a choice, on or off, holds its title while its library is
//! not archived; Remove from library takes a library's choices, and the title leaves only when
//! nothing else holds it; archiving a library releases its choices; a wanted title a media server
//! lists arrives with the new title push; a choice in an archived library and a choice of the
//! other kind hold nothing, through a media server's pass and a manager's. TMDB and Plex answer
//! from the fixtures.

use super::native_monitoring::{
    Fx, OWNER, TMDB, file, first, item, movie_answer, native, pass, put_ok, rows, setup, state_of,
    title_id, view,
};
use super::{
    ActivePolicy, Area, Assess, Assessor, Grant, Journal, Method, SINGULARR, StatusCode, bodies_of,
    call, catalog_sync, granted,
};
use serde_json::{Value, json};
use singularr::catalog::ingest::{EngineRef, TitleFacts};
use singularr::catalog::model::TitleKind;
use singularr::catalog::store::{self, TitleServerWrite};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// Remove from library: one library's choices for a title.
async fn remove_as(
    app: &axum::Router,
    headers: &[(&str, &str)],
    title: &str,
    library: &str,
) -> (StatusCode, Value) {
    let path = format!("/api/v1/titles/{title}/monitoring?library={library}");
    let (status, _, answer) = call(app, "DELETE", &path, headers, None).await;
    (status, answer)
}

/// The owner's Remove from library, which succeeds: the answer.
async fn remove_ok(fx: &Fx, title: &str, library: &str) -> Value {
    let (status, answer) = remove_as(&fx.app, &OWNER, title, library).await;
    assert_eq!(status, StatusCode::OK, "{title} {library}: {answer}");
    answer
}

/// How many events the journal holds.
async fn journaled(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM events")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A movie library `extras`, Native, over no section of the media server.
async fn extras(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition)
         VALUES ('extras', 'extras', $1)",
    )
    .bind(native("movie", "Extras", "movies-hd", None))
    .execute(pool)
    .await
    .unwrap();
}

/// B1. A show the catalog keyed by its TVDB id, with no TMDB id, is the one title monitoring finds
/// for it: the change gives it the TMDB id, so the choice holds it, and the media server's drop
/// leaves it in the catalog with what hangs on it.
#[tokio::test]
async fn a_title_found_by_another_id_takes_the_tmdb_id_and_its_choice_holds_it() {
    let Some(fx) = setup("monitoring_found_by_tvdb").await else {
        return;
    };
    let pool = &fx.t.pool;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tvdb_id, title, sort_title, year)
         VALUES ('show:tvdb:81189', 'show', 81189, 'Fixture Show', 'fixture show', 2008)
         RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    // The media server lists it by its TVDB id alone: there is no TMDB id to fill.
    let listed = pass(
        pool,
        &[TitleServerWrite {
            tmdb: None,
            ..item("81189", "show", "s2", 1, Some(81189))
        }],
    )
    .await;
    assert_eq!((listed.matched, listed.added.len()), (1, 0));
    let answer = put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"monitored": true}]}),
    )
    .await;
    assert_eq!(answer["titleId"].as_i64(), Some(id), "{answer}");
    let tmdb: Option<i64> = sqlx::query_scalar("SELECT tmdb_id FROM titles WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(tmdb, Some(1396));
    assert!(bodies_of(pool, "title_added").await.is_empty());
    // N2 of the re-review: the TMDB id it took is journaled in the same transaction.
    let updated = bodies_of(pool, "title_updated").await;
    assert_eq!(updated.len(), 1, "{updated:?}");
    assert_eq!(
        (
            updated[0]["title_id"].as_i64(),
            updated[0]["kind"].as_str(),
            updated[0]["tmdb_id"].as_i64(),
            updated[0]["source"].as_str()
        ),
        (Some(id), Some("show"), Some(1396), Some("monitoring")),
        "{updated:?}"
    );
    // Monitoring it again fills nothing and journals no update.
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"season": 1, "monitored": false}]}),
    )
    .await;
    assert_eq!(bodies_of(pool, "title_updated").await.len(), 1);
    let gone = pass(pool, &[]).await;
    let removed: Vec<i64> = gone.removed.iter().map(|t| t.id).collect();
    assert!(removed.is_empty(), "{removed:?}");
    assert_eq!(title_id(pool, "show", 1396).await, Some(id));
    fx.t.drop_db().await;
}

/// B3, as the owner decided. A choice that goes off keeps its title: a title the media server
/// listed and one monitoring brought in stay, through the media server's drop too, and read
/// Unmonitored in the library that still has them.
#[tokio::test]
async fn a_choice_that_goes_off_keeps_its_title_and_reads_unmonitored() {
    let Some(fx) = setup("monitoring_off_keeps").await else {
        return;
    };
    let pool = &fx.t.pool;
    let films = |on: bool| json!({"library": "films", "changes": [{"monitored": on}]});
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    let listed = title_id(pool, "movie", 603).await;
    assert!(listed.is_some());
    put_ok(&fx, "movie-603", films(true)).await;
    let added = put_ok(&fx, "movie-605", films(true)).await;
    let brought = added["titleId"].as_i64();
    assert!(brought.is_some(), "{added}");
    for (library, expected) in [("films", 1), ("another-library", 0)] {
        let path = format!("/api/v1/titles?kind=movie&library={library}&q=tmdb:605");
        let (status, _, page) = call(&fx.app, "GET", &path, &OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["total"], expected, "{page}");
    }
    let path = format!("/api/v1/titles/{}", brought.unwrap());
    let (_, _, held) = call(&fx.app, "GET", &path, &OWNER, None).await;
    assert_eq!(held["server_libraries"], json!([]));
    for (title, id) in [("movie-603", listed), ("movie-605", brought)] {
        let off = put_ok(&fx, title, films(false)).await;
        assert_eq!(off["titleId"].as_i64(), id, "{off}");
        assert_eq!(state_of(first(&off)), (Some("unmonitored"), None), "{off}");
    }
    let gone = pass(pool, &[]).await;
    let removed: Vec<i64> = gone.removed.iter().map(|t| t.id).collect();
    assert!(removed.is_empty(), "{removed:?}");
    for (title, tmdb, id) in [("movie-603", 603, listed), ("movie-605", 605, brought)] {
        assert_eq!(title_id(pool, "movie", tmdb).await, id);
        let read = view(&fx.app, title, "").await;
        assert_eq!(read["titleId"].as_i64(), id, "{read}");
        assert_eq!(
            (
                first(&read)["monitored"].as_bool(),
                first(&read)["inLibrary"].as_bool()
            ),
            (Some(false), Some(true)),
            "{read}"
        );
        assert_eq!(
            state_of(first(&read)),
            (Some("unmonitored"), None),
            "{read}"
        );
        assert_eq!(rows(pool, tmdb).await, vec![(None, None, false)]);
    }
    assert!(bodies_of(pool, "title_removed").await.is_empty());
    fx.t.drop_db().await;
}

/// B3, as the owner decided. Remove from library takes every choice the library made for the
/// title, on or off, of every scope. Nothing else holds the title, so it leaves the catalog with
/// one `title_removed` of monitoring's, and the answer no longer names it. Removing it again
/// writes and journals nothing, and nothing is sent anywhere.
#[tokio::test]
async fn remove_from_library_takes_its_choices_and_the_title_nothing_else_holds() {
    let Some(fx) = setup("monitoring_remove").await else {
        return;
    };
    let pool = &fx.t.pool;
    let added = put_ok(
        &fx,
        "movie-605",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let id = added["titleId"]
        .as_i64()
        .unwrap_or_else(|| panic!("{added}"));
    assert_eq!(first(&added)["inLibrary"], true, "{added}");
    let answer = remove_ok(&fx, "movie-605", "films").await;
    assert_eq!(answer["titleId"], Value::Null, "{answer}");
    assert_eq!(
        (
            first(&answer)["monitored"].as_bool(),
            first(&answer)["inLibrary"].as_bool()
        ),
        (Some(false), Some(false)),
        "{answer}"
    );
    assert_eq!(
        state_of(first(&answer)),
        (Some("unmonitored"), None),
        "{answer}"
    );
    assert_eq!(title_id(pool, "movie", 605).await, None);
    assert!(rows(pool, 605).await.is_empty());
    let removed = bodies_of(pool, "title_removed").await;
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(
        (
            removed[0]["title_id"].as_i64(),
            removed[0]["tmdb_id"].as_i64(),
            removed[0]["source"].as_str(),
            removed[0]["library"].as_str(),
            removed[0]["gone_from_catalog"].as_bool(),
            removed[0]["archived"].as_bool()
        ),
        (
            Some(id),
            Some(605),
            Some("monitoring"),
            Some("films"),
            Some(true),
            None
        ),
        "{removed:?}"
    );
    let changed = bodies_of(pool, "monitoring_changed").await;
    let last = changed.last().unwrap();
    assert_eq!(
        (
            last["removed"].as_bool(),
            last["library"].as_str(),
            last["title_id"].as_i64()
        ),
        (Some(true), Some("films"), Some(id)),
        "{last}"
    );
    let actors: Vec<String> =
        sqlx::query_scalar("SELECT actor FROM events WHERE kind = 'title_removed'")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(actors, vec!["user:owner@example.com".to_string()]);
    // Again: the library has no choice left to remove.
    let before = journaled(pool).await;
    let again = remove_ok(&fx, "movie-605", "films").await;
    assert_eq!(again["titleId"], Value::Null, "{again}");
    assert_eq!(journaled(pool).await, before);
    // A show: its own choice, a season's and a special's go together.
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"monitored": true},
            {"season": 1, "monitored": false}, {"season": 0, "episode": 1, "monitored": true}]}),
    )
    .await;
    assert_eq!(rows(pool, 1396).await.len(), 3);
    assert!(title_id(pool, "show", 1396).await.is_some());
    let show = remove_ok(&fx, "show-1396", "series").await;
    assert_eq!(show["titleId"], Value::Null, "{show}");
    assert!(rows(pool, 1396).await.is_empty());
    assert_eq!(title_id(pool, "show", 1396).await, None);
    assert_eq!(bodies_of(pool, "title_removed").await.len(), 2);
    let asked = fx.recorded.urls_seen();
    assert!(asked.iter().all(|u| u.starts_with(TMDB)), "{asked:?}");
    fx.t.drop_db().await;
}

/// B3, as the owner decided. Remove from library leaves a title another holder keeps: the media
/// server's row, a manager's link, another library's choice. Only the library's choices go: the
/// title's file stays, and it reads as nobody's choice there.
#[tokio::test]
async fn remove_from_library_leaves_a_title_another_holder_keeps_and_its_files() {
    let Some(fx) = setup("monitoring_remove_held").await else {
        return;
    };
    let pool = &fx.t.pool;
    extras(pool).await;
    // The media server lists movie 603 with its file; a manager links movie 606.
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    file(
        pool,
        603,
        "s1",
        1,
        None,
        "Fixture.Film.1999.1080p.BluRay.x265-GRP",
    )
    .await;
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
           VALUES ('movie:606', 'movie', 606, 'Fixture Third', 'fixture third', 2003);
         INSERT INTO libraries (id, name) VALUES ('managed', 'Managed films');
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
           SELECT 'radarr', 606, id, 'managed', true FROM titles WHERE tmdb_id = 606;",
    )
    .execute(pool)
    .await
    .unwrap();
    let on = |library: &str| json!({"library": library, "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-603", on("films")).await;
    put_ok(&fx, "movie-606", on("films")).await;
    put_ok(&fx, "movie-605", on("films")).await;
    put_ok(&fx, "movie-605", on("extras")).await;
    let held = [
        ("movie-603", title_id(pool, "movie", 603).await),
        ("movie-606", title_id(pool, "movie", 606).await),
        ("movie-605", title_id(pool, "movie", 605).await),
    ];
    for (title, id) in held {
        assert!(id.is_some(), "{title}");
        let answer = remove_ok(&fx, title, "films").await;
        assert_eq!(answer["titleId"].as_i64(), id, "{title}: {answer}");
        assert_eq!(first(&answer)["inLibrary"], false, "{title}: {answer}");
        assert_eq!(first(&answer)["monitored"], false, "{title}: {answer}");
    }
    assert!(rows(pool, 603).await.is_empty());
    assert!(rows(pool, 606).await.is_empty());
    assert_eq!(rows(pool, 605).await, vec![(None, None, true)]);
    let files: i64 = sqlx::query_scalar("SELECT count(*) FROM copies WHERE title_id = $1")
        .bind(held[0].1)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(files, 1);
    assert!(bodies_of(pool, "title_removed").await.is_empty());
    assert!(bodies_of(pool, "copy_removed").await.is_empty());
    assert_eq!(bodies_of(pool, "monitoring_changed").await.len(), 7);
    // The other library's Remove from library: nothing holds movie 605 after it.
    let gone = remove_ok(&fx, "movie-605", "extras").await;
    assert_eq!(gone["titleId"], Value::Null, "{gone}");
    let removed = bodies_of(pool, "title_removed").await;
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(
        (
            removed[0]["title_id"].as_i64(),
            removed[0]["library"].as_str()
        ),
        (held[2].1, Some("extras")),
        "{removed:?}"
    );
    fx.t.drop_db().await;
}

/// B3, as the owner decided. Remove from library is a change of monitoring: the owner and a key
/// granted `monitoring` make it; a key without it is refused, and so is a browser's from another
/// site. A library that is archived or of another kind takes none, an unknown one is not found,
/// and a request that names none is refused; nothing is written or journaled. A library switched
/// away from Native keeps its choices, and Remove from library takes them (N1 of the re-review).
#[tokio::test]
async fn remove_from_library_is_refused_where_a_change_is() {
    let Some(fx) = setup("monitoring_remove_refused").await else {
        return;
    };
    let pool = &fx.t.pool;
    put_ok(
        &fx,
        "movie-605",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let (named, key) = granted(
        &fx.st,
        "Monitor",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["monitoring"])])],
    )
    .await;
    let (reads, _) = granted(&fx.st, "Reads", vec![Grant::only(Area::Acquire, &[])]).await;
    let (library, _) = granted(&fx.st, "Library", vec![Grant::whole(Area::Library)]).await;
    let mut shelved = native("movie", "Shelved", "movies-hd", None);
    shelved["choices"]["displayName"] = json!("Shelved");
    let connected = json!({"kind": "movie", "choices": {"displayName": "Managed", "mode": "connected",
        "manager": "radarr", "profile": null, "visible": true}, "destinations": []});
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition, archived)
         VALUES ('shelved', 'shelved', $1, true), ('managed', 'managed', $2, false)",
    )
    .bind(shelved)
    .bind(connected)
    .execute(pool)
    .await
    .unwrap();
    let before = journaled(pool).await;
    for refused in [&reads, &library] {
        let (status, problem) = remove_as(
            &fx.app,
            &[("authorization", refused.as_str())],
            "movie-605",
            "films",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    }
    let (status, _) = remove_as(
        &fx.app,
        &[
            ("x-auth-request-email", "owner@example.com"),
            ("sec-fetch-site", "cross-site"),
        ],
        "movie-605",
        "films",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for library in ["shelved", "series"] {
        let (status, problem) = remove_as(&fx.app, &OWNER, "movie-605", library).await;
        assert_eq!(status, StatusCode::CONFLICT, "{library}: {problem}");
    }
    let (status, _) = remove_as(&fx.app, &OWNER, "movie-605", "nowhere").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(
        &fx.app,
        "DELETE",
        "/api/v1/titles/movie-605/monitoring",
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(journaled(pool).await, before);
    assert_eq!(rows(pool, 605).await, vec![(None, None, true)]);
    assert!(title_id(pool, "movie", 605).await.is_some());
    // N1 of the re-review. A choice left in `managed` from before it was switched to Connected:
    // Remove from library takes it, and `films` still holds the title.
    sqlx::query(
        "INSERT INTO native_monitoring (library_id, kind, tmdb_id, monitored, set_by)
         VALUES ('managed', 'movie', 605, false, 'user:owner@example.com')",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, answer) = remove_as(&fx.app, &OWNER, "movie-605", "managed").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(first(&answer)["inLibrary"], false, "{answer}");
    let left: Vec<String> =
        sqlx::query_scalar("SELECT library_id FROM native_monitoring WHERE tmdb_id = 605")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(left, vec!["films".to_string()]);
    assert!(title_id(pool, "movie", 605).await.is_some());
    assert!(bodies_of(pool, "title_removed").await.is_empty());
    // The key granted the change makes it, journaled as that key's.
    let (status, answer) = remove_as(
        &fx.app,
        &[("authorization", named.as_str())],
        "movie-605",
        "films",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(title_id(pool, "movie", 605).await, None);
    let actors: Vec<String> =
        sqlx::query_scalar("SELECT actor FROM events WHERE kind = 'title_removed'")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(actors, vec![format!("key:{key}:Monitor")]);
    fx.t.drop_db().await;
}

/// B3. Archiving a Native library releases its choices, on or off: the titles only they held
/// leave, journaled as monitoring's; a title another library's choice holds stays, and so does
/// one a media server's row holds, until the media server drops it.
#[tokio::test]
async fn archiving_a_library_removes_the_titles_only_its_choices_held() {
    let Some(fx) = setup("monitoring_archive_removes").await else {
        return;
    };
    let pool = &fx.t.pool;
    extras(pool).await;
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    let on = |library: &str| json!({"library": library, "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-603", on("films")).await;
    put_ok(&fx, "movie-604", on("films")).await;
    put_ok(
        &fx,
        "movie-604",
        json!({"library": "films", "changes": [{"monitored": false}]}),
    )
    .await;
    put_ok(&fx, "movie-605", on("films")).await;
    put_ok(&fx, "movie-606", on("films")).await;
    put_ok(&fx, "movie-606", on("extras")).await;
    let off = title_id(pool, "movie", 604).await;
    let only = title_id(pool, "movie", 605).await;
    let held = title_id(pool, "movie", 603).await;
    let shared = title_id(pool, "movie", 606).await;
    assert!(off.is_some() && only.is_some() && held.is_some() && shared.is_some());
    let revision: i64 =
        sqlx::query_scalar("SELECT revision FROM defined_libraries WHERE id = 'films'")
            .fetch_one(pool)
            .await
            .unwrap();
    let (status, _, body) = call(
        &fx.app,
        "DELETE",
        &format!("/api/v1/libraries/films?revision={revision}"),
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(title_id(pool, "movie", 604).await, None);
    assert_eq!(title_id(pool, "movie", 605).await, None);
    assert_eq!(title_id(pool, "movie", 603).await, held);
    assert_eq!(title_id(pool, "movie", 606).await, shared);
    let mut removed: Vec<_> = bodies_of(pool, "title_removed")
        .await
        .iter()
        .map(|b| {
            (
                b["title_id"].as_i64(),
                b["source"].as_str().map(str::to_string),
                b["library"].as_str().map(str::to_string),
                b["archived"].as_bool(),
                b["gone_from_catalog"].as_bool(),
            )
        })
        .collect();
    removed.sort();
    let monitoring = || Some("monitoring".to_string());
    let films = || Some("films".to_string());
    let mut expected = vec![
        (off, monitoring(), films(), Some(true), Some(true)),
        (only, monitoring(), films(), Some(true), Some(true)),
    ];
    expected.sort();
    assert_eq!(removed, expected);
    // The archived library keeps its choices, which hold nothing.
    assert_eq!(rows(pool, 605).await, vec![(None, None, true)]);
    pass(pool, &[]).await;
    assert_eq!(title_id(pool, "movie", 603).await, None);
    assert_eq!(title_id(pool, "movie", 606).await, shared);
    fx.t.drop_db().await;
}

/// S2. A wanted title the media server lists for the first time has arrived: the pass journals it
/// as a title added that is not new to the catalog, and the notifier sends the new title push. A
/// movie nobody wanted is new to the catalog, as before.
#[tokio::test]
async fn a_wanted_title_the_media_server_lists_arrives_with_the_new_title_push() {
    let Some(fx) = setup("monitoring_arrival").await else {
        return;
    };
    let pool = &fx.t.pool;
    // The movie as TMDB answers it, with the IMDb id the media server lists for it.
    let mut wanted: Value =
        serde_json::from_str(&movie_answer(11974, "Fixture Wanted", None)).unwrap();
    wanted["imdb_id"] = json!("tt0096734");
    wanted["external_ids"] = json!({"imdb_id": "tt0096734"});
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/movie/11974?"),
        200,
        &wanted.to_string(),
    );
    let answer = put_ok(
        &fx,
        "movie-11974",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let id = answer["titleId"]
        .as_i64()
        .unwrap_or_else(|| panic!("{answer}"));
    assert_eq!(
        fx.st.settings.text("general.managementPath").as_deref(),
        Some("native")
    );
    super::path_change::record_plex(&fx.recorded, r#"{"MediaContainer": {"size": 0}}"#);
    let server = super::path_change::plex(&fx.recorded);
    super::path_change::plex_pass(pool, &fx.st.settings, &server).await;
    let added = bodies_of(pool, "title_added").await;
    let of_it: Vec<&Value> = added.iter().filter(|b| b["title_id"] == id).collect();
    assert_eq!(of_it.len(), 2, "{added:?}");
    let arrival = of_it[1];
    assert_eq!(
        (
            arrival["new_to_catalog"].as_bool(),
            arrival["arrived"].as_bool(),
            arrival["engine"].as_str()
        ),
        (Some(false), Some(true), Some("plex")),
        "{arrival}"
    );
    assert_eq!(
        singularr::notify::model::event_of("title_added", arrival),
        Some("title.added")
    );
    assert!(
        added
            .iter()
            .any(|b| b["tmdb_id"] == 584 && b["new_to_catalog"] == true && b["arrived"].is_null()),
        "{added:?}"
    );
    assert!(bodies_of(pool, "title_updated").await.is_empty());
    fx.t.drop_db().await;
}

/// T1. A choice in an archived library holds nothing: the media server's drop removes its title.
#[tokio::test]
async fn a_choice_in_an_archived_library_holds_nothing() {
    let Some(fx) = setup("monitoring_archived_holds_nothing").await else {
        return;
    };
    let pool = &fx.t.pool;
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    sqlx::query(
        "UPDATE defined_libraries SET archived = true, revision = revision + 1 WHERE id = 'films'",
    )
    .execute(pool)
    .await
    .unwrap();
    let gone = pass(pool, &[]).await;
    let removed: Vec<Option<i64>> = gone.removed.iter().map(|t| t.tmdb_id).collect();
    assert_eq!(removed, vec![Some(603)]);
    assert_eq!(title_id(pool, "movie", 603).await, None);
    fx.t.drop_db().await;
}

/// T3. TMDB numbers movies and shows apart: a choice for show 1396 holds the show, and the media
/// server's drop removes movie 1396.
#[tokio::test]
async fn a_show_s_choice_does_not_hold_the_movie_of_its_number() {
    let Some(fx) = setup("monitoring_kinds_apart").await else {
        return;
    };
    let pool = &fx.t.pool;
    pass(
        pool,
        &[
            item("m1396", "movie", "s1", 1396, None),
            item("s1396", "show", "s2", 1396, Some(81189)),
        ],
    )
    .await;
    let movie = title_id(pool, "movie", 1396).await;
    let show = title_id(pool, "show", 1396).await;
    assert!(movie.is_some() && show.is_some());
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"monitored": true}]}),
    )
    .await;
    let gone = pass(pool, &[]).await;
    let removed: Vec<Option<i64>> = gone.removed.iter().map(|t| Some(t.id)).collect();
    assert_eq!(removed, vec![movie]);
    assert_eq!(title_id(pool, "show", 1396).await, show);
    fx.t.drop_db().await;
}

/// One movie as Radarr lists it, without files.
pub(super) fn managed(tmdb: i64) -> TitleFacts {
    TitleFacts {
        engine_title_id: tmdb,
        kind: TitleKind::Movie,
        title: format!("Managed {tmdb}"),
        sort_title: None,
        year: Some(2000),
        tmdb_id: Some(tmdb),
        tvdb_id: None,
        imdb_id: None,
        original_language: None,
        poster_url: None,
        status: None,
        path: None,
        monitored: true,
        profile: None,
        lane: None,
        tags: vec![],
        added_at: None,
        file_count: 0,
        size_bytes: 0,
        seasons: vec![],
        episode_count: None,
        total_episode_count: None,
        about: Default::default(),
        files: Some(vec![]),
    }
}

/// T2, T3, as the owner decided. A manager's pass that no longer lists its movies keeps the ones
/// a Native library's choice holds, on or off, and removes the movie whose TMDB number only a
/// show's choice names.
#[tokio::test]
async fn a_manager_s_pass_keeps_what_a_choice_on_or_off_holds() {
    let Some(fx) = setup("monitoring_manager_pass").await else {
        return;
    };
    let pool = &fx.t.pool;
    let journal = Journal::new();
    let assess: Arc<dyn Assess> = Arc::new(Assessor::new(
        Arc::new(ActivePolicy::builtin()),
        "test-build",
    ));
    let radarr = EngineRef {
        id: "radarr".into(),
        library: "managed".into(),
        kind: TitleKind::Movie,
    };
    let listed = catalog_sync::apply_titles(
        pool,
        &journal,
        &radarr,
        vec![managed(603), managed(606), managed(1396)],
        assess.clone(),
        &[],
    )
    .await
    .unwrap();
    assert_eq!(listed.titles_added, 3);
    let films = |on: bool| json!({"library": "films", "changes": [{"monitored": on}]});
    put_ok(&fx, "movie-603", films(true)).await;
    put_ok(&fx, "movie-606", films(true)).await;
    put_ok(&fx, "movie-606", films(false)).await;
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"monitored": true}]}),
    )
    .await;
    let on = title_id(pool, "movie", 603).await;
    let off = title_id(pool, "movie", 606).await;
    let other = title_id(pool, "movie", 1396).await;
    let show = title_id(pool, "show", 1396).await;
    assert!(on.is_some() && off.is_some() && other.is_some() && show.is_some());
    let gone = catalog_sync::apply_titles(pool, &journal, &radarr, vec![], assess, &[])
        .await
        .unwrap();
    assert_eq!(gone.titles_removed, 3);
    // Movie 603 (its choice is on) and movie 606 (its choice is off) stay; movie 1396 leaves,
    // and show 1396 stays.
    assert_eq!(
        (
            title_id(pool, "movie", 603).await,
            title_id(pool, "movie", 606).await,
            title_id(pool, "movie", 1396).await,
            title_id(pool, "show", 1396).await
        ),
        (on, off, None, show)
    );
    let mut left: Vec<(Option<i64>, Option<bool>)> = bodies_of(pool, "title_removed")
        .await
        .iter()
        .map(|b| (b["title_id"].as_i64(), b["gone_from_catalog"].as_bool()))
        .collect();
    left.sort();
    let mut expected = vec![(on, Some(false)), (off, Some(false)), (other, Some(true))];
    expected.sort();
    assert_eq!(left, expected);
    fx.t.drop_db().await;
}

/// One complete listing of a media server, written as a Native pass writes it.
async fn pass_of(
    pool: &PgPool,
    server: &str,
    rows: &[TitleServerWrite],
) -> singularr::catalog::store::ServerInventory {
    let mut tx = pool.begin().await.unwrap();
    store::lock_inventory(&mut tx).await.unwrap();
    let report = store::write_title_server(&mut tx, server, rows, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    report
}

/// S1 of the re-review. Remove from library needs nothing from TMDB: a title TMDB no longer has
/// reads its library's choice without states, so the page offers Remove, and Remove takes the
/// choice and the title nothing else holds, journaled by the catalog's name for it. A title TMDB
/// fails to answer for, with nothing stored, reads and is removed the same way. An edition list
/// that cannot be read does not stop a removal either.
#[tokio::test]
async fn remove_from_library_needs_nothing_from_tmdb() {
    let Some(fx) = setup("monitoring_remove_without_tmdb").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
           VALUES ('movie:tmdb:609', 'movie', 609, 'Fixture Gone', 'fixture gone', 2001);
         INSERT INTO native_monitoring (library_id, kind, tmdb_id, monitored, set_by)
           VALUES ('films', 'movie', 609, true, 'user:owner@example.com');",
    )
    .execute(pool)
    .await
    .unwrap();
    fx.recorded
        .answer(Method::Get, &format!("{TMDB}/movie/609?"), 404, "{}");
    let id = title_id(pool, "movie", 609).await;
    assert!(id.is_some());
    let read = view(&fx.app, "movie-609", "").await;
    assert_eq!(read["titleId"].as_i64(), id, "{read}");
    assert_eq!(
        (
            first(&read)["id"].as_str(),
            first(&read)["monitored"].as_bool(),
            first(&read)["inLibrary"].as_bool(),
            first(&read)["reason"].as_str()
        ),
        (
            Some("films"),
            Some(true),
            Some(true),
            Some("TMDB record unavailable")
        ),
        "{read}"
    );
    assert_eq!(state_of(first(&read)), (None, None), "{read}");
    let answer = remove_ok(&fx, "movie-609", "films").await;
    assert_eq!(answer["titleId"], Value::Null, "{answer}");
    assert_eq!(first(&answer)["inLibrary"], false, "{answer}");
    assert_eq!(title_id(pool, "movie", 609).await, None);
    assert!(rows(pool, 609).await.is_empty());
    let removed = bodies_of(pool, "title_removed").await;
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(
        (
            removed[0]["title_id"].as_i64(),
            removed[0]["tmdb_id"].as_i64(),
            removed[0]["source"].as_str(),
            removed[0]["title"].as_str()
        ),
        (id, Some(609), Some("monitoring"), Some("Fixture Gone")),
        "{removed:?}"
    );
    let changed = bodies_of(pool, "monitoring_changed").await;
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!(
        (
            changed[0]["removed"].as_bool(),
            changed[0]["title"].as_str()
        ),
        (Some(true), Some("Fixture Gone")),
        "{changed:?}"
    );
    // TMDB answers 500 and nothing is stored: the GET answers 200 with the reason, and Remove 200.
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
           VALUES ('movie:tmdb:611', 'movie', 611, 'Fixture Unanswered', 'fixture unanswered', 2002);
         INSERT INTO native_monitoring (library_id, kind, tmdb_id, monitored, set_by)
           VALUES ('films', 'movie', 611, true, 'user:owner@example.com');",
    )
    .execute(pool)
    .await
    .unwrap();
    fx.recorded
        .answer(Method::Get, &format!("{TMDB}/movie/611?"), 500, "{}");
    let read = view(&fx.app, "movie-611", "").await;
    assert_eq!(
        (
            first(&read)["monitored"].as_bool(),
            first(&read)["inLibrary"].as_bool(),
            first(&read)["reason"].as_str()
        ),
        (Some(true), Some(true), Some("TMDB record unavailable")),
        "{read}"
    );
    assert_eq!(state_of(first(&read)), (None, None), "{read}");
    let answer = remove_ok(&fx, "movie-611", "films").await;
    assert_eq!(answer["titleId"], Value::Null, "{answer}");
    assert_eq!(
        first(&answer)["reason"].as_str(),
        Some("TMDB record unavailable"),
        "{answer}"
    );
    assert_eq!(title_id(pool, "movie", 611).await, None);
    assert!(rows(pool, 611).await.is_empty());
    let removed = bodies_of(pool, "title_removed").await;
    assert_eq!(
        removed
            .iter()
            .map(|b| b["title"].as_str())
            .collect::<Vec<_>>(),
        [Some("Fixture Gone"), Some("Fixture Unanswered")],
        "{removed:?}"
    );
    // An edition list that cannot be read (a folder in its place) stops no removal.
    put_ok(
        &fx,
        "movie-605",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    assert!(title_id(pool, "movie", 605).await.is_some());
    let unreadable = super::routes::router(super::state_on(
        pool,
        Journal::new(),
        &[
            ("SINGULARR_TMDB_TOKEN", "test-token"),
            ("SINGULARR_EDITIONS", env!("CARGO_MANIFEST_DIR")),
        ],
        fx.recorded.clone(),
    ));
    let (status, answer) = remove_as(&unreadable, &OWNER, "movie-605", "films").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["titleId"], Value::Null, "{answer}");
    assert_eq!(title_id(pool, "movie", 605).await, None);
    assert!(rows(pool, 605).await.is_empty());
    fx.t.drop_db().await;
}

/// N3 of the re-review. A wanted title the catalog lacks, listed twice in one pass (two sections,
/// or two cuts), is added once: the second item finds the title the first brought in, which has
/// not arrived, so one new title push is sent.
#[tokio::test]
async fn a_wanted_title_listed_twice_in_one_pass_is_added_once() {
    let Some(fx) = setup("monitoring_listed_twice").await else {
        return;
    };
    let pool = &fx.t.pool;
    put_ok(
        &fx,
        "movie-605",
        json!({"library": "films", "changes": [{"monitored": false}]}),
    )
    .await;
    assert_eq!(title_id(pool, "movie", 605).await, None);
    let listed = pass(
        pool,
        &[
            item("605", "movie", "s1", 605, None),
            item("605-4k", "movie", "s1", 605, None),
        ],
    )
    .await;
    let added: Vec<Option<i64>> = listed.added.iter().map(|t| t.tmdb_id).collect();
    let arrived: Vec<i64> = listed.arrived.iter().map(|t| t.id).collect();
    assert_eq!((listed.matched, added), (2, vec![Some(605)]));
    assert!(arrived.is_empty(), "{arrived:?}");
    fx.t.drop_db().await;
}

/// T1 of the re-review. A wanted title another media server already holds has not arrived when
/// this one lists it.
#[tokio::test]
async fn a_wanted_title_another_server_holds_does_not_arrive() {
    let Some(fx) = setup("monitoring_arrival_other_server").await else {
        return;
    };
    let pool = &fx.t.pool;
    put_ok(
        &fx,
        "movie-603",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let id = title_id(pool, "movie", 603).await;
    assert!(id.is_some());
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex-b', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
           VALUES ('b1', 'Other cinema', 'movie', 'plex-b', '1', 'm2');",
    )
    .execute(pool)
    .await
    .unwrap();
    // The other server lists it first: there it arrived.
    let other = pass_of(pool, "plex-b", &[item("b603", "movie", "b1", 603, None)]).await;
    let first_arrival: Vec<Option<i64>> = other.arrived.iter().map(|t| Some(t.id)).collect();
    assert_eq!(first_arrival, vec![id]);
    let listed = pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    let arrived: Vec<i64> = listed.arrived.iter().map(|t| t.id).collect();
    assert_eq!((listed.matched, listed.added.len()), (1, 0));
    assert!(arrived.is_empty(), "{arrived:?}");
    fx.t.drop_db().await;
}

/// T1 of the re-review. A wanted title a manager links has not arrived when the media server
/// lists it for the first time.
#[tokio::test]
async fn a_wanted_title_a_manager_links_does_not_arrive() {
    let Some(fx) = setup("monitoring_arrival_managed").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
           VALUES ('movie:606', 'movie', 606, 'Fixture Third', 'fixture third', 2003);
         INSERT INTO libraries (id, name) VALUES ('managed', 'Managed films');
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
           SELECT 'radarr', 606, id, 'managed', true FROM titles WHERE tmdb_id = 606;",
    )
    .execute(pool)
    .await
    .unwrap();
    put_ok(
        &fx,
        "movie-606",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    let listed = pass(pool, &[item("606", "movie", "s1", 606, None)]).await;
    let arrived: Vec<i64> = listed.arrived.iter().map(|t| t.id).collect();
    assert_eq!((listed.matched, listed.added.len()), (1, 0));
    assert!(arrived.is_empty(), "{arrived:?}");
    fx.t.drop_db().await;
}

/// T2 of the re-review. Remove from library waits for a pass that holds the inventory, and is
/// made once the pass commits.
#[tokio::test]
async fn remove_from_library_waits_for_a_pass_that_holds_the_inventory() {
    let Some(fx) = setup("monitoring_remove_waits").await else {
        return;
    };
    let pool = &fx.t.pool;
    put_ok(
        &fx,
        "movie-605",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    assert!(title_id(pool, "movie", 605).await.is_some());
    let mut held = pool.begin().await.unwrap();
    store::lock_inventory(&mut held).await.unwrap();
    let app = fx.app.clone();
    let removal = tokio::spawn(async move { remove_as(&app, &OWNER, "movie-605", "films").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!removal.is_finished(), "the removal waits for the pass");
    assert_eq!(rows(pool, 605).await, vec![(None, None, true)]);
    assert!(title_id(pool, "movie", 605).await.is_some());
    held.commit().await.unwrap();
    let (status, answer) = tokio::time::timeout(Duration::from_secs(30), removal)
        .await
        .expect("the removal is made once the pass commits")
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(rows(pool, 605).await.is_empty());
    assert_eq!(title_id(pool, "movie", 605).await, None);
    fx.t.drop_db().await;
}

/// T2 of the re-review. Archiving a library waits for a pass that holds the inventory, and
/// removes the titles only its choices held once the pass commits.
#[tokio::test]
async fn archiving_waits_for_a_pass_that_holds_the_inventory() {
    let Some(fx) = setup("monitoring_archive_waits").await else {
        return;
    };
    let pool = &fx.t.pool;
    put_ok(
        &fx,
        "movie-605",
        json!({"library": "films", "changes": [{"monitored": true}]}),
    )
    .await;
    assert!(title_id(pool, "movie", 605).await.is_some());
    let revision: i64 =
        sqlx::query_scalar("SELECT revision FROM defined_libraries WHERE id = 'films'")
            .fetch_one(pool)
            .await
            .unwrap();
    let archived = move || async move {
        sqlx::query_scalar::<_, bool>("SELECT archived FROM defined_libraries WHERE id = 'films'")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let mut held = pool.begin().await.unwrap();
    store::lock_inventory(&mut held).await.unwrap();
    let app = fx.app.clone();
    let path = format!("/api/v1/libraries/films?revision={revision}");
    let archive = tokio::spawn(async move {
        let (status, _, body) = call(&app, "DELETE", &path, &OWNER, None).await;
        (status, body)
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!archive.is_finished(), "the archiving waits for the pass");
    assert!(!archived().await);
    assert!(title_id(pool, "movie", 605).await.is_some());
    held.commit().await.unwrap();
    let (status, body) = tokio::time::timeout(Duration::from_secs(30), archive)
        .await
        .expect("the archiving is made once the pass commits")
        .unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(archived().await);
    assert_eq!(title_id(pool, "movie", 605).await, None);
    fx.t.drop_db().await;
}
