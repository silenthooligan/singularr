//! A manager's history stays after the manager is removed (#728): its history job keeps a copy, the
//! History page reads it when the manager is gone.
use super::*;
use chrono::DateTime;
use serde_json::{Value, json};

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];

pub(super) async fn run(pool: &PgPool, key: &'static str) {
    let ended = runtime::run_and_wait(pool, key, json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(ended.ok(), "{key}: {ended:?}");
}

/// One record as Radarr answers it. `n` counts up with the time.
fn grabbed(n: i64, movie: i64) -> Value {
    let at = DateTime::from_timestamp(1_790_000_000 + n * 60, 0).unwrap();
    json!({"id": n, "movieId": movie, "sourceTitle": format!("Fixture.{n}.1080p.WEB-DL-GRP"),
        "quality": {"quality": {"name": "WEBDL-1080p"}}, "date": at.to_rfc3339(),
        "eventType": "grabbed", "data": {"indexer": "An Indexer", "size": "1000"}})
}

/// Radarr answers this page of its history.
pub(super) fn answer(recorded: &Recorded, page: u32, size: u32, records: &[Value]) {
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/history?page={page}&pageSize={size}&sortKey=date"),
        200,
        &json!({"page": page, "pageSize": size, "totalRecords": 900, "records": records})
            .to_string(),
    );
}

fn asked(recorded: &Recorded, page: u32, size: u32) -> usize {
    let part = format!("/history?page={page}&pageSize={size}&sortKey=date");
    let urls = recorded.urls_seen();
    urls.iter().filter(|u| u.contains(&part)).count()
}

