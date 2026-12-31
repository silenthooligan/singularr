//! `singularrd doctor`: check what the server depends on and say how to fix what is wrong.
//!
//! One line per check: `OK`, `WARN` or `FAIL`, what was found, and for anything but `OK` a
//! hint. The exit status is 1 when a check failed. Every call it makes to an engine is a
//! read (and a download client's sign-in), through the same outbound allowlist as the server.

use singularr::catalog::folders;
use singularr::core::config::{
    Config, FACE_PROXIES_VAR, Face, Integration, ProcessEnv, RequestsFaceConfig, RequestsSite,
    redact_url,
};
use singularr::core::identity::Edge;
use singularr::core::outbound::Outbound;
use singularr::core::{db, media, store, units};
use singularr::engines::Protocol;
use singularr::engines::service::{EngineSet, allowlist};
use singularr::metadata::service::ProviderSet;
use singularr::plays::locations;
use singularr::policy;
use singularr::processing::{flows, setup as processing_setup};
use singularr::requests::store as requests_store;
use singularr::settings::Settings;
use singularr_sdk::manifest::Manifest;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Fail,
}

struct Report {
    failed: bool,
}

impl Report {
    fn line(&mut self, level: Level, what: &str, found: &str, hint: Option<&str>) {
        let tag = match level {
            Level::Ok => "OK  ",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
        };
        println!("{tag}  {what}: {found}");
        if let Some(hint) = hint.filter(|_| level != Level::Ok) {
            println!("      fix: {hint}");
        }
        self.failed |= level == Level::Fail;
    }
}

/// One line of the report: its level, what was checked, what was found, and the hint.
type Line = (Level, String, String, Option<&'static str>);

/// The mounts music, home video and other video libraries choose their folders under, then each
/// folder of those libraries as their scans read it: under its type's mount, no link. A mount
/// that is not mounted is a warning: the server runs without it and those libraries stay empty.
fn media_lines(config: &Config, libraries: &[folders::FolderLibrary]) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for (what, root) in [
        ("Music mount", &config.music.root),
        ("Home videos mount", &config.home_movies.root),
        ("Other videos mount", &config.videos.root),
    ] {
        out.push(match std::fs::read_dir(root) {
            Ok(entries) => (
                Level::Ok,
                what.to_string(),
                format!(
                    "{root}, {}",
                    units::counted(entries.count() as i64, "entry", "entries")
                ),
                None,
            ),
            Err(e) => (
                Level::Warn,
                what.to_string(),
                format!("{root} unreadable: {e}"),
                Some("Mount it read-only, readable by uid 10001"),
            ),
        });
    }
    for library in libraries {
        let mount = match library.kind.as_str() {
            "music" => &config.music.root,
            "video" => &config.videos.root,
            _ => &config.home_movies.root,
        };
        for folder in &library.folders {
            let what = format!("Library {}", library.name);
            let read = folders::resolve(mount, folder)
                .and_then(|path| std::fs::read_dir(path).map_err(|e| format!("{folder}: {e}")));
            out.push(match read {
                Ok(entries) => (
                    Level::Ok,
                    what,
                    format!(
                        "{folder}, {}",
                        units::counted(entries.count() as i64, "entry", "entries")
                    ),
                    None,
                ),
                Err(e) => (
                    Level::Warn,
                    what,
                    e,
                    Some(
                        "Choose the folder again under its mount, mounted read-only for uid 10001",
                    ),
                ),
            });
        }
    }
    out
}

/// Where an integration's address and sign-in are set, as its source names them:
/// `QBIT_URL, QBIT_USER and QBIT_PASS`.
fn sign_in_vars(i: &Integration) -> String {
    let user = i.kind.takes_user().then(|| {
        if i.source == "environment" {
            format!("{}_USER", i.url_var.trim_end_matches("_URL"))
        } else {
            format!("the `user` of integration {}", i.id)
        }
    });
    needs(
        i.kind.manifest(),
        &i.url_var,
        user.as_deref(),
        &i.secret_var,
    )
}

