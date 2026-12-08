//! Exercise the real catalog writes and foreign keys without inventing manager ownership.
use super::TestDb;
use singularr::catalog::ingest::{EngineRef, TitleFacts};
use singularr::catalog::model::TitleKind;
use singularr::catalog::store::{self, ServerInventory, TitleServerWrite};
use sqlx::PgPool;

fn item(key: &str, kind: &str, library: &str, tmdb: Option<i64>) -> TitleServerWrite {
    TitleServerWrite {
        server_kind: "plex",
        rating_sources: vec![],
        rating_key: key.into(),
        title: format!("The {kind} {key}"),
        year: Some(2024),
        kind: kind.into(),
        library_id: library.into(),
        tmdb,
        tvdb: None,
        imdb: None,
        listed: Default::default(),
        critic_rating: None,
        critic_image: None,
        audience_rating: None,
        audience_image: None,
        plays: 0,
        last_played: None,
        edition: None,
        added_at: None,
    }
}

async fn listing(
    pool: &PgPool,
    server: &str,
    rows: &[TitleServerWrite],
    native: bool,
) -> ServerInventory {
    let mut tx = pool.begin().await.unwrap();
    store::lock_inventory(&mut tx).await.unwrap();
    let report = store::write_title_server(&mut tx, server, rows, native)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    report
}

