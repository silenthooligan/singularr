//! The Requests page over a large seeded set: what its route answers and how long each read
//! behind it takes. The numbers are printed past the capture of a passing test, each line
//! starting `== requests-speed:`, so the gate's summary keeps them.
use super::{TestDb, state_on};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use sha2::{Digest, Sha256};
use singularr::api::routes;
use singularr::catalog::store as catalog_store;
use singularr::core::journal::Journal;
use singularr::core::outbound::recorded::Recorded;
use singularr::lifecycle::store as downloads_store;
use singularr::requests::store as requests_store;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::io::Write;
use std::time::Instant;
use tower::ServiceExt;

/// The seeded set: about as many requests as a server shared for some years holds.
const TITLES: i64 = 5000;
const REQUESTS: i64 = 1500;
const DOWNLOADS: i64 = 600;
/// Strings in a stored title answer beside its facts: a body of about 45 kB, kept out of line
/// as a provider's answer with its credits is.
const FILLER: i64 = 1200;

/// A line the gate's summary keeps.
fn report(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "== requests-speed: {line}");
}

async fn run(pool: &PgPool, what: &str, sql: String) {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await
        .unwrap_or_else(|e| panic!("seeding {what}: {e}"));
}

/// Titles (half movies, half shows) with their managers' rows, files, the media server's items
/// and ratings; requests on catalog titles and on titles outside it, in every status, some
/// asked twice; the people; downloads, some in motion or stuck on requested titles; and a
/// stored provider answer per requested title. Every time is fixed.
async fn seed(pool: &PgPool) {
    let half = TITLES / 2;
    run(
        pool,
        "libraries",
        "INSERT INTO libraries (id, name) VALUES ('speed-movies', 'Movies'), ('speed-shows', 'Shows')
         ON CONFLICT (id) DO NOTHING"
            .to_string(),
    )
    .await;
    run(
        pool,
        "titles",
        format!(
            "INSERT INTO titles (ext_key, kind, tmdb_id, tvdb_id, imdb_id, title, sort_title, year,
                                 poster_url, status, rating, imdb_rating, created_at, updated_at)
             SELECT CASE WHEN g <= {half} THEN 'movie:tmdb:' || (100000 + g)
                         ELSE 'show:tvdb:' || (300000 + g) END,
                    CASE WHEN g <= {half} THEN 'movie' ELSE 'show' END,
                    CASE WHEN g <= {half} THEN 100000 + g ELSE 200000 + g END,
                    CASE WHEN g > {half} THEN 300000 + g END,
                    'tt' || (7000000 + g),
                    'Catalog title ' || g,
                    'catalog title ' || lpad(g::text, 6, '0'),
                    1980 + g % 45,
                    CASE WHEN g % 7 = 0 THEN NULL
                         ELSE 'https://image.tmdb.org/t/p/original/catalog' || g || '.jpg' END,
                    'released',
                    1 + (g % 90) / 10.0,
                    1.5 + (g % 80) / 10.0,
                    timestamptz '2026-01-01 00:00:00+00', timestamptz '2026-01-01 00:00:00+00'
             FROM generate_series(1, {TITLES}) AS g
             ORDER BY g"
        ),
    )
    .await;
    run(
        pool,
        "title_engines",
        "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored, profile,
                                    lane, file_count, episode_count, total_episode_count,
                                    rating_sources, ratings_observed_at, updated_at)
         SELECT CASE t.kind WHEN 'movie' THEN 'radarr' ELSE 'sonarr' END, t.id, t.id,
                CASE t.kind WHEN 'movie' THEN 'speed-movies' ELSE 'speed-shows' END,
                true, 'HD-1080p', 'hd',
                CASE WHEN t.kind = 'show' THEN (t.id % 12)::int ELSE (t.id % 3 = 0)::int END,
                CASE WHEN t.kind = 'show' THEN 10 END,
                CASE WHEN t.kind = 'show' THEN 12 END,
                CASE WHEN t.id % 4 = 0 THEN jsonb_build_array(jsonb_build_object(
                         'source', 'metacritic', 'score', 40 + (t.id % 60), 'scale', 100,
                         'via', CASE t.kind WHEN 'movie' THEN 'radarr' ELSE 'sonarr' END))
                     ELSE '[]'::jsonb END,
                CASE WHEN t.id % 4 = 0 THEN timestamptz '2026-02-01 00:00:00+00' END,
                timestamptz '2026-01-01 00:00:00+00'
         FROM titles t"
            .to_string(),
    )
    .await;
    run(
        pool,
        "copies",
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, size_bytes, parsed, held,
                             season_number, episode_numbers, date_added, first_seen_at, updated_at)
         SELECT t.id, CASE t.kind WHEN 'movie' THEN 'speed-movies' ELSE 'speed-shows' END,
                CASE t.kind WHEN 'movie' THEN 'radarr' ELSE 'sonarr' END, t.id, t.id * 10 + n,
                'file-' || t.id || '-' || n || '.mkv',
                'Release.' || t.id || '.' || n || '.1080p.WEB-DL-GRP', 'scene',
                1000000000::bigint + t.id, '{}'::jsonb, '{}'::jsonb,
                CASE WHEN t.kind = 'show' THEN 1 END,
                CASE WHEN t.kind = 'show' THEN ARRAY[n] ELSE '{}'::integer[] END,
                timestamptz '2026-03-01 00:00:00+00', timestamptz '2026-03-01 00:00:00+00',
                timestamptz '2026-03-01 00:00:00+00'
         FROM titles t CROSS JOIN generate_series(1, 3) AS n
         WHERE (t.kind = 'movie' AND t.id % 3 = 0 AND n = 1) OR (t.kind = 'show' AND t.id % 2 = 0)"
            .to_string(),
    )
    .await;
    run(
        pool,
        "title_server",
        "INSERT INTO title_server (server, rating_key, title_id, critic_rating, critic_image,
                                   audience_rating, audience_image, plays, seen_at, server_kind,
                                   rating_sources, native_holding)
         SELECT 'plex', t.id::text, t.id,
                (t.id % 100) / 10.0,
                CASE WHEN t.id % 3 = 0 THEN 'rottentomatoes://image.rating.ripe'
                     WHEN t.id % 3 = 1 THEN 'rottentomatoes://image.rating.rotten'
                     ELSE 'imdb://image.rating' END,
                0.5 + (t.id % 90) / 10.0,
                CASE WHEN t.id % 4 = 1 THEN 'rottentomatoes://image.rating.upright'
                     ELSE 'themoviedb://image.rating' END,
                t.id % 5, timestamptz '2026-05-01 00:00:00+00', 'plex', '[]'::jsonb,
                t.id % 14 = 7
         FROM titles t WHERE t.id % 2 = 1"
            .to_string(),
    )
    .await;
    run(
        pool,
        "requests",
        format!(
            "WITH x AS (
                 SELECT g, CASE WHEN g % 25 = 0 THEN g - 6 ELSE g END AS base,
                        CASE WHEN g % 3 = 0 THEN 'show' ELSE 'movie' END AS kind
                 FROM generate_series(1, {REQUESTS}) AS g
             ), y AS (
                 SELECT x.g, x.kind,
                        CASE WHEN x.base % 10 = 7 THEN 900000 + x.base
                             WHEN x.kind = 'movie' THEN 100000 + x.base
                             ELSE 200000 + {half} + x.base END AS tmdb,
                        (ARRAY['pending','approved','approved','completed','declined','approved',
                               'failed','completed'])[1 + x.g % 8] AS request_status,
                        (ARRAY['unknown','pending','processing','partially_available','available',
                               'deleted'])[1 + x.g % 6] AS media_status
                 FROM x
             )
             INSERT INTO requests (site, seerr_id, kind, tmdb_id, is_4k, request_status, media_status,
                                   status, requested_by, requested_by_id, requested_at,
                                   seerr_updated_at, seasons, title_id, first_seen_at, updated_at)
             SELECT 'plex', y.g, y.kind, y.tmdb, (y.g % 25 = 0 OR y.g % 40 = 1),
                    y.request_status, y.media_status,
                    CASE WHEN y.request_status = 'pending' THEN 'pending'
                         WHEN y.request_status = 'declined' THEN 'declined'
                         WHEN y.request_status = 'failed' THEN 'failed'
                         WHEN y.media_status = 'available' THEN 'available'
                         WHEN y.media_status IN ('processing', 'partially_available') THEN 'processing'
                         WHEN y.request_status = 'completed' AND y.media_status = 'deleted' THEN 'removed'
                         ELSE 'approved' END,
                    'Person ' || lpad((1 + y.g % 24)::text, 2, '0'),
                    CASE WHEN y.g % 40 = 0 THEN NULL ELSE 1 + y.g % 24 END,
                    timestamptz '2026-06-01 00:00:00+00' + y.g * interval '1 hour',
                    CASE WHEN y.g % 2 = 0
                         THEN timestamptz '2026-06-02 00:00:00+00' + y.g * interval '1 hour' END,
                    CASE WHEN y.kind = 'show'
                         THEN ARRAY(SELECT s FROM generate_series(1, 1 + y.g % 4) AS s)
                         ELSE '{{}}'::integer[] END,
                    t.id,
                    timestamptz '2026-06-01 00:00:00+00', timestamptz '2026-06-01 00:00:00+00'
             FROM y LEFT JOIN titles t ON t.kind = y.kind AND t.tmdb_id = y.tmdb
             ORDER BY y.g"
        ),
    )
    .await;
    run(
        pool,
        "request_media",
        "INSERT INTO request_media (kind, tmdb_id, title, year, poster_path, looked_up_at)
         SELECT r.kind, r.tmdb_id,
                CASE WHEN r.tmdb_id % 11 = 0 THEN NULL
                     ELSE 'Requested ' || r.kind || ' ' || r.tmdb_id END,
                CASE WHEN r.tmdb_id % 11 = 0 THEN NULL ELSE 1990 + (r.tmdb_id % 35)::int END,
                CASE WHEN r.tmdb_id % 13 = 0 THEN NULL ELSE '/requested' || r.tmdb_id || '.jpg' END,
                timestamptz '2026-06-01 00:00:00+00'
         FROM (SELECT DISTINCT kind, tmdb_id FROM requests) r"
            .to_string(),
    )
    .await;
    run(
        pool,
        "seerr_users",
        "INSERT INTO seerr_users (site, seerr_user_id, display_name, plex_id, plex_username,
                                  user_type, is_owner, synced_at)
         SELECT 'plex', n, 'Person ' || lpad(n::text, 2, '0'), 5000 + n, 'person' || n, 1, n = 1,
                timestamptz '2026-06-01 00:00:00+00'
         FROM generate_series(1, 30) AS n"
            .to_string(),
    )
    .await;
    run(
        pool,
        "request_rating_sets",
        "INSERT INTO request_rating_sets (connector, kind, tmdb_id, readings, observed_at, retry_at)
         SELECT 'seerr', r.kind, r.tmdb_id,
                jsonb_build_array(
                    jsonb_build_object('source', 'imdb', 'score', round(5 + (r.tmdb_id % 40) / 10.0, 1),
                        'scale', 10, 'via', 'seerr', 'votes', 1000 + r.tmdb_id % 900,
                        'url', 'https://www.imdb.com/title/tt' || (1000000 + r.tmdb_id % 100000)),
                    jsonb_build_object('source', 'rtCritics', 'score', 30 + r.tmdb_id % 70,
                        'scale', 100, 'via', 'seerr',
                        'classification', CASE WHEN r.tmdb_id % 2 = 0 THEN 'fresh' ELSE 'rotten' END,
                        'url', 'https://www.rottentomatoes.com/m/title_' || r.tmdb_id)),
                timestamptz '2026-05-15 00:00:00+00', timestamptz '2026-12-31 00:00:00+00'
         FROM (SELECT DISTINCT kind, tmdb_id FROM requests WHERE tmdb_id % 3 = 0) r"
            .to_string(),
    )
    .await;
    run(
        pool,
        "metadata_cache",
        format!(
            "INSERT INTO metadata_cache (key, fetched_at, body)
             SELECT CASE k.kind WHEN 'movie' THEN '/movie/' ELSE '/tv/' END || k.tmdb_id
                        || '?append_to_response=credits,videos',
                    timestamptz '2026-04-01 00:00:00+00',
                    jsonb_build_object('id', k.tmdb_id, 'title', 'Cached ' || k.tmdb_id,
                        'vote_average', round(4 + (k.tmdb_id % 60) / 10.0, 1),
                        'vote_count', CASE WHEN k.tmdb_id % 9 = 0 THEN NULL
                                           ELSE 50 + k.tmdb_id % 5000 END,
                        'poster_path', '/cached' || k.tmdb_id || '.jpg',
                        'filler', (SELECT jsonb_agg(md5(k.tmdb_id::text || ':' || i))
                                   FROM generate_series(1, {FILLER}) AS i))
             FROM (SELECT DISTINCT kind, tmdb_id FROM requests) k"
        ),
    )
    .await;
    run(
        pool,
        "downloads",
        format!(
            "INSERT INTO downloads (hash, client, name, category, state, progress, size_bytes, added_at,
                                    owner, owner_source, title_id, queue_status, queue_state, stuck,
                                    stuck_reason, orphan, first_seen_at, updated_at)
             SELECT upper(md5('speed-download-' || g)), 'qbittorrent',
                    'Download.' || g || '.2024.1080p.WEB-DL.DDP5.1.H.264-GRP',
                    CASE WHEN g % 2 = 0 THEN 'radarr' ELSE 'sonarr' END,
                    CASE WHEN g <= 180 AND g % 3 = 1 THEN 'downloading' ELSE 'uploading' END,
                    CASE WHEN g <= 180 AND g % 3 = 1 THEN (5 + g % 90) / 100.0 ELSE 1 END,
                    2000000000::bigint + g,
                    timestamptz '2026-07-01 00:00:00+00' + g * interval '1 minute',
                    CASE WHEN g <= 480 THEN CASE WHEN g % 2 = 0 THEN 'radarr' ELSE 'sonarr' END END,
                    CASE WHEN g <= 180 THEN 'queue' WHEN g <= 480 THEN 'history' END,
                    CASE WHEN g <= 180
                         THEN (SELECT r.title_id FROM requests r
                               WHERE r.site = 'plex' AND r.seerr_id = ((g - 1) % 150 + 1) * 10)
                         WHEN g <= 480 THEN (SELECT t.id FROM titles t WHERE t.tmdb_id = 101600 + g) END,
                    CASE WHEN g <= 180 THEN 'ok' END,
                    CASE WHEN g <= 180 THEN CASE g % 3 WHEN 0 THEN 'importPending'
                                                       WHEN 1 THEN 'downloading'
                                                       ELSE 'importBlocked' END END,
                    g <= 180 AND g % 3 = 2,
                    CASE WHEN g <= 180 AND g % 3 = 2 THEN 'No files found are eligible for import' END,
                    g > 550,
                    timestamptz '2026-07-01 00:00:00+00', timestamptz '2026-07-01 00:00:00+00'
             FROM generate_series(1, {DOWNLOADS}) AS g
             ORDER BY g"
        ),
    )
    .await;
    run(pool, "statistics", "ANALYZE".to_string()).await;
}

