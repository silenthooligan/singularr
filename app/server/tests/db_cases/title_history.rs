//! A title's history names, for each Native grab and import, the library, the revision, the
//! quality profile and the destination it used, as the grab and the import recorded them (GitHub
//! #20); after the library changed, each row says so, and a held import offers Use current
//! settings. The title record is TMDB's answer recorded here; the grab and the import are rows
//! written as the grab and the import pass write them.
use super::{Journal, Method, Recorded, StatusCode, TestDb, call, routes, state_on};
use serde_json::{Value, json};
use sqlx::PgPool;

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];
const FILM: &str = "Fixture.Film.1999.1080p.WEB-DL.DDP5.1.H.264-GRP";
/// The download the grab named, and another of the title no grab names.
const NAMED: &str = "AAAA1111";
const OTHER: &str = "BBBB2222";
const FOLDER: &str = "/media/movies/Films/Fixture Film (1999) {tmdb-4242}";

/// A Native library of movies, its one destination below `/media/movies`.
fn films(relative: &str) -> Value {
    json!({"kind": "movie",
        "choices": {"displayName": "Films", "mode": "native", "manager": null,
                    "profile": "movies-hd", "visible": true},
        "destinations": [{"root": "/media/movies", "relative": relative}],
        "plexSource": {"source": "plex", "machine": "m1", "section": "films", "kind": "movie"}})
}

async fn run(pool: &PgPool, sql: &'static str) {
    sqlx::raw_sql(sql).execute(pool).await.unwrap();
}

/// The title in the catalog, the library at revision 1, a confirmed grab under it that named its
/// download, and that download's import waiting at `named` with its file's destination. The
/// journal lists the download added twice over: the grab's, and another one no grab names.
async fn setup(pool: &PgPool) -> (i64, i64, i64) {
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         VALUES ('movie:4242', 'movie', 4242, 'Fixture Film', 'fixture film', 1999)
         RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO defined_libraries (id, creation_key, definition) VALUES ('films', 'films', $1)")
        .bind(films("Films"))
        .execute(pool)
        .await
        .unwrap();
    let act: i64 = sqlx::query_scalar(
        "INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state,
                           actor, kind)
         VALUES ('qbittorrent', 'grab', 'grab-title-history', 'h', '{}', 'confirmed',
                 'user:owner@example.com', 'client')
         RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind,
             tmdb_id, title_id, title, year, profile, source, indexer_id, indexer, release_key,
             release, protocol, client, category, mark, download_id, searched_at, verdict)
         VALUES ($1, 'films', 1, 'Films', 'movie', 4242, $2, 'Fixture Film', 1999, 'movies-hd',
             'feed-x', 1, 'Torrents', 'r1', $3, 'torrent', 'qbittorrent', 'movies',
             'singularr-0000000000000000', $4, now(), 'accepted')",
    )
    .bind(act)
    .bind(title)
    .bind(FILM)
    .bind(NAMED)
    .execute(pool)
    .await
    .unwrap();
    let import: i64 = sqlx::query_scalar(
        "INSERT INTO native_imports (grab_act_id, client, download_id, library_id,
             library_revision, kind, tmdb_id, title_id, title, year, profile, release, protocol,
             state, wait_class, wait_reason, waiting_since)
         VALUES ($1, 'qbittorrent', $2, 'films', 1, 'movie', 4242, $3, 'Fixture Film', 1999,
             'movies-hd', $4, 'torrent', 'named', 'no_placement_worker',
             'Needs the library placement worker', now())
         RETURNING id",
    )
    .bind(act)
    .bind(NAMED)
    .bind(title)
    .bind(FILM)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_import_files (import_id, ordinal, relative, source, size_bytes, kind,
             state, destination)
         VALUES ($1, 1, $2, $3, 1000, 'video', 'named', $4)",
    )
    .bind(import)
    .bind(format!("{FILM}.mkv"))
    .bind(format!("/downloads/{FILM}/{FILM}.mkv"))
    .bind(format!("{FOLDER}/Fixture Film (1999) {{tmdb-4242}}.mkv"))
    .execute(pool)
    .await
    .unwrap();
    for hash in [NAMED, OTHER] {
        sqlx::query(
            "INSERT INTO events (kind, subject_type, subject_id, actor, body)
             VALUES ('download_added', 'download', $1, 'sync:qbittorrent', $2)",
        )
        .bind(hash)
        .bind(
            json!({"hash": hash, "client": "qbittorrent", "name": format!("{hash} release"),
                     "title_id": title}),
        )
        .execute(pool)
        .await
        .unwrap();
    }
    (title, act, import)
}