async fn manager(pool: &PgPool, tmdb: i64, tvdb: i64) -> i64 {
    let f = TitleFacts {
        engine_title_id: 47,
        kind: TitleKind::Show,
        title: "Manager metadata".into(),
        sort_title: None,
        year: Some(2018),
        tmdb_id: Some(tmdb),
        tvdb_id: Some(tvdb),
        imdb_id: None,
        original_language: None,
        poster_url: None,
        status: None,
        path: None,
        monitored: true,
        profile: Some("Selected".into()),
        lane: None,
        tags: vec![],
        added_at: None,
        file_count: 5,
        size_bytes: 4000,
        seasons: vec![],
        episode_count: Some(9),
        total_episode_count: Some(12),
        about: Default::default(),
        files: None,
    };
    let e = EngineRef {
        id: "sonarr".into(),
        library: "managed".into(),
        kind: TitleKind::Show,
    };
    let mut tx = pool.begin().await.unwrap();
    store::lock_inventory(&mut tx).await.unwrap();
    sqlx::query(
        "INSERT INTO libraries(id,name) VALUES ('managed','Managed') ON CONFLICT DO NOTHING",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let (id, _) = store::upsert_title(&mut tx, &e.id, &f).await.unwrap();
    store::upsert_link(&mut tx, &e, id, &f).await.unwrap();
    tx.commit().await.unwrap();
    id
}

#[tokio::test]
async fn native_catalog_inventory_deduplicates_editions_and_keeps_media_kinds_and_owners_separate()
{
    let Some(db) = TestDb::new("native_catalog_holdings").await else {
        return;
    };
    let p = &db.pool;
    let mut a = item("10", "movie", "plex-main", Some(111));
    a.imdb = Some("tt1122".into());
    let mut b = item("20", "movie", "plex-other", None);
    b.imdb = a.imdb.clone();
    b.edition = Some("Restored".into());
    let show = item("30", "show", "plex-shows", Some(111));
    let mut unknown = item("40", "show", "plex-shows", None);
    unknown.tvdb = Some(99);
    let mut invalid = item("50", "movie", "plex-main", Some(0));
    invalid.imdb = Some("tt0".into());
    let unsafe_row = item("60", "episode", "plex-shows", Some(123));
    let snapshot = [
        b.clone(),
        unknown,
        show.clone(),
        invalid,
        a.clone(),
        unsafe_row,
    ];
    assert_eq!(listing(p, "plex", &snapshot, false).await.matched, 0);
    let first = listing(p, "plex", &snapshot, true).await;
    assert_eq!((first.matched, first.added.len()), (3, 2));
    let mut reversed = snapshot.to_vec();
    reversed.reverse();
    let second = listing(p, "plex", &reversed, true).await;
    assert!(second.added.is_empty() && second.updated.is_empty() && second.removed.is_empty());
    let observed:Vec<(String,i64)>=sqlx::query_as("SELECT t.kind,count(*) FROM title_server ts JOIN titles t ON t.id=ts.title_id WHERE ts.native_holding GROUP BY t.kind ORDER BY t.kind").fetch_all(p).await.unwrap();
    assert_eq!(observed, vec![("movie".into(), 2), ("show".into(), 1)]);
    let real_rows: (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM title_engines),(SELECT count(*) FROM copies)")
            .fetch_one(p)
            .await
            .unwrap();
    assert_eq!(real_rows, (0, 0));
    let movie_id = first.added.iter().find(|t| t.kind == "movie").unwrap().id;
    let other = listing(p, "other", std::slice::from_ref(&a), true).await;
    assert_eq!((other.matched, other.added.len()), (1, 0));
    // A partial identity still matches the remaining edition when the first section disappears.
    assert!(
        listing(p, "plex", &[b.clone(), show.clone()], true)
            .await
            .removed
            .is_empty()
    );
    assert!(
        listing(p, "plex", std::slice::from_ref(&show), true)
            .await
            .removed
            .is_empty()
    );
    let gone = listing(p, "other", &[], true).await;
    assert_eq!(
        gone.removed.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![movie_id]
    );
    // A listing on the Connected stack keeps the show no manager links: a change of path
    // removes nothing. The server no longer listing it does.
    assert!(listing(p, "plex", &[show], false).await.removed.is_empty());
    let gone = listing(p, "plex", &[], false).await;
    assert_eq!(gone.removed.len(), 1);
    db.drop_db().await;
}

#[tokio::test]
async fn native_catalog_rejects_conflicts_and_preserves_manager_metadata_and_links() {
    let Some(db) = TestDb::new("native_catalog_identity").await else {
        return;
    };
    let p = &db.pool;
    let mut a = item("10", "movie", "a", Some(1));
    a.imdb = Some("tt11".into());
    let mut bridge = item("11", "movie", "b", None);
    bridge.imdb = a.imdb.clone();
    bridge.tvdb = Some(11);
    let mut conflict = item("12", "movie", "c", Some(2));
    conflict.tvdb = bridge.tvdb;
    let show = item("20", "show", "plex-shows", Some(111));
    let first = listing(p, "plex", &[a, bridge, conflict, show.clone()], true).await;
    assert_eq!((first.matched, first.added.len()), (1, 1));
    let id = first.added[0].id;
    // Sonarr can adopt a previously TMDB-only show under its TVDB canonical key.
    assert_eq!(manager(p, 111, 777).await, id);
    let mut with_tvdb = show.clone();
    with_tvdb.tvdb = Some(777);
    assert_eq!(
        listing(p, "plex", std::slice::from_ref(&with_tvdb), true)
            .await
            .matched,
        1
    );
    let facts:(String,String,i32,i32,bool,String)=sqlx::query_as("SELECT t.ext_key,t.title,t.year,te.file_count,te.monitored,te.profile FROM titles t JOIN title_engines te ON te.title_id=t.id WHERE t.id=$1").bind(id).fetch_one(p).await.unwrap();
    assert_eq!(
        facts,
        (
            "show:tvdb:777".into(),
            "Manager metadata".into(),
            2018,
            5,
            true,
            "Selected".into()
        )
    );
    assert!(listing(p, "plex", &[], true).await.removed.is_empty());
    assert_eq!(
        listing(p, "plex", std::slice::from_ref(&with_tvdb), true)
            .await
            .matched,
        1
    );
    // A contradictory manager replacement must immediately lose the earlier item's evidence.
    assert_eq!(manager(p, 222, 777).await, id);
    let evidence: i64 = sqlx::query_scalar("SELECT count(*) FROM title_server WHERE title_id=$1")
        .bind(id)
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(evidence, 0);
    assert_eq!(listing(p, "plex", &[with_tvdb], true).await.matched, 0);
    // A native-only record with a shared TMDB id and a contradicting canonical TVDB id is taken
    // by the manager under its key and ids, keeping its id; the Plex row the manager's ids
    // contradict is detached, leaving one navigable show.
    let mut native_only = item("49", "show", "plex-shows", Some(499));
    native_only.tvdb = Some(700);
    let first = listing(p, "plex", &[native_only], true).await;
    assert_eq!(first.added.len(), 1);
    let replacing = manager(p, 499, 701).await;
    assert_eq!(first.added[0].id, replacing);
    let taken: (String, Option<i64>, i64) = sqlx::query_as(
        "SELECT ext_key, tvdb_id, (SELECT count(*) FROM title_server WHERE title_id = $1)
         FROM titles WHERE id = $1",
    )
    .bind(replacing)
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(taken, ("show:tvdb:701".into(), Some(701), 0));
    let canonicals: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM titles WHERE kind='show' AND tmdb_id=499")
            .fetch_all(p)
            .await
            .unwrap();
    assert_eq!(canonicals, vec![replacing]);
    // Two existing candidates that match different providers do not win by row order.
    sqlx::query("INSERT INTO titles(ext_key,kind,tmdb_id,imdb_id,title,sort_title) VALUES ('fixture:a','movie',500,NULL,'A','a'),('fixture:b','movie',NULL,'tt500','B','b')").execute(p).await.unwrap();
    let mut ambiguous = item("31", "movie", "plex", Some(500));
    ambiguous.imdb = Some("tt500".into());
    assert_eq!(listing(p, "plex", &[ambiguous], true).await.matched, 0);
    db.drop_db().await;
}

#[tokio::test]
async fn an_item_listing_two_ids_for_a_provider_only_links_one_title_on_its_own() {
    use singularr_sdk::kinds::ListedIds;
    let Some(db) = TestDb::new("native_catalog_listed_ids").await else {
        return;
    };
    let p = &db.pool;
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,tvdb_id,imdb_id,title,sort_title) VALUES
         ('movie:tmdb:1002','movie',1002,NULL,'tt1001','Merged','merged'),
         ('movie:tmdb:2002','movie',2002,NULL,'tt2001','Kept','kept'),
         ('movie:tmdb:3002','movie',3002,NULL,'tt3001','Elsewhere','elsewhere'),
         ('show:tvdb:7001','show',7000,7001,NULL,'Series','series'),
         ('show:tvdb:7101','show',NULL,7101,'tt7100','Other series','other series'),
         ('movie:imdb:tt8001','movie',NULL,NULL,'tt8001','By IMDb','by imdb'),
         ('movie:tmdb:9302','movie',9302,NULL,NULL,'Shared','shared')",
    )
    .execute(p)
    .await
    .unwrap();
    let listed = |key: &str, kind: &str, imdb: Option<&str>, ids: ListedIds| {
        let mut row = item(key, kind, "plex-main", None);
        row.imdb = imdb.map(str::to_owned);
        row.listed = ids;
        row
    };
    let tmdbs = |ids: Vec<i64>| ListedIds {
        tmdb: ids,
        ..Default::default()
    };
    let tvdbs = |ids: Vec<i64>| ListedIds {
        tvdb: ids,
        ..Default::default()
    };
    let imdbs = |ids: &[&str]| ListedIds {
        imdb: ids.iter().map(|id| id.to_string()).collect(),
        ..Default::default()
    };
    // The catalog holds one of the listed ids: that title, found by the IMDb id or by a listed id
    // alone, for listed TMDB, TVDB and IMDb ids.
    let merged = listed("10", "movie", Some("tt1001"), tmdbs(vec![1002, 1003]));
    let by_list = listed("11", "movie", None, tmdbs(vec![1002, 5000]));
    let series = listed("70", "show", None, tvdbs(vec![7001, 7002]));
    let by_imdb = listed("80", "movie", None, imdbs(&["tt8001", "tt8002"]));
    // The title found holds another id of the listed provider: it is not taken.
    let contradicted = listed("20", "movie", Some("tt3001"), tmdbs(vec![3003, 3004]));
    let other_series = listed("71", "show", Some("tt7100"), tvdbs(vec![7102, 7103]));
    let mut other_imdb = listed("81", "movie", None, imdbs(&["tt2005", "tt2006"]));
    other_imdb.tmdb = Some(2002);
    // No title found: nothing is introduced, even on the Native path and with a single TMDB id.
    let unknown = listed("30", "movie", None, tmdbs(vec![4001, 4002]));
    let mut lone = listed("50", "movie", None, tvdbs(vec![1, 2]));
    lone.tmdb = Some(6001);
    // Invalid IMDb ids are no ids: an ordinary item, which the Native path introduces.
    let mut invalid = listed("60", "movie", None, imdbs(&["", "tt0"]));
    invalid.tmdb = Some(9001);
    // A plain item and an item with listed ids share an IMDb id and contradict each other's
    // TMDB id. The one with listed ids stands alone: the plain item still takes its title.
    let mut kept = item("40", "movie", "plex-main", Some(2002));
    kept.imdb = Some("tt2001".into());
    let mut spoiler = listed("41", "movie", Some("tt2001"), tvdbs(vec![1, 2]));
    spoiler.tmdb = Some(2099);
    let rows = [
        merged.clone(),
        by_list,
        series,
        by_imdb,
        contradicted,
        other_series,
        other_imdb,
        unknown,
        lone,
        invalid,
        kept,
        spoiler,
    ];
    let report = listing(p, "plex", &rows, true).await;
    assert_eq!((report.matched, report.added.len()), (6, 1));
    // Only the plain item refreshes its title: an item with listed ids only links.
    let updated: Vec<&str> = report.updated.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(updated, vec!["The movie 40"]);
    let linked: Vec<(String, String)> = sqlx::query_as(
        "SELECT ts.rating_key, t.ext_key FROM title_server ts
         JOIN titles t ON t.id = ts.title_id ORDER BY 1",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(
        linked,
        vec![
            ("10".into(), "movie:tmdb:1002".into()),
            ("11".into(), "movie:tmdb:1002".into()),
            ("40".into(), "movie:tmdb:2002".into()),
            ("60".into(), "movie:tmdb:9001".into()),
            ("70".into(), "show:tvdb:7001".into()),
            ("80".into(), "movie:imdb:tt8001".into())
        ]
    );
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM titles WHERE ext_key IN
         ('movie:tmdb:1002','show:tvdb:7001','movie:imdb:tt8001') ORDER BY ext_key",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(names, vec!["By IMDb", "Merged", "Series"]);
    let titles: i64 = sqlx::query_scalar("SELECT count(*) FROM titles")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(titles, 8);
    // The same listing again changes nothing.
    let again = listing(p, "plex", &rows, true).await;
    let changes = again.added.len() + again.updated.len() + again.removed.len();
    assert_eq!((again.matched, changes), (6, 0));
    // An item with listed ids never fills in a title's ids, so it cannot take the title from a
    // plain item listed after it: the plain item still links and fills in the IMDb id. At the
    // next pass the item with listed ids, which says another IMDb id, no longer links.
    let shared = listed("90", "movie", Some("tt9301"), tmdbs(vec![9301, 9302]));
    let mut plain = item("91", "movie", "plex-main", Some(9302));
    plain.imdb = Some("tt9302".into());
    let pair = [shared, plain];
    assert_eq!(listing(p, "shared", &pair, true).await.matched, 2);
    let imdb: Option<String> = sqlx::query_scalar("SELECT imdb_id FROM titles WHERE tmdb_id=9302")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(imdb.as_deref(), Some("tt9302"));
    assert_eq!(listing(p, "shared", &pair, true).await.matched, 1);
    // Both listed TMDB ids in the catalog: two candidates, and neither is taken.
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
         VALUES ('movie:tmdb:1003','movie',1003,'Other','other')",
    )
    .execute(p)
    .await
    .unwrap();
    assert_eq!(listing(p, "other", &[merged], false).await.matched, 0);
    db.drop_db().await;
}

