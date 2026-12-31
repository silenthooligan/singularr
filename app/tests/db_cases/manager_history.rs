//! A manager's history stays after the manager is removed (#728): its history job keeps a copy, the
//! History page reads it when the manager is gone.
use super::*;
use chrono::DateTime;
use serde_json::{Value, json};

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];

async fn run(pool: &PgPool, key: &'static str) {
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
fn answer(recorded: &Recorded, page: u32, size: u32, records: &[Value]) {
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

/// The page reads as many kept records of each manager as it reads of one that answers: a busy one
/// does not push the other's out.
#[tokio::test]
async fn every_removed_manager_has_its_newest_records() {
    let Some(t) = TestDb::new("history_each").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO manager_history (manager, record_id, at, kind, event, title, tmdb_id)
         SELECT 'radarr', n, now() - n * interval '1 minute', 'movie', 'grabbed', 'Fixture Film', 603
         FROM generate_series(1, 20) n;
         INSERT INTO manager_history (manager, record_id, at, kind, event, title, tmdb_id, season, episode)
         SELECT 'sonarr', n, now() - n * interval '1 day', 'show', 'grabbed', 'Fixture Show', 1396, 1, n
         FROM generate_series(1, 20) n;",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let rows = singularr::lifecycle::history::newest(&t.pool, 5)
        .await
        .unwrap();
    let seen: Vec<(&str, i64)> = rows
        .iter()
        .map(|k| (k.manager.as_str(), k.entry.id))
        .collect();
    let of = |manager: &'static str| (1..=5).map(move |n| (manager, n));
    let all: Vec<(&str, i64)> = of("radarr").chain(of("sonarr")).collect();
    assert_eq!(seen, all);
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
