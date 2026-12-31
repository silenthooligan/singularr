//! Rehearse a fulfillment backlog with an interactive reader in the same database.
//! Keep this test filterable so its process memory can be sampled in isolation.
use super::*;
use crate::{Journal, routes, state_on};

const URL: &str = "/api/v1/titles/movie-4242/native-releases?library=films&revision=1";
const SAMPLES: usize = 20;

async fn statements(session: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT coalesce(sum(generic_plans+custom_plans),0)::bigint
        FROM pg_prepared_statements WHERE statement NOT LIKE '%pg_prepared_statements%'
        AND upper(ltrim(statement)) ~ '^(SELECT|WITH|INSERT|UPDATE|DELETE)'",
    )
    .fetch_one(session)
    .await
    .unwrap()
}

fn rss_kib() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find(|line| line.starts_with("VmRSS:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

async fn sample(app: &axum::Router, session: &PgPool, phase: &str) -> Value {
    let first = statements(session).await;
    let mut times = Vec::new();
    let mut memory = None;
    let mut connections = 0_i64;
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let answer = get_ok(app, URL).await;
        times.push(start.elapsed().as_micros() as u64);
        assert_eq!(answer["decision"]["action"], "take");
        assert!(answer["explanation"]["id"].is_string());
        memory = memory.max(rss_kib());
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database()",
        )
        .fetch_one(session)
        .await
        .unwrap();
        connections = connections.max(active);
    }
    // Remove the one connection sampler per search. Only the dedicated API session
    // contributes to this count, even while the independent fulfillment pool runs.
    let queries = statements(session).await - first - SAMPLES as i64;
    times.sort_unstable();
    let p50 = times[SAMPLES / 2 - 1];
    let p95 = times[(SAMPLES * 95).div_ceil(100) - 1];
    let summary = json!({"phase":phase,"searches":SAMPLES,"p50_us":p50,"p95_us":p95,
        "peak_process_rss_kib":memory,"peak_db_connections":connections,"statements":queries});
    println!("Delivery measurement {summary}");
    assert!(p95 < 500_000, "interactive search exceeded 500 ms");
    assert!((1..=60 * SAMPLES as i64).contains(&queries));
    summary
}

#[tokio::test]
async fn interactive_search_during_backlog_and_recovery() {
    let Some(fx) = monitoring::setup("delivery_backlog").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "Fixture", false).await;
    // The reader's single warm session lets PostgreSQL count prepared statement
    // executions precisely, without any extensions or statistics resets.
    let reader = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let recorded = Recorded::new();
    let app = routes::router(state_on(&reader, Journal::new(), &[], recorded.clone()));
    sqlx::raw_sql("INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year)
         SELECT 'fixture:'||n,'movie',100000+n,'Title '||n,'title '||n,2000
           FROM generate_series(1,10000) n;
         INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year)
           VALUES('movie:tmdb:4242','movie',4242,'Night Harbor','night harbor',2019);
         INSERT INTO native_indexers(name,protocol,endpoint) VALUES ('Fixture','torznab','https://feed.example/api');
         INSERT INTO release_observations(source_id,item_key,title_key,tmdb,evidence)
           SELECT id,'r1','night harbor',4242,
                  '{\"item_key\":\"r1\",\"name\":\"Night.Harbor.2019.1080p.BluRay.x265-GRP\",\"tmdb\":4242,\"size\":10737418240,\"attributes\":{}}'::jsonb
             FROM native_indexers WHERE name='Fixture';").execute(pool).await.unwrap();
    get_ok(&app, URL).await;
    let before = sample(&app, &reader, "idle").await;
    // As in the pagination fixture, inject a full old page with no due external
    // searches. The most recent approval has a real assigned import behind it.
    sqlx::raw_sql("BEGIN;
        SET LOCAL session_replication_role=replica;
        INSERT INTO request_intents (plex_account_id,display_name,kind,tmdb_id,seasons,state,created_at)
          SELECT 5001,'Fixture','movie',100000+n,'{}','shadow',now()-interval '2 hours' FROM generate_series(1,512) n;
        INSERT INTO native_requests (intent_id,library_id,state,decided_by,search_asked_at,searched_at)
          SELECT id,'films','approved','requests:auto',NULL,now() FROM request_intents WHERE tmdb_id BETWEEN 100001 AND 100512;
        COMMIT;").execute(pool).await.unwrap();
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    sqlx::query(
        "UPDATE native_requests SET search_asked_at=NULL,searched_at=now() WHERE intent_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    grabbed_and_imported(pool, 605, id, "placed").await;
    let (count, age): (i64, i64) = sqlx::query_as(
        "SELECT count(*),extract(epoch FROM now()-min(i.created_at))::bigint
        FROM native_requests r JOIN request_intents i ON r.intent_id=i.id WHERE r.state='approved'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(count, 513);
    assert!(age >= 7200);
    let titles: i64 = sqlx::query_scalar("SELECT count(*) FROM titles")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(titles, 10_002);
    let external = fx.recorded.calls_sent().len();
    let start = Instant::now();
    // Keep the worker active throughout all twenty calls on faster runners too.
    // Count the first complete sweep separately from any additional sweeps.
    let sampled = std::sync::atomic::AtomicBool::new(false);
    let run = async {
        pass(&fx.st).await;
        let first = start.elapsed().as_millis() as u64;
        let mut passes = 1;
        while !sampled.load(std::sync::atomic::Ordering::Relaxed) {
            pass(&fx.st).await;
            passes += 1;
        }
        (first, passes)
    };
    let measure = async {
        let busy = sample(&app, &reader, "fulfilling").await;
        sampled.store(true, std::sync::atomic::Ordering::Relaxed);
        busy
    };
    let ((recovery_ms, passes), busy) = tokio::join!(run, measure);
    let after = sample(&app, &reader, "settled").await;
    let calls = fx.recorded.calls_sent().len() - external + recorded.calls_sent().len();
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM native_requests")
        .fetch_one(pool)
        .await
        .unwrap();
    let model = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| {
            info.lines().find_map(|l| {
                l.strip_prefix("model name")?
                    .split_once(':')
                    .map(|(_, m)| m.trim().to_owned())
            })
        });
    println!(
        "Delivery runner architecture {}, CPU {}",
        std::env::consts::ARCH,
        model.as_deref().unwrap_or("unknown")
    );
    let cpu = std::fs::read_to_string("/sys/fs/cgroup/cpu.max").ok();
    let ram = std::fs::read_to_string("/sys/fs/cgroup/memory.max").ok();
    println!(
        "Delivery backlog {}",
        json!({"titles":titles,"open":count,"oldest_s":age,
        "pass_ms":recovery_ms,"sweeps":passes,"provider_calls":calls,"requests_retained":requests,
        "cpu_max":cpu.as_deref().map(str::trim),"memory_max":ram.as_deref().map(str::trim)})
    );
    assert_eq!(calls, 0);
    assert_eq!(requests, count);
    assert_eq!(before["statements"], busy["statements"]);
    assert_eq!(before["statements"], after["statements"]);
    assert!(recovery_ms < 45000, "backlog pass exceeded 45s");
    assert_eq!(portal.both(&fx.app, &token, id).await, "importing");
    reader.close().await;
    portal.close(fx.t).await;
}