/// The title's history as the title record answers it.
async fn history(app: &axum::Router) -> Vec<Value> {
    let (status, _, record) = call(
        app,
        "GET",
        "/api/v1/metadata/titles/movie/4242",
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{record}");
    record["history"].as_array().unwrap().clone()
}

/// The one row of a Native grab or import in a history.
fn native<'a>(rows: &'a [Value], kind: &str) -> &'a Value {
    let found: Vec<&Value> = rows
        .iter()
        .filter(|r| r["native"]["kind"] == kind)
        .collect();
    assert_eq!(found.len(), 1, "{rows:?}");
    found[0]
}

#[tokio::test]
async fn a_grab_and_an_import_name_the_library_setup_they_used() {
    let Some(db) = TestDb::new("title_history_setup").await else {
        return;
    };
    let pool = &db.pool;
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/4242?",
        200,
        &json!({"id": 4242, "title": "Fixture Film", "release_date": "1999-05-01",
                "imdb_id": "tt0004242", "original_language": "en"})
        .to_string(),
    );
    let st = state_on(
        pool,
        Journal::new(),
        &[("SINGULARR_TMDB_TOKEN", "test-token")],
        recorded,
    );
    let app = routes::router(st.clone());
    let (_, act, import) = setup(pool).await;

    // As recorded: the library and its name, the revision, the quality profile by its name, and
    // where each goes: the grab to the library's folders at its revision, the import to its
    // file's folder. Nothing changed since.
    let rows = history(&app).await;
    let grab = native(&rows, "grab");
    assert_eq!(
        (&grab["event"], &grab["detail"], &grab["native"]["id"]),
        (&json!("grabbed"), &json!(FILM), &json!(act)),
        "{grab}"
    );
    let used = |row: &Value| {
        let n = &row["native"];
        (
            n["library"].clone(),
            n["libraryName"].clone(),
            n["revision"].clone(),
            n["current"].clone(),
            n["profile"].clone(),
        )
    };
    // The profile recorded as `movies-hd`, by its name in the built-in policy.
    let recorded_setup = (
        json!("films"),
        json!("Films"),
        json!(1),
        json!(1),
        json!("Movies HD"),
    );
    assert_eq!(used(grab), recorded_setup, "{grab}");
    assert_eq!(
        grab["native"]["destination"],
        json!(["/media/movies/Films"])
    );
    assert_eq!(grab["native"]["changed"], Value::Null, "{grab}");
    let imported = native(&rows, "import");
    assert_eq!(
        (&imported["event"], &imported["native"]["id"]),
        (&json!("waiting"), &json!(import)),
        "{imported}"
    );
    assert_eq!(used(imported), recorded_setup, "{imported}");
    assert_eq!(imported["native"]["destination"], json!([FOLDER]));
    assert_eq!(imported["native"]["changed"], Value::Null);
    assert_eq!(imported["native"]["actions"], json!([]), "{imported}");
    // The grab's row stands for its download: the journal's line of the same download is not a
    // second grab. The other download's line stays.
    let grabbed: Vec<&Value> = rows.iter().filter(|r| r["event"] == "grabbed").collect();
    assert_eq!(grabbed.len(), 2, "{rows:?}");
    assert!(
        grabbed
            .iter()
            .any(|r| r["detail"] == format!("{OTHER} release")),
        "{rows:?}"
    );

    // The library edited: revision 2 puts it in another folder. Each row keeps what it used and
    // says the library changed; the held import offers Use current settings.
    sqlx::query("UPDATE defined_libraries SET definition = $1, revision = revision + 1")
        .bind(films("Films 2"))
        .execute(pool)
        .await
        .unwrap();
    let rows = history(&app).await;
    let changed = json!("Library changed: revision 2 now");
    for kind in ["grab", "import"] {
        let row = native(&rows, kind);
        assert_eq!(
            (&row["native"]["revision"], &row["native"]["current"]),
            (&json!(1), &json!(2)),
            "{row}"
        );
        assert_eq!(row["native"]["changed"], changed, "{row}");
    }
    assert_eq!(
        native(&rows, "grab")["native"]["destination"],
        json!(["/media/movies/Films"])
    );
    assert_eq!(
        native(&rows, "import")["native"]["actions"],
        json!(["use-current"])
    );

    // Finished, the import only says it: no action is offered.
    run(
        pool,
        "UPDATE native_imports SET state = 'cancelled', closed_at = now(),
             closed_why = 'Canceled', wait_class = NULL, wait_reason = NULL",
    )
    .await;
    let rows = history(&app).await;
    let closed = native(&rows, "import");
    assert_eq!(closed["event"], "canceled", "{closed}");
    assert_eq!(closed["native"]["changed"], changed, "{closed}");
    assert_eq!(closed["native"]["actions"], json!([]), "{closed}");

    // Archived, the library says so in place of its revision.
    run(
        pool,
        "UPDATE defined_libraries SET archived = true, revision = revision + 1",
    )
    .await;
    let rows = history(&app).await;
    assert_eq!(
        native(&rows, "grab")["native"]["changed"],
        "Library archived"
    );
    db.drop_db().await;
}