/// One GET as the owner: milliseconds until the whole body is read, and the body.
async fn timed(app: &axum::Router, path: &str) -> (f64, Vec<u8>) {
    let req = Request::builder()
        .uri(path)
        .header("x-auth-request-email", "owner@example.com")
        .body(Body::empty())
        .unwrap();
    let start = Instant::now();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 256 * 1024 * 1024)
        .await
        .unwrap();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        status,
        StatusCode::OK,
        "{path}: {}",
        String::from_utf8_lossy(&bytes[..bytes.len().min(400)])
    );
    (ms, bytes.to_vec())
}

/// The first call, then `more` calls: the first, the fastest and the median of the rest, and the
/// last body.
async fn calls(app: &axum::Router, path: &str, more: usize) -> (f64, f64, f64, Vec<u8>) {
    let (first, mut body) = timed(app, path).await;
    let mut rest = Vec::new();
    for _ in 0..more {
        let (ms, b) = timed(app, path).await;
        rest.push(ms);
        body = b;
    }
    rest.sort_by(|a, b| a.total_cmp(b));
    (first, rest[0], rest[rest.len() / 2], body)
}

pub(super) async fn owner_window(app: &axum::Router, fixture: &str) -> serde_json::Value {
    let (first, fastest, median, body) =
        calls(app, "/api/v1/requests?view=window&native=true", 5).await;
    report(&format!(
        "owner window with {fixture}: first {first:.0} ms, fastest {fastest:.0} ms, median {median:.0} ms over five further reads, {} bytes",
        body.len()
    ));
    serde_json::from_slice(&body).unwrap()
}

