//! The database pools of a process, each with the most connections it opens, and their sum: the
//! most connections the process holds to PostgreSQL, whatever the integrations (#250). The start
//! prints it, `/metrics` carries each pool's most (`singularr_db_pool_max_connections`, by `pool`),
//! and a shared PostgreSQL's `max_connections` is sized by it (configuration.md, Database
//! connections).
//!
//! The owner process:
//! - `main`, `SINGULARR_DB_MAX_CONNECTIONS`: the start's pool. The migrations, the checks of the
//!   database and of the Plex connection, the gauges, and the app's work while no owner runtime
//!   holds the authority.
//! - `fenced`, `SINGULARR_DB_MAX_CONNECTIONS`: the owner runtime's pool. The workspace's requests
//!   and the jobs' work. The request intents' listener holds one of it while it listens.
//! - `authority`, 1: the session of the owner runtime's authority (`plex_runtime::Lease`), held
//!   while the runtime lives.
//! - `runtime`, 16: the job runtime's own pool ([`jobs::connections`]). Its workers take turns on
//!   it: the sync's workers of each integration add none.
//! - `plex-permits`, 16 with a Plex server: a connection for each call to the Plex server at once
//!   (`plex_runtime::permits`). A process guards one Plex server, so a second adds none.
//!
//! The request site: `requests`, `SINGULARR_REQUESTS_DB_MAX_CONNECTIONS`. A pool of the owner
//! process when it serves the site itself (`face::within`), opened once and kept over the owner
//! runtime's generations; the one pool of Singularr Requests run as a process of its own.
//!
//! Outside the pools: a start that keeps the portal's role opens two connections for a moment and
//! closes them before the owner runtime starts (`requests::role`), and `singularrd doctor` is a
//! process of its own.

use crate::core::config::{Config, IntegrationType, MediaServerKind, RequestsSite};
use crate::core::observe;
use crate::engines::service::EngineSet;
use crate::lifecycle::jobs;
use sqlx::PgPool;

/// The pools of the owner process, by name, in the order the start reports them.
pub const OWNER: [&str; 5] = ["main", "fenced", "authority", "runtime", "plex-permits"];

/// The request site's pool, in the owner process that serves the site and in Singularr Requests.
pub const REQUESTS: &str = "requests";

/// One pool and the most connections it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pool {
    pub name: &'static str,
    pub max: u32,
}

/// The pools of one process and the most connections each opens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ceiling {
    pools: Vec<Pool>,
}

impl Ceiling {
    /// What the owner process opens with this configuration (the configuration the owner
    /// runtime runs with: a saved Plex connection counts) and, with the sync, its engines. The
    /// formula of configuration.md.
    pub fn owner(config: &Config, sync: Option<&EngineSet>) -> Ceiling {
        let each = config.bootstrap.db_max_connections;
        let ceiling = Ceiling::default()
            .with("main", each)
            .with("fenced", each)
            .with("authority", 1)
            .with("runtime", jobs::connections(sync));
        let ceiling = if has_plex(config) {
            ceiling.with("plex-permits", plex_permits())
        } else {
            ceiling
        };
        match site_pool(config) {
            Some(max) => ceiling.with(REQUESTS, max),
            None => ceiling,
        }
    }

    /// What Singularr Requests opens: its one pool.
    pub fn requests(db_max_connections: u32) -> Ceiling {
        Ceiling::default().with(REQUESTS, db_max_connections)
    }

    /// A pool, by the most connections it opens.
    pub fn with(mut self, name: &'static str, max: u32) -> Ceiling {
        self.pools.push(Pool { name, max });
        self
    }

    /// A pool as sqlx holds it: the most connections it opens.
    pub fn pool(self, name: &'static str, pool: &PgPool) -> Ceiling {
        self.with(name, pool.options().get_max_connections())
    }

    pub fn pools(&self) -> &[Pool] {
        &self.pools
    }

    /// The most connections of every pool together.
    pub fn total(&self) -> u32 {
        self.pools
            .iter()
            .fold(0u32, |sum, p| sum.saturating_add(p.max))
    }

    /// The start's words: `main 10, fenced 10, authority 1, runtime 16; at most 37 connections`.
    pub fn line(&self) -> String {
        let each: Vec<String> = self
            .pools
            .iter()
            .map(|p| format!("{} {}", p.name, p.max))
            .collect();
        format!("{}; at most {} connections", each.join(", "), self.total())
    }

