//! The most connections the owner process holds to PostgreSQL (#250): every pool a start opens,
//! opened as the start opens it (`boot.rs`, `serve_owner` and `owner_generation`), and the
//! ceiling the start reports from them.
use super::*;
use singularr::lifecycle::plex_runtime::{self, Lease};
use singularr::lifecycle::pools::{self, Ceiling};

/// The ceiling the start reports is the sum of every pool's `max_connections`, and it is the
/// stated one (`Ceiling::owner`, configuration.md): at the defaults with a Plex server, the
/// start's pool and the owner runtime's 10 each, its authority's session 1, the job runtime's
/// 16 and the Plex permits' 16.
#[tokio::test]
async fn the_ceiling_the_start_reports_is_the_sum_of_its_pools() {
    let Some(t) = TestDb::new("db_ceiling").await else {
        return;
    };
    let admin = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
    let url = format!("{}/{}", admin.rsplit_once('/').unwrap().0, t.name);
    let config = Config::from(&BTreeMap::from([
        ("DATABASE_URL", url.as_str()),
        ("PLEX_URL", "http://plex.example.test:32400"),
        ("PLEX_TOKEN", "test-only"),
        ("RADARR_URL", "http://radarr.example.test:7878"),
        ("RADARR_API_KEY", "test-only"),
    ]))
    .unwrap();
    // The start's pool, then the owner runtime's: its authority, its pool, the Plex permits and
    // the job runtime's pool for the engines of the sync.
    let main = db::connect(&config).await.unwrap();
    let lease = Lease::acquire(&config, 0).await.unwrap();
    let fenced = lease
        .authority
        .pool(
            &config.bootstrap.database_url,
            config.bootstrap.db_max_connections,
        )
        .await
        .unwrap();
    let out = Outbound::new(
        singularr::engines::service::allowlist(&config).unwrap(),
        Duration::from_secs(5),
    )
    .unwrap();
    let permits = plex_runtime::permits(&out, "plex", &config).unwrap();
    let engines = EngineSet::from_config(&config, &out);
    let runtime = db::connect_url(
        &config.bootstrap.database_url,
        runtime_jobs::connections(Some(&engines)),
    )
    .await
    .unwrap();

    let reported = pools::opened(&main, Some(&fenced), Some(&runtime), Some(&permits), None);
    let each: u32 = [&main, &fenced, &runtime, &permits]
        .iter()
        .map(|p| p.options().get_max_connections())
        .sum();
    // The authority's session is a connection of its own, outside any pool.
    assert_eq!(reported.total(), each + 1);
    assert_eq!(reported, Ceiling::owner(&config, Some(&engines)));
    assert_eq!(
        reported.line(),
        "main 10, fenced 10, authority 1, runtime 16, plex-permits 16; at most 53 connections"
    );

    for pool in [main, fenced, runtime, permits] {
        pool.close().await;
    }
    drop(lease);
    t.drop_db().await;
}