fn digest(v: &serde_json::Value) -> String {
    hex::encode(Sha256::digest(serde_json::to_vec(v).unwrap()))
}

/// The answer with each request's download ids in order: the route gave them in the order the
/// table held its rows.
fn canonical(mut page: serde_json::Value) -> serde_json::Value {
    for r in page["requests"].as_array_mut().unwrap() {
        if let Some(queue) = r.get_mut("queue").and_then(|q| q.as_array_mut()) {
            let mut ids: Vec<String> = queue
                .iter()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect();
            ids.sort();
            *queue = ids.into_iter().map(serde_json::Value::String).collect();
        }
    }
    page
}

/// The digest of each field of the requests over the whole list, so a difference names its
/// field.
fn field_digests(page: &serde_json::Value) -> String {
    let list = page["requests"].as_array().unwrap();
    let mut out = Vec::new();
    for key in [
        "id", "what", "target", "by", "at", "status", "progress", "note", "rules", "counts",
        "queue",
    ] {
        let column: Vec<&serde_json::Value> = list.iter().map(|r| &r[key]).collect();
        out.push(format!(
            "{key}={}",
            &digest(&serde_json::json!(column))[..12]
        ));
    }
    for key in [
        "id",
        "kind",
        "title",
        "year",
        "poster",
        "rating",
        "ratingSources",
        "state",
    ] {
        let column: Vec<&serde_json::Value> = list.iter().map(|r| &r["title"][key]).collect();
        out.push(format!(
            "title.{key}={}",
            &digest(&serde_json::json!(column))[..12]
        ));
    }
    out.push(format!("people={}", &digest(&page["people"])[..12]));
    out.join(" ")
}