    /// Say it once in the log, and set each pool's gauge. An owner pool this process does not
    /// open now (the Plex permits after Plex was disconnected) reads 0.
    pub fn report(&self) {
        tracing::info!(total = self.total(), "database pools: {}", self.line());
        for p in &self.pools {
            observe::gauge_labeled(observe::DB_POOL_MAX, "pool", p.name, i64::from(p.max));
        }
        for name in OWNER.into_iter().chain([REQUESTS]) {
            if self.pools.iter().all(|p| p.name != name) {
                observe::gauge_labeled(observe::DB_POOL_MAX, "pool", name, 0);
            }
        }
    }
}

/// A generation of the owner runtime stopped: every owner pool but `main` is closed, and its
/// gauge reads 0 until the next start reports what it opened. Nothing is logged.
pub fn stopped() {
    for name in OWNER.into_iter().filter(|name| *name != "main") {
        observe::gauge_labeled(observe::DB_POOL_MAX, "pool", name, 0);
    }
}

/// What one generation of the owner process opened, beside the start's own pool (`main`): the
/// owner runtime's pool and its authority's session, the job runtime's pool and the Plex
/// permits', each when it was opened, and the request site's pool when this process serves the
/// site (`site`: the most it opens). The start reports this.
pub fn opened(
    main: &PgPool,
    fenced: Option<&PgPool>,
    runtime: Option<&PgPool>,
    permits: Option<&PgPool>,
    site: Option<u32>,
) -> Ceiling {
    let mut ceiling = Ceiling::default().pool("main", main);
    if let Some(fenced) = fenced {
        ceiling = ceiling.pool("fenced", fenced).with("authority", 1);
    }
    if let Some(runtime) = runtime {
        ceiling = ceiling.pool("runtime", runtime);
    }
    if let Some(permits) = permits {
        ceiling = ceiling.pool("plex-permits", permits);
    }
    if let Some(site) = site {
        ceiling = ceiling.with(REQUESTS, site);
    }
    ceiling
}

/// The most connections of the request site's pool, when this process serves the site.
pub fn site_pool(config: &Config) -> Option<u32> {
    match &config.requests_site {
        RequestsSite::Here(site) => Some(site.db_max_connections),
        RequestsSite::Off | RequestsSite::NoLogin => None,
    }
}

/// The start guards the first Plex server of the configuration (`boot`, `plex_id`).
fn has_plex(config: &Config) -> bool {
    config
        .media_servers
        .iter()
        .any(|s| s.kind == MediaServerKind::Plex)
}