#[tokio::test]
async fn native_catalog_pruning_retires_only_records_whose_last_owner_went() {
    let Some(db) = TestDb::new("native_catalog_pruning").await else {
        return;
    };
    let pool = &db.pool;
    let held = item("33", "show", "plex-shows", Some(111));
    let report = listing(pool, "plex", std::slice::from_ref(&held), true).await;
    let id = report.added[0].id;
    assert_eq!(manager(pool, 111, 777).await, id);
    // A pre-existing row that had no relationship to either removed integration is untouched.
    sqlx::query("INSERT INTO titles(ext_key,kind,title,sort_title) VALUES ('unrelated','show','Catalog record','catalog record')").execute(pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let pruned = store::prune_engines(&mut tx, &["plex".into()])
        .await
        .unwrap();
    assert_eq!((pruned.title_links, pruned.titles), (1, 0));
    assert_eq!(store::links_left(&mut tx, id).await.unwrap(), 1);
    tx.commit().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let pruned = store::prune_engines(&mut tx, &["other".into()])
        .await
        .unwrap();
    assert_eq!(pruned.titles, 1);
    tx.commit().await.unwrap();
    let keys: Vec<String> = sqlx::query_scalar("SELECT ext_key FROM titles")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(keys, vec!["unrelated".to_owned()]);
    db.drop_db().await;
}

#[tokio::test]
async fn native_poster_uses_current_typed_holdings_and_preserves_existing_artwork() {
    use super::{
        Area, Body, Grant, Journal, Method, PLEX, Recorded, Request, ServiceExt, StatusCode,
        get_ok, granted, routes, state_on, table_rows,
    };
    use singularr::metadata::records::title_path;
    let Some(db) = TestDb::new("native_poster").await else {
        return;
    };
    let pool = &db.pool;
    let movie = item("100", "movie", "plex-1", Some(42));
    let show = item("200", "show", "plex-2", Some(42));
    let mut edition = movie.clone();
    edition.rating_key = "101".into();
    edition.library_id = "plex-3".into();
    listing(pool, "plex", &[movie.clone(), edition, show.clone()], true).await;
    listing(pool, "offline", std::slice::from_ref(&movie), true).await;
    let first = store::native_poster_sources(
        pool,
        TitleKind::Movie,
        42,
        &["plex".into(), "offline".into()],
    )
    .await
    .unwrap();
    assert_eq!(
        first,
        vec![
            ("offline".into(), "100".into()),
            ("plex".into(), "100".into()),
            ("plex".into(), "101".into())
        ]
    );
    let recorded = Recorded::new();
    let png = include_bytes!("../fixtures/native_poster.png");
    recorded.answer_with(
        Method::Get,
        "%2F100%2Fthumb",
        200,
        "not an image",
        &[("content-type", "image/png")],
    );
    recorded.answer_bytes_with(
        Method::Get,
        "%2F101%2Fthumb",
        200,
        png,
        &[("content-type", "image/png")],
    );
    recorded.answer_with(
        Method::Get,
        "%2F200%2Fthumb",
        200,
        "invalid",
        &[("content-type", "text/plain")],
    );
    let new_state = || {
        state_on(
            pool,
            Journal::new(),
            &[("PLEX_URL", PLEX), ("PLEX_TOKEN", "fixture-token")],
            recorded.clone(),
        )
    };
    let state = new_state();
    let app = || routes::router(state.clone());
    let uri = "/api/v1/library/posters/movie/42";
    let show_uri = "/api/v1/library/posters/show/42";
    let owner = |url: &str| {
        Request::builder()
            .uri(url)
            .header("x-auth-request-email", "owner@example.com")
            .body(Body::empty())
            .unwrap()
    };
    let res = app()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let (read_only, _) = granted(&state, "ordinary read", Vec::new()).await;
    let key_request = |credential: &str| {
        Request::builder()
            .uri(uri)
            .header("authorization", credential)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app()
            .oneshot(key_request(&read_only))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert!(recorded.calls_sent().is_empty());
    let (library, _) = granted(
        &state,
        "artwork reader",
        vec![Grant::only(Area::Library, &[])],
    )
    .await;
    assert_eq!(
        app().oneshot(key_request(&library)).await.unwrap().status(),
        StatusCode::OK
    );
    let res = app().oneshot(owner(uri)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["cache-control"], "private, no-store");
    assert_eq!(
        axum::body::to_bytes(res.into_body(), 4096)
            .await
            .unwrap()
            .as_ref(),
        png
    );
    let res = app().oneshot(owner(show_uri)).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    let error = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
    let error = std::str::from_utf8(&error).unwrap();
    assert!(
        !error.contains(PLEX)
            && !error.contains("fixture-token")
            && !error.contains("/library/metadata/")
    );
    let patch = |kind: &str| format!("/api/v1/library/{kind}s");
    let movies = get_ok(&app(), &patch("movie")).await;
    let shows = get_ok(&app(), &patch("show")).await;
    assert_eq!(table_rows(&movies)[0]["poster"], uri);
    assert_eq!(table_rows(&shows)[0]["poster"], show_uri);
    for (kind, expected) in [("movie", uri), ("show", show_uri)] {
        let page = get_ok(&app(), &format!("/api/v1/titles?kind={kind}")).await;
        assert!(page["items"][0]["poster_url"].is_null());
        assert_eq!(page["items"][0]["resolved_poster_url"], expected);
    }
    let cache = format!("{}&language=fr-FR", title_path(TitleKind::Show, 42));
    singularr::metadata::store::put(
        pool,
        &cache,
        Some(&serde_json::json!({"id":42,"name":"Series","poster_path":"/provider.jpg"})),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE titles SET poster_url='https://image.tmdb.org/t/p/original/manager.jpg' WHERE kind='movie'").execute(pool).await.unwrap();
    // A fresh read after the library table's 30-second response cache expires.
    let refreshed = routes::router(new_state());
    assert_eq!(
        table_rows(&get_ok(&refreshed, &patch("movie")).await)[0]["poster"],
        "/manager.jpg"
    );
    assert_eq!(
        table_rows(&get_ok(&refreshed, &patch("show")).await)[0]["poster"],
        "/provider.jpg"
    );
    let catalog = get_ok(&refreshed, "/api/v1/titles?kind=movie").await;
    assert_eq!(
        catalog["items"][0]["poster_url"],
        catalog["items"][0]["resolved_poster_url"]
    );
    let catalog = get_ok(&refreshed, "/api/v1/titles?kind=show").await;
    assert!(catalog["items"][0]["poster_url"].is_null());
    assert_eq!(
        catalog["items"][0]["resolved_poster_url"],
        "https://image.tmdb.org/t/p/w342/provider.jpg"
    );
    listing(pool, "plex", &[show], true).await;
    sqlx::query("UPDATE titles SET poster_url=NULL WHERE kind='movie'")
        .execute(pool)
        .await
        .unwrap();
    let disconnected = get_ok(&refreshed, "/api/v1/titles?kind=movie").await;
    assert!(
        disconnected["items"][0]
            .get("resolved_poster_url")
            .is_none()
    );
    let calls = recorded.calls_sent().len();
    let res = app().oneshot(owner(uri)).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        recorded.calls_sent().len(),
        calls,
        "the remaining disconnected source cannot supply a poster"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn opening_movie_window_matches_the_full_title_order_and_total() {
    use super::{Journal, Recorded, get_ok, routes, state_on, table_rows};
    let Some(db) = TestDb::new("movie_window").await else {
        return;
    };
    let pool = &db.pool;
    let app = || routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));
    let first = "/api/v1/library/movies?posters=true&firstPage=true";
    let empty = get_ok(&app(), first).await;
    assert_eq!(empty["total"], 0);
    assert!(table_rows(&empty).is_empty());

    sqlx::query(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title)
        SELECT 'series:' || n, 'movie', n, 'The Reel ' || n, lpad((99-n)::text,2,'0')
        FROM generate_series(1,30) n",
    )
    .execute(pool)
    .await
    .unwrap();
    for (id, name, provider_sort) in [
        (41, "2", "z"),
        (42, "A 10", "y"),
        (43, "“The Écho", "b"),
        (44, "An Echo", "a"),
        (45, "!!!", "0"),
        (46, "Reel 020", "00"),
    ] {
        sqlx::query(
            "INSERT INTO titles (ext_key,kind,tmdb_id,title,sort_title)
            VALUES ($1,'movie',$2,$3,$4)",
        )
        .bind(format!("case:{id}"))
        .bind(i64::from(id))
        .bind(name)
        .bind(provider_sort)
        .execute(pool)
        .await
        .unwrap();
    }
    let app = app();
    let older = get_ok(&app, "/api/v1/library/movies?posters=true").await;
    let window = get_ok(&app, first).await;
    assert_eq!(table_rows(&older).len(), 36);
    assert!(older.get("total").is_none());
    assert_eq!(window["total"], 36);
    let expected: Vec<String> = [41, 42, 44, 43]
        .into_iter()
        .chain(1..20)
        .chain([46])
        .map(|id| format!("movie-{id}"))
        .collect();
    let rows = table_rows(&window);
    assert_eq!(
        rows.iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        expected
    );
    let mut full = table_rows(&get_ok(&app, "/api/v1/library/movies").await);
    full.sort_by_key(|r| r["titleRank"].as_i64().unwrap_or(i64::MAX));
    assert_eq!(
        full.iter()
            .take(24)
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(full.last().unwrap()["id"], "movie-45");
    db.drop_db().await;
}