/// The fastest of three runs of one read, in milliseconds, and what the last run gave.
macro_rules! fastest {
    ($read:expr) => {{
        let mut best = f64::MAX;
        let mut last = None;
        for _ in 0..3 {
            let start = Instant::now();
            let got = $read.await.unwrap();
            best = best.min(start.elapsed().as_secs_f64() * 1000.0);
            last = Some(got);
        }
        (best, last.unwrap())
    }};
}

/// The plan node that reads `relation`, when the plan has one.
fn node_of<'a>(plan: &'a serde_json::Value, relation: &str) -> Option<&'a serde_json::Value> {
    if plan["Relation Name"] == relation {
        return Some(plan);
    }
    plan["Plans"]
        .as_array()?
        .iter()
        .find_map(|p| node_of(p, relation))
}

#[tokio::test]
async fn a_large_request_list_is_read_and_its_time_is_printed() {
    let Some(t) = TestDb::new("reqspeed").await else {
        return;
    };
    let pool = &t.pool;
    let start = Instant::now();
    seed(pool).await;
    report(&format!(
        "seeded {TITLES} titles, {REQUESTS} requests, {DOWNLOADS} downloads in {:.0} ms",
        start.elapsed().as_secs_f64() * 1000.0
    ));
    let stored: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM metadata_cache WHERE rating_tmdb_id IS NOT NULL),
                (SELECT coalesce(sum(pg_column_size(body)), 0)::bigint FROM metadata_cache),
                (SELECT count(DISTINCT (kind, tmdb_id)) FROM requests),
                (SELECT count(*) FROM copies)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    report(&format!(
        "stored title answers with a rating id {}, their bodies {} kB stored, distinct requested titles {}, files {}",
        stored.0,
        stored.1 / 1024,
        stored.2,
        stored.3
    ));

    let app = routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));

    // The route, as the page asks it.
    let (first, best, median, body) = calls(&app, "/api/v1/requests", 3).await;
    let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let (_, bytes) = timed(&app, "/api/v1/requests?view=inbox").await;
    let inbox: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(inbox["requests"], page["requests"]);
    assert_eq!(inbox["people"], serde_json::json!([]));
    let (_, bytes) = timed(&app, "/api/v1/requests?view=people").await;
    let directory: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(directory["people"], page["people"]);
    assert_eq!(directory["requests"], serde_json::json!([]));
    let first_person = &directory["people"][0];
    let id = first_person["id"].as_str().unwrap();
    let (_, bytes) = timed(&app, &format!("/api/v1/requests?view=people&person={id}")).await;
    let summary: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(summary["people"], serde_json::json!([first_person]));
    let list = page["requests"].as_array().unwrap();
    assert_eq!(list.len() as i64, REQUESTS);
    let (elapsed, window_body) = timed(&app, "/api/v1/requests?view=window").await;
    let window: serde_json::Value = serde_json::from_slice(&window_body).unwrap();
    let order = window["window"]["order"].as_array().unwrap();
    assert_eq!(order.len(), 20);
    assert_eq!(window["requests"].as_array().unwrap().len(), 20);
    assert!(window_body.len() < body.len() / 10);
    let groups = window["window"]["counts"].as_array().unwrap();
    assert_eq!(
        groups
            .iter()
            .map(|g| g["overall"].as_i64().unwrap())
            .sum::<i64>(),
        REQUESTS
    );
    for kind in ["movie", "show"] {
        let first: Vec<_> = list
            .iter()
            .filter(|r| r["title"]["kind"] == kind)
            .take(10)
            .collect();
        let actual: Vec<_> = order
            .iter()
            .filter_map(|id| {
                window["requests"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| &r["id"] == id && r["title"]["kind"] == kind)
            })
            .collect();
        assert_eq!(
            actual, first,
            "the smaller response must retain ratings, rules, motion and order"
        );
        for bucket in ["available", "attention", "moving", "waiting", "declined"] {
            let n = list
                .iter()
                .filter(|r| {
                    r["title"]["kind"] == kind
                        && match r["status"].as_str().unwrap() {
                            "available" | "partial" => bucket == "available",
                            "declined" => bucket == "declined",
                            "pending" | "requested" => bucket == "waiting",
                            "failed" | "attention" | "missing" => bucket == "attention",
                            _ => bucket == "moving",
                        }
                })
                .count();
            assert_eq!(
                groups
                    .iter()
                    .find(|g| g["kind"] == kind && g["bucket"] == bucket)
                    .and_then(|g| g["matched"].as_u64())
                    .unwrap_or(0),
                n as u64
            );
        }
    }
    let (_, other) = timed(
        &app,
        "/api/v1/requests?view=window&movie_page=2&show_size=0",
    )
    .await;
    let other: serde_json::Value = serde_json::from_slice(&other).unwrap();
    assert_eq!(
        other["window"]["order"].as_array().unwrap(),
        &list
            .iter()
            .filter(|r| r["title"]["kind"] == "movie")
            .skip(10)
            .take(10)
            .map(|r| r["id"].clone())
            .collect::<Vec<_>>()
    );
    let old = list.last().unwrap();
    let (_, focused) = timed(
        &app,
        &format!(
            "/api/v1/requests?view=window&movie_size=0&show_size=0&focus={}",
            old["id"].as_str().unwrap()
        ),
    )
    .await;
    let focused: serde_json::Value = serde_json::from_slice(&focused).unwrap();
    assert_eq!(focused["requests"], serde_json::json!([old]));
    assert_eq!(focused["window"]["order"], serde_json::json!([]));
    let (_, filtered) = timed(&app,&format!("/api/v1/requests?view=window&status=available&person={id}&movie_sort=title:asc&show_sort=progress:desc")).await;
    let filtered: serde_json::Value = serde_json::from_slice(&filtered).unwrap();
    assert!(
        filtered["requests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["by"]["id"] == id
                && matches!(r["status"].as_str(), Some("available" | "partial")))
    );
    report(&format!(
        "first window: {elapsed:.0} ms, {} bytes, {} visible out of {REQUESTS}",
        window_body.len(),
        order.len()
    ));
    let combined_page = owner_window(&app, "1500 synced requests").await;
    assert_eq!(combined_page["window"]["order"], window["window"]["order"]);
    assert_eq!(combined_page["window"]["native"], serde_json::json!([]));
    // An episode outside the synced request history shares paging, search and counts.
    // The same read through a key must omit both its existence and its title.
    let token = singularr::face::session::new_token();
    requests_store::insert_session(
        pool,
        &singularr::face::session::token_sha256(&token),
        5008,
        chrono::Utc::now() + chrono::Duration::hours(1),
    )
    .await
    .unwrap();
    requests_store::insert_intent(
        pool,
        &token,
        &requests_store::IntentWrite {
            kind: "show",
            tmdb_id: 999990,
            seasons: &[0],
            episode_number: Some(105),
            title: Some("Inbox special"),
            year: None,
            episode_tmdb_id: None,
            episode_tvdb_id: None,
        },
    )
    .await
    .unwrap();
    let episode_id: i64 = sqlx::query_scalar("SELECT id FROM request_intents WHERE tmdb_id=999990")
        .fetch_one(pool)
        .await
        .unwrap();
    let episode_path = "/api/v1/requests?view=window&q=Inbox%20S00E105&show_size=1";
    let (_, owner) = timed(&app, episode_path).await;
    let owner: serde_json::Value = serde_json::from_slice(&owner).unwrap();
    assert_eq!(
        owner["window"]["order"],
        serde_json::json!([format!("episode-{episode_id}")])
    );
    assert_eq!(owner["window"]["episodes"][0]["episode_number"], 105);
    let key = singularr::core::auth::mint_key();
    sqlx::query("INSERT INTO api_keys (name,prefix,sha256,scopes,created_by) VALUES ('read window',$1,$2,ARRAY['read'],'test')")
        .bind(key.prefix).bind(key.sha256).execute(pool).await.unwrap();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(episode_path)
                .header("Authorization", format!("Bearer {}", key.secret))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body_key = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let key_page: serde_json::Value = serde_json::from_slice(&body_key).unwrap();
    assert_eq!(key_page["window"]["episodes"], serde_json::json!([]));
    assert_eq!(key_page["window"]["order"], serde_json::json!([]));
    assert_eq!(
        key_page["window"]["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["overall"].as_i64().unwrap())
            .sum::<i64>(),
        REQUESTS
    );
    let mut statuses: BTreeMap<String, usize> = BTreeMap::new();
    for r in list {
        *statuses
            .entry(r["status"].as_str().unwrap().to_string())
            .or_default() += 1;
    }
    let rated = list
        .iter()
        .filter(|r| !r["title"]["ratingSources"].as_array().unwrap().is_empty())
        .count();
    let readings: usize = list
        .iter()
        .map(|r| r["title"]["ratingSources"].as_array().unwrap().len())
        .sum();
    let queued = list.iter().filter(|r| r.get("queue").is_some()).count();
    report(&format!(
        "GET /api/v1/requests first {first:.0} ms, fastest {best:.0} ms, median {median:.0} ms, {} bytes, {} requests, {} people",
        body.len(),
        list.len(),
        page["people"].as_array().unwrap().len()
    ));
    report(&format!(
        "answer: statuses {statuses:?}, {rated} requests with ratings ({readings} readings), {queued} with downloads"
    ));
    let canon = canonical(page.clone());
    let answer_digest = digest(&canon);
    report(&format!("answer digest {answer_digest}"));
    assert_eq!(
        answer_digest, "536c2c2d33fd7b41204b65c100127a510b732fec5da74802949e61066b9141bd",
        "the optimized inbox must return the same canonical answer as the reference fixture"
    );
    report(&format!("field digests {}", field_digests(&canon)));

    // Each read behind it, alone.
    let (ms, rows) = fastest!(requests_store::newest(pool, 5000));
    report(&format!("read requests: {ms:.1} ms, {} rows", rows.len()));
    let (ms, accounts) = fastest!(requests_store::site_accounts(pool, "plex"));
    report(&format!(
        "read accounts: {ms:.1} ms, {} rows",
        accounts.len()
    ));
    let mut title_ids: Vec<i64> = rows.iter().filter_map(|r| r.facts.title_id).collect();
    title_ids.sort_unstable();
    title_ids.dedup();
    let (ms, cards) = fastest!(catalog_store::title_cards(pool, &title_ids));
    report(&format!(
        "read title cards: {ms:.1} ms, {} rows for {} ids",
        cards.len(),
        title_ids.len()
    ));
    let mut tmdb: Vec<i64> = cards.iter().filter_map(|c| c.tmdb_id).collect();
    tmdb.sort_unstable();
    tmdb.dedup();
    let (ms, open) = fastest!(requests_store::open_requests(pool, &tmdb));
    report(&format!(
        "read open requests: {ms:.1} ms, {} rows",
        open.len()
    ));
    let keys: Vec<(String, i64)> = rows
        .iter()
        .filter_map(|r| r.facts.tmdb_id.map(|id| (r.facts.kind.clone(), id)))
        .collect();
    let (ms, ratings) = fastest!(requests_store::face_ratings(pool, &keys));
    report(&format!(
        "read ratings: {ms:.1} ms, {} titles with readings for {} keys",
        ratings.len(),
        keys.len()
    ));
    let (ms, stages) = fastest!(downloads_store::title_stages(pool));
    report(&format!(
        "read download stages of every title: {ms:.1} ms, {} rows",
        stages.len()
    ));
    let (ms, active) = fastest!(downloads_store::request_queue(pool, &title_ids));
    assert!(
        active
            .iter()
            .all(|(id, _, _)| title_ids.binary_search(id).is_ok())
    );
    report(&format!(
        "read downloads linked to requested titles: {ms:.1} ms, {} rows",
        active.len()
    ));

    // The plan of the ratings read, with the time and the buffers of its scan of the stored
    // answers.
    let (kinds, ids): (Vec<String>, Vec<i64>) = keys.iter().cloned().unzip();
    let plan: serde_json::Value = sqlx::query_scalar(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)
         SELECT r.kind, r.tmdb_id, r.reading FROM face_rating_sources r JOIN
         (SELECT DISTINCT * FROM unnest($1::text[], $2::bigint[]) AS k(kind,tmdb_id)) k
         USING (kind,tmdb_id) WHERE r.tmdb_id=ANY($2) ORDER BY r.kind,r.tmdb_id,r.reading->>'source'",
    )
    .bind(kinds)
    .bind(ids)
    .fetch_one(pool)
    .await
    .unwrap();
    let top = &plan[0];
    let scan = node_of(&top["Plan"], "metadata_cache");
    report(&format!(
        "ratings plan: execution {:.1} ms, planning {:.1} ms; stored answers: {}",
        top["Execution Time"].as_f64().unwrap_or(-1.0),
        top["Planning Time"].as_f64().unwrap_or(-1.0),
        match scan {
            Some(n) => format!(
                "{} {:.1} ms, {} rows, {} shared buffer hits, {} read",
                n["Node Type"].as_str().unwrap_or("?"),
                n["Actual Total Time"].as_f64().unwrap_or(-1.0)
                    * n["Actual Loops"].as_f64().unwrap_or(1.0),
                n["Actual Rows"],
                n["Shared Hit Blocks"],
                n["Shared Read Blocks"]
            ),
            None => "no scan of them in the plan".to_string(),
        }
    ));

    // Home, which shows the requests that wait.
    let (first, best, median, body) = calls(&app, "/api/v1/home", 3).await;
    let home: serde_json::Value = serde_json::from_slice(&body).unwrap();
    report(&format!(
        "GET /api/v1/home first {first:.0} ms, fastest {best:.0} ms, median {median:.0} ms, {} requests waiting",
        home["requests"].as_array().unwrap().len()
    ));
    report(&format!(
        "home digest: requests {} attention {} stats {}",
        &digest(&home["requests"])[..12],
        &digest(&home["attention"])[..12],
        &digest(&home["stats"])[..12]
    ));
    t.drop_db().await;
}