/// What an integration of a type needs set, as its manifest states it: the address, the user
/// name of a type that signs in with one, and the secret unless the type runs without one.
fn needs(m: &Manifest, url: &str, user: Option<&str>, secret: &str) -> String {
    let mut vars = vec![url];
    if m.takes_user {
        vars.extend(user);
    }
    if m.takes_user || !m.secret.optional {
        vars.push(secret);
    }
    match vars.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The edge token and who may read `/metrics`, as the workspace's configuration sets them.
/// A listed proxy without the token fails: its identity headers are refused, so nobody signs in
/// as the owner through it. With password sign-in on, such a proxy is a warning: a TLS proxy in
/// front of the password sign-in is listed and sends no identity. Either token still the
/// placeholder fails, as does one value for both. Pure, for its test; no token is ever printed.
fn edge_and_metrics(config: &Config) -> Vec<Line> {
    let b = &config.bootstrap;
    let edge_fix = "Set SINGULARR_EDGE_TOKEN (openssl rand -hex 32) and have the proxy send it as \
                    X-Edge-Token on every request";
    let (level, found) = match (b.edge_token_set, b.edge_token_placeholder) {
        (true, _) => (Level::Ok, "Set"),
        (false, true) => (Level::Fail, "Still the placeholder"),
        (false, false) if b.trusted_proxies.is_some() && b.password_sign_in => (
            Level::Warn,
            "Not set: identity headers from the listed proxy are refused; the owner signs in \
             with a password through it",
        ),
        (false, false) if b.trusted_proxies.is_some() => (
            Level::Fail,
            "Not set: identity headers from the listed proxy are refused, so nobody signs in as \
             the owner",
        ),
        (false, false) => (Level::Ok, "Not set; no trusted proxy"),
    };
    let metrics = if b.metrics_token_placeholder {
        (
            Level::Fail,
            "Metrics".to_string(),
            "SINGULARR_METRICS_TOKEN is still the placeholder".to_string(),
            Some("Set it to the token the scraper sends, or leave it empty for an open /metrics"),
        )
    } else if b.metrics_token_is_edge_token {
        (
            Level::Fail,
            "Metrics".to_string(),
            "SINGULARR_METRICS_TOKEN is the edge token: whoever scrapes /metrics holds it"
                .to_string(),
            Some("Give SINGULARR_METRICS_TOKEN a value of its own (openssl rand -hex 32)"),
        )
    } else if b.metrics_token.is_some() {
        (
            Level::Ok,
            "Metrics".to_string(),
            "/metrics answers only to SINGULARR_METRICS_TOKEN".to_string(),
            None,
        )
    } else {
        (
            Level::Warn,
            "Metrics".to_string(),
            "/metrics answers anyone who reaches the port".to_string(),
            Some(
                "Set SINGULARR_METRICS_TOKEN and give the scraper that bearer token, or keep the \
                 port private",
            ),
        )
    };
    vec![
        (
            level,
            "Edge token".to_string(),
            found.to_string(),
            Some(edge_fix),
        ),
        metrics,
    ]
}

/// The proxies a listener trusts, as a line: `SINGULARR_TRUSTED_PROXY_IPS` for the workspace,
/// `SINGULARR_REQUESTS_TRUSTED_PROXY_IPS` for the portal.
fn proxies(
    report: &mut Report,
    what: &str,
    var: &str,
    listed: &[std::net::IpAddr],
    unlisted: &str,
) {
    if listed.is_empty() {
        report.line(
            Level::Warn,
            what,
            &format!("{var} lists none: {unlisted}"),
            Some(&format!(
                "Set {var} to the address of the proxy in front, if there is one"
            )),
        );
    } else {
        let names: Vec<String> = listed.iter().map(|ip| ip.to_string()).collect();
        report.line(Level::Ok, what, &names.join(", "), None);
    }
}

/// The portal's role as the owner's login reads it: whether it exists, lacks a grant of this
/// version or still has what every login has.
async fn portal_role(report: &mut Report, pool: &sqlx::PgPool, config: &Config) {
    let role = config
        .portal_role
        .role
        .clone()
        .unwrap_or_else(|| singularr::requests::role::script_role().to_string());
    let rerun = "Restart Singularr: each start gives the role that serves the site the grants of its version. If it stays, run deploy/requests-role.sql as postgres";
    match requests_store::role_state(pool, &role).await {
        Ok(None) => report.line(
            Level::Ok,
            "Portal role",
            &format!("{role} does not exist (no portal)"),
            None,
        ),
        Ok(Some(state)) => {
            if state.missing.is_empty() && !state.inserts_end_markers {
                report.line(
                    Level::Ok,
                    "Portal role",
                    &format!("{role} has the grants of this version"),
                    None,
                );
            } else {
                let mut found = Vec::new();
                if !state.missing.is_empty() {
                    found.push(format!("lacks {}", state.missing.join(", ")));
                }
                if state.inserts_end_markers {
                    found.push("may still insert end markers".to_string());
                }
                report.line(
                    Level::Warn,
                    "Portal role",
                    &format!("{role} {}: the portal does not start", found.join("; ")),
                    Some(rerun),
                );
            }
            if state.public_powers {
                report.line(
                    Level::Warn,
                    "Portal role",
                    &format!(
                        "{role} may still take advisory locks, make temporary tables, large objects or tables in this database"
                    ),
                    Some("Run deploy/requests-role.sql as postgres"),
                );
            }
        }
        Err(e) => report.line(
            Level::Warn,
            "Portal role",
            &format!("{role} was not read: {e}"),
            None,
        ),
    }
}

/// The request site inside this process: whether it is served, where, and whether its database
/// login reads what the site needs.
async fn request_site(report: &mut Report, pool: &sqlx::PgPool, config: &Config) {
    let what = "Request site";
    let site = match &config.requests_site {
        RequestsSite::Off => {
            report.line(
                Level::Ok,
                what,
                "Not served (it has no address, or SINGULARR_REQUESTS_LISTEN is off)",
                None,
            );
            return;
        }
        RequestsSite::NoLogin => {
            report.line(
                Level::Ok,
                what,
                "Not served by this process: it has an address and no database login here. Set SINGULARR_REQUESTS_DB_PASSWORD to serve it from this process (Singularr then makes and keeps the site's role)",
                None,
            );
            return;
        }
        RequestsSite::Here(site) => site,
    };
    report.line(
        Level::Ok,
        what,
        &format!(
            "Served by this process on {} for {}",
            site.listen,
            redact_url(&site.public_url)
        ),
        None,
    );
    // The proxies the site believes for a visitor's address: its own list, or the workspace's
    // when it has none.
    proxies(
        report,
        "Request site proxies",
        FACE_PROXIES_VAR,
        &site.trusted_proxies,
        "each peer is a client of its own, and every visitor behind an unlisted proxy is one",
    );
    match singularr::face::within::pool(site, pool) {
        Ok(as_role) => {
            match requests_store::face_ready(&as_role).await {
                Ok(()) => report.line(
                    Level::Ok,
                    what,
                    "Its database login reads its views and makes its inserts, and no more",
                    None,
                ),
                Err(e) => report.line(Level::Fail, what, e.words(), None),
            }
            as_role.close().await;
        }
        Err(words) => report.line(Level::Fail, what, &words, None),
    }
}

/// `singularrd doctor` in the portal's container (`SINGULARR_FACE=requests`): its configuration,
/// its proxies, its database login and that login's grants, as its start and `/readyz` check them.
async fn run_portal() -> ExitCode {
    let mut report = Report { failed: false };
    let config = match RequestsFaceConfig::from_env() {
        Ok(config) => config,
        Err(e) => {
            report.line(
                Level::Fail,
                "Configuration",
                &e.to_string(),
                Some("Set the variable and restart"),
            );
            return ExitCode::FAILURE;
        }
    };
    report.line(
        Level::Ok,
        "Configuration",
        "Singularr Requests, read from the environment",
        None,
    );
    for warning in &config.warnings {
        report.line(
            Level::Warn,
            "Configuration",
            warning,
            Some("See the environment table in the README"),
        );
    }
    proxies(
        &mut report,
        "Proxies",
        FACE_PROXIES_VAR,
        &config.trusted_proxies,
        "each peer is a client of its own, and every visitor behind an unlisted proxy is one",
    );
    match db::connect_url(&config.database_url, 2).await {
        Err(e) => report.line(
            Level::Fail,
            "Database",
            &format!("{} unreachable: {e}", redact_url(&config.database_url)),
            Some("Check SINGULARR_REQUESTS_DATABASE_URL"),
        ),
        Ok(pool) => {
            match requests_store::face_ready(&pool).await {
                Ok(()) => report.line(
                    Level::Ok,
                    "Portal role",
                    "Reads every view and may make every insert of this version",
                    None,
                ),
                Err(e) => report.line(Level::Fail, "Portal role", e.words(), None),
            }
            match requests_store::face_has_public_powers(&pool).await {
                Ok(false) => {}
                Ok(true) => report.line(
                    Level::Warn,
                    "Portal role",
                    "May still take advisory locks, make temporary tables, large objects or tables in this database",
                    Some("Run deploy/requests-role.sql as postgres"),
                ),
                Err(e) => report.line(Level::Warn, "Portal role", &e.to_string(), None),
            }
        }
    }
    finish(report)
}

/// The doctor's last line and its exit status.
fn finish(report: Report) -> ExitCode {
    if report.failed {
        println!("doctor: a check failed");
        ExitCode::FAILURE
    } else {
        println!("doctor: all checks passed");
        ExitCode::SUCCESS
    }
}

pub async fn run() -> ExitCode {
    if matches!(Face::from_env(&ProcessEnv), Ok(Face::Requests)) {
        return run_portal().await;
    }
    let mut report = Report { failed: false };
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(e) => {
            report.line(
                Level::Fail,
                "Configuration",
                &e.to_string(),
                Some("Set the variable and restart"),
            );
            return ExitCode::FAILURE;
        }
    };
    report.line(
        Level::Ok,
        "Configuration",
        "Read from the environment",
        None,
    );
    // Integrations that are not configured get their own line below.
    let general = config
        .warnings
        .iter()
        .filter(|w| !w.starts_with("Integration ") && !w.starts_with("No download client"));
    for warning in general {
        report.line(
            Level::Warn,
            "Configuration",
            warning,
            Some("See the environment table in the README"),
        );
    }
    // A notification goes to the address it was judged at, so never through a proxy.
    if let Some(variable) = singularr::notify::service::proxy_variable() {
        report.line(
            Level::Warn,
            "Notifications",
            &format!("{variable} is set, and notifications do not go through it"),
            Some("Let the server reach each channel's destination directly"),
        );
    }
    if let Err(e) = singularr::notify::service::home_networks(
        &std::env::var("SINGULARR_HOME_NETWORKS").unwrap_or_default(),
    ) {
        report.line(
            Level::Fail,
            "SINGULARR_HOME_NETWORKS",
            &e,
            Some("List networks such as 2001:db8:5:6::/64, separated by commas"),
        );
    }

    for (level, what, found, hint) in edge_and_metrics(&config) {
        report.line(level, &what, &found, hint);
    }

    // Database and migrations. The libraries whose folders Singularr reads, for the folder checks
    // below.
    let mut folder_libraries = Vec::new();
    // The database for the lines on backups below, when it answers.
    let mut backup_pool = None;
    match db::connect(&config).await {
        Err(e) => report.line(
            Level::Fail,
            "Database",
            &match e {
                // The address itself cannot be used: the words say why and show it bare.
                sqlx::Error::Configuration(why) => why.to_string(),
                e => format!(
                    "{} unreachable: {e}",
                    redact_url(&config.bootstrap.database_url)
                ),
            },
            Some("Check DATABASE_URL and that the database exists"),
        ),
        Ok(pool) => {
            match store::ping(&pool).await {
                Ok(()) => report.line(
                    Level::Ok,
                    "Database",
                    &format!("{} reachable", redact_url(&config.bootstrap.database_url)),
                    None,
                ),
                Err(e) => report.line(
                    Level::Fail,
                    "Database",
                    &e.to_string(),
                    Some("Check the database server"),
                ),
            }
            match db::owner_may_lock(&pool).await {
                Ok(()) => report.line(
                    Level::Ok,
                    "Database login",
                    "May take the locks of the migrations and the journal",
                    None,
                ),
                Err(words) => report.line(Level::Fail, "Database login", &words, None),
            }
            portal_role(&mut report, &pool, &config).await;
            request_site(&mut report, &pool, &config).await;
            match db::pending_migrations(&pool).await {
                Ok(pending) if pending.is_empty() => {
                    report.line(Level::Ok, "Migrations", "All applied", None)
                }
                Ok(pending) => report.line(
                    Level::Warn,
                    "Migrations",
                    &format!("{} pending: {}", pending.len(), pending.join(", ")),
                    Some("Start the server once to apply them"),
                ),
                Err(e) => report.line(
                    Level::Fail,
                    "Migrations",
                    &e.to_string(),
                    Some("Check the database user's rights"),
                ),
            }
            // Before the migrations of library types are applied there are none to read.
            if let Ok(libraries) = folders::active(&pool, &folders::FOLDER_KINDS).await {
                folder_libraries = libraries;
            }
            backup_pool = Some(pool);
        }
    }

    proxies(
        &mut report,
        "Proxies",
        singularr::core::identity::TRUSTED_PROXIES_VAR,
        Edge::from_env(&ProcessEnv).trusted(),
        "no identity header is trusted, so nobody signs in through a proxy",
    );

    // Policy file.
    match policy::load(&config.policy_path) {
        Ok(loaded) => match loaded.warning {
            None => report.line(
                Level::Ok,
                "Policy",
                &format!(
                    "{}: {} {}, {}, {}, {}",
                    config.policy_path,
                    loaded.policy.policy.name,
                    loaded.policy.policy.version,
                    units::counted(loaded.policy.policy.traits.len() as i64, "trait", "traits"),
                    units::counted(
                        loaded.policy.policy.lanes.len() as i64,
                        "quality profile",
                        "quality profiles"
                    ),
                    units::counted(
                        loaded.policy.policy.protections.len() as i64,
                        "protection",
                        "protections"
                    )
                ),
                None,
            ),
            Some(warning) => report.line(
                Level::Warn,
                "Policy",
                &warning,
                Some("Add rules/policy.toml to the image or set SINGULARR_POLICY"),
            ),
        },
        Err(e) => report.line(Level::Fail, "Policy", &e.to_string(), Some("Fix the file")),
    }

    // Engines.
    let outbound = match allowlist(&config)
        .and_then(|allow| Outbound::new(allow, config.bootstrap.http_timeout))
    {
        Ok(outbound) => outbound,
        Err(e) => {
            report.line(
                Level::Fail,
                "Integrations",
                &e.to_string(),
                Some("Check the integration addresses"),
            );
            return ExitCode::FAILURE;
        }
    };
    let engines = EngineSet::from_config(&config, &outbound);
    for slot in engines.slots.iter().filter(|s| !s.configured) {
        let hint = match config.integration(&slot.id) {
            Some(i) => format!("Set {}", sign_in_vars(i)),
            None => format!("Set {}_URL", slot.id.to_uppercase()),
        };
        report.line(Level::Warn, &slot.id, "Not configured", Some(&hint));
    }
    for engine in &engines.arrs {
        let id = engine.engine().id.clone();
        let started = Instant::now();
        match engine.status().await {
            Ok(info) => report.line(
                Level::Ok,
                &id,
                &format!(
                    "{} {}, {} ms",
                    info.app.unwrap_or_else(|| "arr".to_string()),
                    info.version.unwrap_or_default(),
                    started.elapsed().as_millis()
                ),
                None,
            ),
            Err(e) => report.line(
                Level::Fail,
                &id,
                &e.to_string(),
                Some("401: wrong API key; no answer: wrong address or network path"),
            ),
        }
    }
    for client in &engines.download_clients {
        let started = Instant::now();
        match client.downloads().await {
            Ok(listed) => {
                let n = listed.len() as i64;
                let words = match client.protocol() {
                    Protocol::Torrent => units::counted(n, "torrent", "torrents"),
                    Protocol::Usenet => units::counted(n, "download", "downloads"),
                };
                report.line(
                    Level::Ok,
                    client.id(),
                    &format!("{words}, {} ms", started.elapsed().as_millis()),
                    None,
                );
            }
            Err(e) => {
                let hint = config
                    .integration(client.id())
                    .map(|i| format!("Check {}", sign_in_vars(i)));
                report.line(Level::Fail, client.id(), &e.to_string(), hint.as_deref());
            }
        }
    }

    for site in &engines.request_sites {
        let started = Instant::now();
        match site.status().await {
            Ok(info) => report.line(
                Level::Ok,
                site.id(),
                &format!(
                    "Seerr {}, {} ms",
                    info.version.unwrap_or_default(),
                    started.elapsed().as_millis()
                ),
                None,
            ),
            Err(e) => report.line(
                Level::Fail,
                site.id(),
                &e.to_string(),
                Some("401 or 403: wrong API key; no answer: wrong address or network path"),
            ),
        }
    }

    for server in &engines.media_servers {
        let started = Instant::now();
        match server.identity().await {
            Ok(identity) => report.line(
                Level::Ok,
                server.id(),
                &format!(
                    "{}{}, {} ms: {}",
                    server.kind(),
                    identity
                        .version
                        .map(|v| format!(" {v}"))
                        .unwrap_or_default(),
                    started.elapsed().as_millis(),
                    identity.name
                ),
                None,
            ),
            Err(e) => report.line(
                Level::Fail,
                server.id(),
                &e.to_string(),
                Some("401: wrong token or key; no answer: wrong address or network path"),
            ),
        }
    }

    if let Some(history) = &engines.play_history {
        let started = Instant::now();
        match history.status().await {
            Ok(info) => report.line(
                Level::Ok,
                history.id(),
                &format!(
                    "{} {}, {} ms",
                    info.app.unwrap_or_else(|| "Tautulli".to_string()),
                    info.version.unwrap_or_default(),
                    started.elapsed().as_millis()
                ),
                None,
            ),
            Err(e) => report.line(
                Level::Fail,
                history.id(),
                &e.to_string(),
                Some("A refusal: wrong API key; no answer: wrong address or network path"),
            ),
        }
    }

    for processor in &engines.processors {
        let started = Instant::now();
        match processor.status().await {
            Ok(status) => report.line(
                Level::Ok,
                processor.id(),
                &format!(
                    "{}{}, {} ms: {}",
                    processor.kind(),
                    status.version.map(|v| format!(" {v}")).unwrap_or_default(),
                    started.elapsed().as_millis(),
                    status.detail
                ),
                None,
            ),
            Err(e) => report.line(
                Level::Fail,
                processor.id(),
                &e.to_string(),
                Some("No answer: wrong address or network path"),
            ),
        }
    }

    for (level, what, found, hint) in media_lines(&config, &folder_libraries) {
        report.line(level, &what, &found, hint);
    }

    // The processing setup (singularr::processing::setup): each queue root in force and its
    // cache, set in Settings or pinned by the flows folder's controller file, lies apart from the
    // data, backups and flows folders, exists, is a folder, takes a file and lies on a mounted
    // volume. The saved settings are read when the database answers.
    let instance_text = config
        .bootstrap
        .instance_path
        .as_deref()
        .and_then(|path| std::fs::read_to_string(path).ok());
    let settings = Settings::new(&config, &ProcessEnv, instance_text.as_deref());
    let saved_roots_read = match backup_pool.as_ref() {
        Some(pool) => settings.reload(pool).await.is_ok(),
        None => false,
    };
    let processing = flows::setup(config.flows_path.as_deref(), &settings, true).await;
    let processor = engines
        .processors
        .iter()
        .any(|p| p.kind() == singularr::processing::controller::WORKER);
    for l in processing_setup::checked_roots(
        &processing,
        processor,
        saved_roots_read,
        &processing_setup::Mounts::read(),
        &processing_setup::own_folders(&config),
    ) {
        let level = match l.level {
            processing_setup::Level::Ok => Level::Ok,
            processing_setup::Level::Warn => Level::Warn,
            processing_setup::Level::Fail => Level::Fail,
        };
        report.line(level, &l.what, &l.found, Some(l.hint));
    }

    // The data folder: the one folder the server writes to (the location database, the media
    // tools' scratch files). The probe is the location loop's own: a file written, then removed.
    // The server runs without it. A folder that takes no file is a warning.
    let data = Path::new(&config.geoip.data_dir);
    match locations::writable(data) {
        Ok(()) => report.line(
            Level::Ok,
            "Data folder",
            &format!("{}, writable", data.display()),
            None,
        ),
        Err(e) => report.line(
            Level::Warn,
            "Data folder",
            &format!("{} takes no file: {e}", data.display()),
            Some("Mount a volume at SINGULARR_DATA_DIR, writable by uid 10001"),
        ),
    }

    // The media tools and the folder of their scratch files (core::media). Nothing needs them
    // yet: a missing one is a warning.
    for (what, program) in [("ffmpeg", media::FFMPEG), ("ffprobe", media::FFPROBE)] {
        match media::version(Path::new(program)).await {
            Ok(version) => report.line(Level::Ok, what, &format!("{version} at {program}"), None),
            Err(e) => report.line(
                Level::Warn,
                what,
                &e.to_string(),
                Some("The image carries it at /usr/local/bin. Outside the image, put it there"),
            ),
        }
    }
    match media::scratch_dir(Path::new(&config.geoip.data_dir)) {
        Ok(dir) => report.line(
            Level::Ok,
            "Scratch folder",
            &dir.display().to_string(),
            None,
        ),
        Err(e) => report.line(
            Level::Warn,
            "Scratch folder",
            &format!("{}/scratch: {e}", config.geoip.data_dir),
            Some("Mount the data folder (SINGULARR_DATA_DIR) writable by uid 10001"),
        ),
    }

    // Backups (singularr::backup): the tools, the folder, the last backup and the last check.
    let setup = singularr::backup::Setup::from_config(&config);
    for l in singularr::backup::doctor_lines(&setup, backup_pool.as_ref()).await {
        let level = if l.warn { Level::Warn } else { Level::Ok };
        report.line(level, l.what, &l.found, Some(l.hint));
    }

    // The hold after a restore (backup part B2): open, asked for by a restore, or none.
    if let Some(l) = singularr::backup::hold_line(backup_pool.as_ref()).await {
        let level = if l.warn { Level::Warn } else { Level::Ok };
        report.line(level, l.what, &l.found, Some(l.hint));
    }

    // Metadata providers: configured or not. They are not called here.
    for provider in ProviderSet::from_config(&config, &outbound).list() {
        if provider.configured {
            report.line(
                Level::Ok,
                &provider.id,
                &format!("Configured ({})", provider.host),
                None,
            );
        } else {
            let hint = provider.needs.map(|var| format!("Optional: set {var}"));
            report.line(Level::Warn, &provider.id, "Not configured", hint.as_deref());
        }
    }

    finish(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use singularr_sdk::manifest::{CountWords, Group, Kind, Maturity, PassSpec, SecretSpec};

    /// A type no build lists, stated as a manifest alone.
    static SAMPLE: Manifest = Manifest {
        type_id: "sample",
        name: "Sample",
        label: "Sample Server",
        kinds: &[Kind::PlayHistory],
        group: Group::Server,
        role: "plays",
        description: "Plays and users",
        reads: &["Plays", "Users"],
        env_prefixes: &["SAMPLE"],
        secret: SecretSpec {
            key: "token",
            label: "Token",
            env_suffix: "TOKEN",
            optional: false,
            help: None,
        },
        takes_user: true,
        web_url: false,
        default_address: "http://sample:8400",
        max_instances: Some(1),
        actions: &[],
        passes: &[PassSpec {
            field: "syncEvery",
            label: "Sync interval",
            setting: "jobs.plays.historyEvery",
        }],
        counts: &[CountWords {
            key: "plays",
            one: "play",
            many: "plays",
        }],
        maturity: Maturity::Untested,
        http: singularr_sdk::http::HttpProfile::DEFAULT,
    };

    /// The doctor names what a type needs from its manifest: a new type's line needs no other
    /// edit. A type that runs without its secret and signs in with no user needs its address.
    #[test]
    fn the_doctor_names_what_a_type_s_manifest_says_it_needs() {
        assert_eq!(
            needs(&SAMPLE, "SAMPLE_URL", Some("SAMPLE_USER"), "SAMPLE_TOKEN"),
            "SAMPLE_URL, SAMPLE_USER and SAMPLE_TOKEN"
        );
        let alone = Manifest {
            takes_user: false,
            secret: SecretSpec {
                optional: true,
                ..SAMPLE.secret
            },
            ..SAMPLE
        };
        assert_eq!(
            needs(&alone, "SAMPLE_URL", None, "SAMPLE_TOKEN"),
            "SAMPLE_URL"
        );
        let keyed = Manifest {
            takes_user: false,
            ..SAMPLE
        };
        assert_eq!(
            needs(&keyed, "SAMPLE_URL", None, "SAMPLE_TOKEN"),
            "SAMPLE_URL and SAMPLE_TOKEN"
        );
        let plex = singularr::core::config::IntegrationType::Plex.manifest();
        assert_eq!(
            needs(plex, "PLEX_URL", None, "PLEX_TOKEN"),
            "PLEX_URL and PLEX_TOKEN"
        );
    }

    /// The edge token and `/metrics` as the doctor reads them: a proxy listed without a token
    /// fails, since its identity headers are refused and nobody signs in as the owner through
    /// it; `/metrics` open to anyone who reaches the port is a warning, behind its token it is
    /// fine. No line shows a token.
    #[test]
    fn the_doctor_reports_the_edge_token_and_who_reads_the_metrics() {
        use std::collections::BTreeMap;
        let line = |vars: &[(&'static str, &'static str)], what: &str| {
            let mut env = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
            env.extend(vars.iter().copied());
            let config = Config::from(&env).unwrap();
            edge_and_metrics(&config)
                .into_iter()
                .find(|l| l.1 == what)
                .map(|l| (l.0, format!("{} {}", l.2, l.3.unwrap_or_default())))
        };
        let proxy = ("SINGULARR_TRUSTED_PROXY_IPS", "192.0.2.10");
        let password_off = ("SINGULARR_PASSWORD_SIGN_IN", "off");
        let (level, text) = line(&[proxy, password_off], "Edge token").expect("an edge token line");
        assert_eq!(level, Level::Fail, "{text}");
        assert!(
            text.contains("refused") && text.contains("X-Edge-Token"),
            "{text}"
        );
        // With password sign-in on, the listed proxy may be the TLS proxy in front of it.
        let (level, text) = line(&[proxy], "Edge token").expect("an edge token line");
        assert_eq!(level, Level::Warn, "{text}");
        assert!(text.contains("password"), "{text}");
        let token = ("SINGULARR_EDGE_TOKEN", "edge-s3cret");
        let (level, text) = line(&[proxy, token], "Edge token").expect("an edge token line");
        assert_eq!(level, Level::Ok, "{text}");
        assert!(!text.contains("edge-s3cret"), "{text}");
        let (level, _) = line(&[proxy, ("SINGULARR_EDGE_TOKEN", "CHANGEME")], "Edge token")
            .expect("an edge token line");
        assert_eq!(level, Level::Fail);

        let (level, text) = line(&[], "Metrics").expect("a metrics line");
        assert_eq!(level, Level::Warn, "{text}");
        assert!(text.contains("SINGULARR_METRICS_TOKEN"), "{text}");
        let scrape = ("SINGULARR_METRICS_TOKEN", "scrape-s3cret");
        let (level, text) = line(&[scrape], "Metrics").expect("a metrics line");
        assert_eq!(level, Level::Ok, "{text}");
        assert!(!text.contains("scrape-s3cret"), "{text}");

        // The placeholder, in any case, fails for either token: it is no token.
        for placeholder in ["CHANGEME", "changeme"] {
            let (level, text) = line(
                &[proxy, ("SINGULARR_EDGE_TOKEN", placeholder)],
                "Edge token",
            )
            .expect("an edge token line");
            assert_eq!(level, Level::Fail, "{placeholder}: {text}");
            let (level, text) = line(&[("SINGULARR_METRICS_TOKEN", placeholder)], "Metrics")
                .expect("a metrics line");
            assert_eq!(level, Level::Fail, "{placeholder}: {text}");
        }
        // One value for both tokens fails: whoever scrapes /metrics would hold the edge's token.
        let same = ("SINGULARR_METRICS_TOKEN", "edge-s3cret");
        let (level, text) = line(&[proxy, token, same], "Metrics").expect("a metrics line");
        assert_eq!(level, Level::Fail, "{text}");
        assert!(!text.contains("edge-s3cret"), "{text}");
    }

    /// N4. The doctor reads each media mount, then each folder of a music, home video or other
    /// video library under its own type's mount: a mount that is not there, a folder outside its
    /// mount and a folder that is gone are each a warning with its hint.
    #[test]
    fn the_doctor_reads_each_mount_and_each_library_folder_under_its_mount() {
        let base = std::env::temp_dir().join(format!("mq-doctor-{}", std::process::id()));
        std::fs::create_dir_all(base.join("music/a/Artist")).unwrap();
        std::fs::create_dir_all(base.join("videos/c")).unwrap();
        let path = |p: &str| base.join(p).display().to_string();
        let (music, home, videos) = (path("music"), path("home"), path("videos"));
        let env = std::collections::BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("SINGULARR_MUSIC_ROOT", music.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", home.as_str()),
            ("SINGULARR_VIDEOS_ROOT", videos.as_str()),
        ]);
        let config = Config::from(&env).unwrap();
        let library = |kind: &str, name: &str, folder: String| folders::FolderLibrary {
            id: format!("lib-{name}"),
            kind: kind.to_string(),
            name: name.to_string(),
            folders: vec![folder],
            overlap: None,
        };
        let lines = media_lines(
            &config,
            &[
                library("music", "Records", path("music/a")),
                library("video", "Clips", path("videos/c")),
                library("video", "Elsewhere", path("music/a")),
                library("music", "Gone", path("music/gone")),
            ],
        );
        let seen: Vec<(Level, &str)> = lines.iter().map(|(l, w, _, _)| (*l, w.as_str())).collect();
        assert_eq!(
            seen,
            [
                (Level::Ok, "Music mount"),
                (Level::Warn, "Home videos mount"),
                (Level::Ok, "Other videos mount"),
                (Level::Ok, "Library Records"),
                (Level::Ok, "Library Clips"),
                (Level::Warn, "Library Elsewhere"),
                (Level::Warn, "Library Gone"),
            ]
        );
        assert_eq!(lines[0].2, format!("{music}, 1 entry"));
        assert_eq!(lines[3].2, format!("{}, 1 entry", path("music/a")));
        assert!(lines[5].2.contains("outside the mount"), "{}", lines[5].2);
        assert!(lines[6].2.contains("cannot be read"), "{}", lines[6].2);
        assert_eq!(
            lines[1].3,
            Some("Mount it read-only, readable by uid 10001")
        );
        assert!(
            lines[5]
                .3
                .is_some_and(|h| h.starts_with("Choose the folder again"))
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