async fn shown(st: AppState) -> Vec<Value> {
    let app = routes::router(st);
    let (status, _, body) = call(&app, "GET", "/api/v1/activity/history", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["history"].as_array().unwrap().clone()
}

async fn kept(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM manager_history")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A file its manager has no release name for gets the one the history names, by the file's name or
/// its size.
#[tokio::test]
async fn the_history_names_the_release_of_a_file() {
    let Some(t) = TestDb::new("history_names").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let with = [
        ("RADARR_API_KEY", "test-key"),
        ("SINGULARR_SYNC_JITTER_SECS", "0"),
    ];
    let st = state_on(&t.pool, Journal::new(), &with, recorded.clone());
    let (jobs, sync) = start_sync_jobs(&st).await;
    run(&t.pool, "radarr:titles").await;
    sqlx::query("UPDATE copies SET scene_name=NULL, original_path=NULL")
        .execute(&t.pool)
        .await
        .unwrap();
    let files: Vec<(i64, i64, String, i64)> = sqlx::query_as(
        "SELECT c.title_id, c.engine_title_id, regexp_replace(c.relative_path,'^.*/',''), c.size_bytes
           FROM copies c JOIN titles t ON t.id=c.title_id
          WHERE c.engine='radarr' AND t.tmdb_id IS NOT NULL ORDER BY c.id LIMIT 2",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(files.len(), 2);
    let import = |n: i64, movie: i64, release: &str, path: &str, size: i64| {
        let at = DateTime::from_timestamp(1_790_000_000 + n * 60, 0).unwrap();
        json!({"id": n, "movieId": movie, "sourceTitle": release,
            "quality": {"quality": {"name": "WEBDL-1080p"}}, "date": at.to_rfc3339(),
            "eventType": "downloadFolderImported",
            "data": {"size": size.to_string(), "importedPath": format!("/movies/A Film/{path}")}})
    };
    let (by_name, by_size) = (
        "A.Film.2011.1080p.ATVP.WEB-DL.x265-GRP",
        "A.Film.2012.1080p.NF.WEB-DL.x265-GRP",
    );
    let records = [
        import(8, files[1].1, by_size, "Another name.mkv", files[1].3),
        import(7, files[0].1, by_name, &files[0].2, files[0].3 + 1),
        import(6, files[0].1, "8d1f5c0e2b", "Older.mkv", 5),
    ];
    for (page, size) in [(1, 500), (1, 100)] {
        answer(&recorded, page, size, &records);
    }
    run(&t.pool, "radarr:history").await;
    jobs.stop().await;
    sync.stop();
    // An encode of the library's own file, and a name that says nothing, give none.
    for release in [
        "A Film (2012) {tmdb-1} [WEBDL-1080p][HEVC]-[GRP]",
        "8d1f5c0e2b",
    ] {
        sqlx::query("DELETE FROM file_releases")
            .execute(&t.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE manager_history SET release=$1 WHERE record_id=8")
            .bind(release)
            .execute(&t.pool)
            .await
            .unwrap();
        let named = singularr::catalog::origins::keep_names(&t.pool, "radarr").await;
        assert_eq!(named.unwrap(), 1, "{release}");
    }
    sqlx::query("UPDATE manager_history SET release=$1 WHERE record_id=8")
        .bind(by_size)
        .execute(&t.pool)
        .await
        .unwrap();
    let again = async || singularr::catalog::origins::keep_names(&t.pool, "radarr").await;
    assert_eq!(
        (again().await.unwrap(), again().await.unwrap()),
        (1, 0),
        "only what is new is written"
    );
    let ids: Vec<i64> = files.iter().map(|f| f.0).collect();
    let mut conn = t.pool.acquire().await.unwrap();
    let known = singularr::catalog::file_releases::of_titles(&mut conn, &ids)
        .await
        .unwrap();
    let scene = |n: usize| known[&files[n].0][&files[n].2].scene_name.clone();
    assert_eq!(
        (scene(0).as_deref(), scene(1).as_deref()),
        (Some(by_name), Some(by_size))
    );
    drop(conn);
    t.drop_db().await;
}

/// With the manager gone the page lists the same records: the titles, the upgrade as one row, the
/// times and the sizes. A title that left the catalog keeps its name and its link.
#[tokio::test]
async fn a_removed_managers_history_is_still_listed() {
    let Some(t) = TestDb::new("history_kept").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    for size in [500, 100] {
        recorded.answer(
            Method::Get,
            &format!("{RADARR}/api/v3/history?page=1&pageSize={size}&sortKey=date"),
            200,
            &fixture("radarr_history_all.json"),
        );
    }
    let with = [
        ("RADARR_API_KEY", "test-key"),
        ("SINGULARR_SYNC_JITTER_SECS", "0"),
    ];
    let st = state_on(&t.pool, Journal::new(), &with, recorded.clone());
    let (jobs, sync) = start_sync_jobs(&st).await;
    run(&t.pool, "radarr:titles").await;
    run(&t.pool, "radarr:history").await;
    jobs.stop().await;
    sync.stop();
    assert_eq!(kept(&t.pool).await, 5, "every kind of record is kept");
    let live = shown(st).await;
    assert_eq!(live.len(), 3, "{live:?}");

    // Radarr is removed: at the next start its claims and markers go, its history stays.
    claims::keep_managers(&t.pool, &[]).await.unwrap();
    let alone = || state_on(&t.pool, Journal::new(), &[], Recorded::new());
    assert_eq!(shown(alone()).await, live);

    // Its titles leave the catalog with it.
    sqlx::raw_sql("DELETE FROM titles")
        .execute(&t.pool)
        .await
        .unwrap();
    let rows = shown(alone()).await;
    let titles = |rows: &[Value]| -> Vec<Value> {
        rows.iter()
            .map(|r| {
                let of = &r["title"];
                json!([r["id"], r["event"], of["id"], of["title"], of["year"]])
            })
            .collect()
    };
    assert_eq!(titles(&rows), titles(&live));
    assert!(
        rows.iter()
            .any(|r| r["title"]["id"] == "movie-673" && r["event"] == "upgraded"),
        "{rows:?}"
    );
    t.drop_db().await;
}

/// The page goes on to the oldest kept record of each manager, in the order of their times: a busy
/// one does not push the other's out. An upgrade is one row wherever a page ends.
#[tokio::test]
async fn the_pages_go_on_to_the_oldest_record_of_every_manager() {
    let Some(t) = TestDb::new("history_each").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO manager_history (manager, record_id, at, kind, event, title, tmdb_id)
         SELECT 'radarr', n, now() - n * interval '1 minute', 'movie', 'grabbed', 'Fixture Film', 603
         FROM generate_series(1, 20) n;
         INSERT INTO manager_history (manager, record_id, at, kind, event, title, tmdb_id, season, episode)
         SELECT 'sonarr', n, now() - n * interval '1 day', 'show', 'grabbed', 'Fixture Show', 1396, 1, n
         FROM generate_series(1, 20) n;
         INSERT INTO manager_history (manager, record_id, at, kind, event, engine_title_id, title,
                 season, episode, quality, reason)
         SELECT 'sonarr', 100 + 2 * n + d, now() - n * interval '1 day' - interval '1 hour'
                    + (1 - d) * interval '5 seconds', 'show',
                CASE d WHEN 0 THEN 'downloadFolderImported' ELSE 'episodeFileDeleted' END, 7,
                'Fixture Show', 2, n, CASE d WHEN 0 THEN 'Bluray-1080p' ELSE 'HDTV-720p' END,
                CASE d WHEN 1 THEN 'Upgrade' END
         FROM generate_series(1, 5) n, generate_series(0, 1) d;
         -- Its file went and no better one came, and one of another episode did.
         INSERT INTO manager_history (manager, record_id, at, kind, event, engine_title_id, title,
                 season, episode, quality, reason)
         VALUES ('sonarr', 200, now() - interval '30 days', 'show', 'episodeFileDeleted', 7,
                 'Fixture Show', 3, 1, 'HDTV-720p', 'Upgrade'),
                ('sonarr', 201, now() - interval '30 days', 'show', 'downloadFolderImported', 7,
                 'Fixture Show', 3, 2, 'HDTV-720p', NULL),
                ('sonarr', 202, now() - interval '31 days', 'show', 'episodeFileRenamed', 7,
                 'Fixture Show', 3, 2, 'HDTV-720p', NULL);",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(state_on(&t.pool, Journal::new(), &[], Recorded::new()));
    let mut rows: Vec<Value> = Vec::new();
    let mut before = String::new();
    loop {
        let url = format!("/api/v1/activity/history?limit=3{before}");
        let (status, _, body) = call(&app, "GET", &url, OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        rows.extend(body["history"].as_array().unwrap().iter().cloned());
        let Some(next) = body["next"].as_str() else {
            break;
        };
        before = format!("&before={next}");
    }
    let of = |manager: &str, event: &str| {
        let id = format!("h-{manager}-");
        rows.iter()
            .filter(|r| r["id"].as_str().unwrap().starts_with(&id) && r["event"] == event)
            .count()
    };
    assert_eq!((of("radarr", "grabbed"), of("sonarr", "grabbed")), (20, 20));
    assert_eq!((of("sonarr", "upgraded"), of("sonarr", "imported")), (5, 1));
    assert_eq!((of("sonarr", "removed"), rows.len()), (1, 47));
    assert!(rows.iter().all(|r| r["by"] == "manager"));
    assert!(
        rows.iter()
            .filter(|r| r["event"] == "upgraded")
            .all(|r| r["from"] == "HDTV-720p" && r["quality"] == "Bluray-1080p"),
        "{rows:#?}"
    );
    let times: Vec<&str> = rows.iter().map(|r| r["at"].as_str().unwrap()).collect();
    assert!(times.is_sorted_by(|a, b| a >= b), "{times:?}");
    // One manager alone, by its id.
    let (_, _, body) = call(
        &app,
        "GET",
        "/api/v1/activity/history?by=radarr",
        OWNER,
        None,
    )
    .await;
    assert_eq!(body["history"].as_array().unwrap().len(), 20);
    t.drop_db().await;
}

/// The first read goes through all pages, also after a read that was cut short. A later one asks
/// for the newest records and stops where it knows them. A manager whose database was made anew
/// uses its numbers again: both records are kept, the page lists the one it has now.
#[tokio::test]
async fn a_history_is_read_whole_once_then_from_its_newest_record() {
    let Some(t) = TestDb::new("history_pages").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let all: Vec<Value> = (1..=503).rev().map(|n| grabbed(n, 2877)).collect();
    answer(&recorded, 1, 500, &all[..500]);
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/history?page=2&pageSize=500&sortKey=date"),
        400,
        "{}",
    );
    let with = [
        ("RADARR_API_KEY", "test-key"),
        ("SINGULARR_SYNC_JITTER_SECS", "0"),
    ];
    let st = state_on(&t.pool, Journal::new(), &with, recorded.clone());
    let (jobs, sync) = start_sync_jobs(&st).await;
    // The second page fails: the job still ends well, the first page is kept.
    run(&t.pool, "radarr:history").await;
    assert_eq!(kept(&t.pool).await, 500);
    answer(&recorded, 2, 500, &all[500..]);
    run(&t.pool, "radarr:history").await;
    assert_eq!(kept(&t.pool).await, 503);

    // Two more records: the newest page is enough. Of those kept before their titles were known,
    // the ones it reads again get theirs.
    run(&t.pool, "radarr:titles").await;
    sqlx::query("UPDATE manager_history SET tmdb_id = NULL, title = NULL, year = NULL")
        .execute(&t.pool)
        .await
        .unwrap();
    let newest: Vec<Value> = (406..=505).rev().map(|n| grabbed(n, 2877)).collect();
    answer(&recorded, 1, 100, &newest);
    let whole = asked(&recorded, 1, 500);
    run(&t.pool, "radarr:history").await;
    assert_eq!(kept(&t.pool).await, 505);
    assert_eq!(asked(&recorded, 2, 100), 0);
    assert_eq!(asked(&recorded, 1, 500), whole);
    let named: i64 =
        sqlx::query_scalar("SELECT count(*) FROM manager_history WHERE tmdb_id=333371")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(named, 100);

    // Its database is new: record 1 is another one.
    let mut anew = grabbed(1, 3001);
    anew["date"] = json!("2026-12-29T10:00:00Z");
    answer(&recorded, 1, 100, &[anew]);
    run(&t.pool, "radarr:history").await;
    assert_eq!(kept(&t.pool).await, 506);
    jobs.stop().await;
    sync.stop();
    claims::keep_managers(&t.pool, &[]).await.unwrap();
    let rows = shown(state_on(&t.pool, Journal::new(), &[], Recorded::new())).await;
    assert_eq!(rows.len(), 500);
    assert_eq!(rows[0]["id"], "h-radarr-1");
    assert_eq!(rows[0]["title"]["id"], "movie-673");
    let ids: HashSet<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), rows.len(), "each row has its own number");
    t.drop_db().await;
}