/// The Plex permits' pool: one for each call to Plex at once, its profile's `in_flight`.
fn plex_permits() -> u32 {
    u32::from(IntegrationType::Plex.manifest().http.in_flight).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::time::Duration;

    fn config(extra: &[(&'static str, &'static str)]) -> Config {
        let mut env = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
        env.extend(extra.iter().copied());
        Config::from(&env).unwrap()
    }

    const PLEX: [(&str, &str); 2] = [
        ("PLEX_URL", "http://plex.example.test:32400"),
        ("PLEX_TOKEN", "test-only"),
    ];

    /// The start's ceiling for a configuration with the sync: its engines as the start makes
    /// them.
    fn with_sync(config: &Config) -> Ceiling {
        let allow = crate::engines::service::allowlist(config).unwrap();
        let out = crate::core::outbound::Outbound::new(allow, Duration::from_secs(5)).unwrap();
        Ceiling::owner(config, Some(&EngineSet::from_config(config, &out)))
    }

    /// Integrations never raise the ceiling (#250): two managers, five download clients, a
    /// request site and a media server hold what a media server and one manager hold. The Plex
    /// permits come with the first Plex server, and a second one is guarded by none.
    #[test]
    fn integrations_never_raise_the_ceiling() {
        let one = config(&[
            PLEX[0],
            PLEX[1],
            ("RADARR_URL", "http://radarr.example.test:7878"),
            ("RADARR_API_KEY", "test-only"),
        ]);
        let many = config(&[
            PLEX[0],
            PLEX[1],
            ("RADARR_URL", "http://radarr.example.test:7878"),
            ("RADARR_API_KEY", "test-only"),
            ("SONARR_URL", "http://sonarr.example.test:8989"),
            ("SONARR_API_KEY", "test-only"),
            ("QBIT_URL", "http://qbit.example.test:8080"),
            ("DELUGE_URL", "http://deluge.example.test:8112"),
            ("DELUGE_PASS", "test-only"),
            ("SABNZBD_URL", "http://sabnzbd.example.test:8085"),
            ("SABNZBD_API_KEY", "test-only"),
            ("TRANSMISSION_URL", "http://transmission.example.test:9091"),
            ("NZBGET_URL", "http://nzbget.example.test:6789"),
            ("SEERR_URL", "http://seerr.example.test:5055"),
            ("SEERR_API_KEY", "test-only"),
        ]);
        assert!(many.integrations.len() > one.integrations.len());
        assert_eq!(with_sync(&many), with_sync(&one));
        assert_eq!(with_sync(&one), Ceiling::owner(&one, None));
        assert_eq!(with_sync(&many).total(), 53);
    }

    /// The pools as a start opens them at the defaults, and the start's words.
    #[test]
    fn the_defaults_and_the_start_s_words() {
        assert_eq!(
            Ceiling::owner(&config(&[]), None).line(),
            "main 10, fenced 10, authority 1, runtime 16; at most 37 connections"
        );
        let plex = Ceiling::owner(&config(&PLEX), None);
        assert_eq!(
            plex.line(),
            "main 10, fenced 10, authority 1, runtime 16, plex-permits 16; at most 53 connections"
        );
        let pools: Vec<&str> = plex.pools().iter().map(|p| p.name).collect();
        assert_eq!(pools, OWNER);
        assert_eq!(
            Ceiling::requests(5).line(),
            "requests 5; at most 5 connections"
        );
        // The owner process that serves the request site holds the site's pool too.
        let site = [
            PLEX[0],
            PLEX[1],
            (
                "SINGULARR_REQUESTS_PUBLIC_URL",
                "https://requests.example.org",
            ),
            ("SINGULARR_REQUESTS_DB_PASSWORD", "test-only"),
        ];
        assert_eq!(
            Ceiling::owner(&config(&site), None).line(),
            "main 10, fenced 10, authority 1, runtime 16, plex-permits 16, requests 5; at most 58 connections"
        );
        // An address without a database login for the site: another process serves it.
        assert_eq!(
            Ceiling::owner(&config(&site[..3]), None),
            Ceiling::owner(&config(&PLEX), None)
        );
    }

    /// configuration.md states the formula and the defaults the start prints (#250): each pool's
    /// row, the sums for the server and with Singularr Requests, and the start's line for a
    /// default install. The private tree keeps the page in the public overlay, the public tree
    /// in `docs/`; an image build has neither, and the check says so and passes there.
    #[test]
    fn the_documented_ceiling_is_the_one_the_start_prints() {
        let app = Path::new(env!("CARGO_MANIFEST_DIR"));
        let page = [
            app.join("../tools/public/overlay/docs/configuration.md"),
            app.join("../../docs/configuration.md"),
        ]
        .into_iter()
        .find(|p| p.is_file());
        let Some(page) = page else {
            eprintln!("skipped: configuration.md is not beside the app (an image build)");
            return;
        };
        // The page's lines wrap: the words are compared with single spaces.
        let text = std::fs::read_to_string(&page).unwrap();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let bare = Ceiling::owner(&config(&[]), None);
        let plex = Ceiling::owner(&config(&PLEX), None);
        let portal = Ceiling::requests(5);
        for p in plex.pools().iter().chain(portal.pools()) {
            let row = format!("| `{}` | {} |", p.name, p.max);
            assert!(text.contains(&row), "{} has no row {row}", page.display());
        }
        let sums = format!(
            "{} at the defaults, {} with a Plex server; with Singularr Requests {} and {}",
            bare.total(),
            plex.total(),
            bare.total() + portal.total(),
            plex.total() + portal.total()
        );
        assert!(text.contains(&sums), "{} lacks: {sums}", page.display());
        let formula = format!(
            "2 x `SINGULARR_DB_MAX_CONNECTIONS` + {}, and {} more with a Plex server",
            1 + jobs::connections(None),
            plex_permits()
        );
        assert!(
            text.contains(&formula),
            "{} lacks: {formula}",
            page.display()
        );
        for start in [&bare, &portal] {
            let line = format!("database pools: {}", start.line());
            assert!(
                text.contains(&line),
                "{} lacks the start's line: {line}",
                page.display()
            );
        }
    }
}
