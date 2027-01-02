//! Start the server: read the configuration, load the policy, connect and migrate the
//! database, build the engines, start the sync loops, serve the API and the web client.

use axum::Router;
use singularr::api::state::{AppState, ConnectionUpdates, Inner};
use singularr::core::config::{Config, Face, ProcessEnv, RequestsFaceConfig, RequestsSite};
use singularr::core::identity::{self, Edge};
use singularr::core::journal::Journal;
use singularr::core::outbound::{Allowlist, Outbound};
use singularr::core::{db, http, observe};
use singularr::engines::service::{EngineSet, allowlist};
use singularr::front;
use singularr::homemovies::service::HomeMovies;
use singularr::lifecycle::sync::{self, SyncDeps};
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::plays::service::PlaysDeps;
use singularr::policy;
use singularr::processing::flows;
use singularr::processing::service::ProcessingDeps;
use singularr::releases::assess::Assessor;
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use singularr_platform::credentials::KeyPlace;
use singularr_platform::signin::{self, SignIn};
use std::net::SocketAddr;
use std::sync::Arc;

/// Where the server listens: `SINGULARR_LISTEN`, `0.0.0.0:3000` when it is not set. The one
/// reader of the variable, so the server and the judgment of notification addresses agree.
fn listen_address() -> Result<SocketAddr, String> {
    std::env::var("SINGULARR_LISTEN")
        .unwrap_or_else(|_| "0.0.0.0:3000".to_string())
        .parse()
        .map_err(|e| format!("SINGULARR_LISTEN is not an address: {e}"))
}

pub fn init_logging() {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

/// What a listener allows, said once at its start.
fn log_limits(limits: &http::ServeLimits) {
    tracing::info!(
        first_head_secs = limits.first_head.as_secs(),
        idle_secs = limits.idle.as_secs(),
        body_secs = limits.body.as_secs(),
        send_secs = limits.send.as_secs(),
        connections = limits.connections,
        per_peer = limits.per_peer,
        per_site = limits.per_site,
        proxies = limits.proxies,
        listed = limits.listed.len(),
        "connection limits"
    );
}

/// Start the face `SINGULARR_FACE` names: the owner's Singularr (the default) or Singularr Requests.
pub async fn serve() -> Result<(), String> {
    match Face::from_env(&ProcessEnv).map_err(|e| e.to_string())? {
        Face::Owner => serve_owner().await,
        Face::Requests => serve_requests().await,
    }
}

/// Singularr Requests: its own configuration, its own database role, the request routes alone.
/// It runs no migration and starts no loop: the full process owns the schema and the work.
async fn serve_requests() -> Result<(), String> {
    init_logging();
    let config = RequestsFaceConfig::from_env().map_err(|e| e.to_string())?;
    println!("{config}");
    for warning in &config.warnings {
        tracing::warn!("{warning}");
    }
    let pool = db::connect_url(&config.database_url, config.db_max_connections)
        .await
        .map_err(|e| match e {
            // The address itself cannot be used: the words say why and show it bare.
            sqlx::Error::Configuration(why) => {
                format!("SINGULARR_REQUESTS_DATABASE_URL cannot be used: {why}")
            }
            e => format!(
                "the database is not reachable: {e}. Check SINGULARR_REQUESTS_DATABASE_URL (now {}).",
                singularr::core::config::redact_url(&config.database_url)
            ),
        })?;
    // The most connections this process holds, said once (#250).
    singularr::lifecycle::pools::Ceiling::default()
        .pool("requests", &pool)
        .report();
    // Every view the portal reads and every insert it makes, as its role (the same check as
    // /readyz): a role behind this version stops the start with fixed words.
    if let Err(e) = singularr::requests::store::face_ready(&pool).await {
        tracing::error!(error = %e, "the portal's start check failed");
        return Err(e.words().to_string());
    }
    match singularr::requests::store::face_has_public_powers(&pool).await {
        Ok(true) => tracing::warn!(
            "The portal's database role can still take advisory locks, make temporary tables or large objects in this database. Run deploy/requests-role.sql as a superuser (postgres) to take them from every login but the owner."
        ),
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(error = %e, "what the portal's role may do in the database was not read")
        }
    }
    let allow = Allowlist::for_requests_face();
    for (origin, rule) in allow.hosts() {
        tracing::info!(target: "singularr::outbound", origin = %origin, label = %rule.label, read_only = rule.read_only, "outbound allowlist");
    }
    let outbound = Outbound::new(allow, config.http_timeout).map_err(|e| e.to_string())?;
    let addr = listen_address()?;
    let public = config.public_url.clone();
    let limits = singularr::face::routes::serve_limits(&config);
    let app = singularr::face::routes::router(singularr::face::routes::FaceState::new(
        config, pool, outbound,
    ));
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    log_limits(&limits);
    tracing::info!("Singularr Requests is listening on http://{addr} for {public}");
    http::serve(listener, app, limits, http::shutdown_signal())
        .await
        .map_err(|e| format!("the server stopped: {e}"))
}

/// The request site inside this process, as its start left it (`face::within`).
#[derive(Clone)]
enum SiteState {
    /// Not served by this process.
    Off,
    /// It is to be served and its start has not ended.
    Starting,
    /// It is to be served and is not: the words the start said.
    Failed(String),
    /// Served: its pool, which the readiness asks, and what its routes work with.
    Serving(sqlx::PgPool, singularr::face::routes::FaceState),
}

impl SiteState {
    /// Whether Singularr with this site is ready: a site this process is to serve counts. A
    /// site that is not served, or whose role cannot read what it needs, is not ready.
    async fn ready(&self) -> Result<(), String> {
        match self {
            SiteState::Off => Ok(()),
            SiteState::Starting => Err("The request site is starting.".to_string()),
            SiteState::Failed(words) => Err(format!("request site: {words}")),
            SiteState::Serving(pool, _) => singularr::requests::store::face_ready(pool)
                .await
                .map_err(|e| format!("request site: {}", e.words())),
        }
    }

    /// Titles are looked up with this TMDB token from now on.
    fn use_token(&self, token: Option<String>) {
        if let SiteState::Serving(_, face) = self {
            face.use_token(token);
        }
    }
}

/// Start the request site on its own port, when this process is to serve it. A site that cannot
/// be started is an error in the log, once: Singularr itself starts, and is not ready until the
/// site is mended and Singularr starts again. `stop` ends it with Singularr.
async fn start_requests_site(
    config: &Config,
    pool: &sqlx::PgPool,
    stop: tokio::sync::watch::Receiver<bool>,
) -> (SiteState, Option<tokio::task::JoinHandle<()>>) {
    let site = match &config.requests_site {
        RequestsSite::Off => return (SiteState::Off, None),
        RequestsSite::NoLogin => {
            tracing::info!(
                "The request site has an address and this process no database login for it: it is not served here. Set SINGULARR_REQUESTS_DB_PASSWORD (Singularr then makes and keeps the site's role) to serve it from this process."
            );
            return (SiteState::Off, None);
        }
        RequestsSite::Here(site) => site,
    };
    let failed = |words: String| {
        tracing::error!("{words}");
        (SiteState::Failed(words), None)
    };
    let key = KeyPlace {
        dir: std::path::PathBuf::from(&config.geoip.data_dir),
        deployment: config.connection_key.clone(),
    };
    let within = match singularr::face::within::build(config, site, pool, &key) {
        Ok(within) => within,
        Err(words) => return failed(words),
    };
    let listener = match tokio::net::TcpListener::bind(&within.listen).await {
        Ok(listener) => listener,
        Err(e) => {
            return failed(format!(
                "The request site cannot listen on {}: {e}. Set SINGULARR_REQUESTS_LISTEN to a free address, or to off.",
                within.listen
            ));
        }
    };
    // The site's own check, as it makes it alone. It is served either way: its pages and its
    // /readyz say what is wrong until the role is mended, and need no restart after.
    match within.check().await {
        Ok(()) => match singularr::requests::store::face_has_public_powers(&within.pool).await {
            Ok(true) => tracing::warn!(
                "The request site's database role can still take advisory locks, make temporary tables or large objects in this database. Run deploy/requests-role.sql as a superuser (postgres) to take them from every login but the owner."
            ),
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(error = %e, "what the request site's role may do in the database was not read")
            }
        },
        Err(e) => {
            tracing::error!(error = %e, "the request site's start check failed: {}", e.words())
        }
    }
    for (origin, rule) in within.allow.hosts() {
        tracing::info!(target: "singularr::outbound", origin = %origin, label = %rule.label, read_only = rule.read_only, "outbound allowlist of the request site");
    }
    log_limits(&within.limits);
    tracing::info!(
        "Singularr Requests is listening on http://{} for {}",
        within.listen,
        within.public_url
    );
    let (site_pool, face) = (within.pool.clone(), within.face.clone());
    let task = tokio::spawn(async move {
        let mut stop = stop;
        let served = http::serve(listener, within.app, within.limits, async move {
            let _ = stop.wait_for(|s| *s).await;
        })
        .await;
        if let Err(e) = served {
            tracing::error!(error = %e, "the request site stopped");
        }
    });
    (SiteState::Serving(site_pool, face), Some(task))
}

async fn serve_owner() -> Result<(), String> {
    init_logging();
    // /metrics: HTTP requests by route and status from the layer, the rest from the app.
    // The install sets the recorder, so it comes before anything records a metric.
    let metrics = front::Metrics::install();
    let config = Config::from_env().map_err(|e| e.to_string())?;
    if config.bootstrap.edge_token_placeholder {
        // The identity middleware would take the placeholder for the token, which anyone can
        // guess.
        return Err(
            "SINGULARR_EDGE_TOKEN is still the placeholder CHANGEME. Set it to the edge's token, the value the proxy sends as X-Edge-Token."
                .to_string(),
        );
    }
    if config.bootstrap.metrics_token_placeholder {
        // /metrics would answer anyone while the token reads as set.
        return Err(
            "SINGULARR_METRICS_TOKEN is still the placeholder CHANGEME. Set it to the token the scraper sends, or leave it empty for an open /metrics."
                .to_string(),
        );
    }
    let metrics = metrics.with_token(config.bootstrap.metrics_token.as_deref());
    if metrics.guarded() {
        tracing::info!("/metrics answers only to SINGULARR_METRICS_TOKEN");
    }

    let pool = db::connect(&config).await.map_err(|e| match e {
        // The address itself cannot be used: the words say why and show it bare.
        sqlx::Error::Configuration(why) => format!("DATABASE_URL cannot be used: {why}"),
        e => format!(
            "the database is not reachable: {e}. Check DATABASE_URL (now {}) and that the database exists.",
            singularr::core::config::redact_url(&config.bootstrap.database_url)
        ),
    })?;
    db::migrate(&pool)
        .await
        .map_err(|e| format!("the migrations could not be applied: {e}"))?;
    tracing::info!("database migrations are applied");
    let config = singularr::engines::manager_connection::apply(&pool, config)
        .await
        .map_err(|_| "Could not resolve saved manager connections".to_owned())?;
    // Print the redacted startup diagnostics after resolving workspace keys.
    println!("{config}");
    // The portal's role: made and kept with a portal password, and a role that already serves the
    // site gets this version's grants either way (requests::role). A refusal is one warning. The
    // start goes on.
    singularr::requests::role::keep(&pool, &config.portal_role)
        .await
        .log();
    let addr = listen_address()?;
    // No proxy is trusted until one is listed, and a fresh install says so here.
    let edge = Edge::from_env(&ProcessEnv);
    // The listed proxies share the listener's places for proxies, and none counts as a peer.
    let listed_proxies = edge.trusted().to_vec();
    if edge.trusted().is_empty() {
        tracing::warn!(
            "SINGULARR_TRUSTED_PROXY_IPS lists no proxy: no identity header is trusted, so nobody signs in through a proxy until it names the proxy's address"
        );
    } else if edge.token_configured() {
        tracing::info!(
            "identity headers are trusted from {:?} with the edge token",
            edge.trusted()
        );
    } else {
        // A listed proxy without the token: its identity headers are refused (identity).
        tracing::warn!(
            "SINGULARR_EDGE_TOKEN is not set: identity headers are refused, so nobody signs in as the owner through the proxy; set it and have the proxy send it as X-Edge-Token"
        );
    }

    let journal = Journal::new();
    // The owner's built-in sign-in: one for the process, so its sessions outlast a change of
    // connection.
    let sign_in = SignIn::new(
        pool.clone(),
        journal.clone(),
        signin::Settings::from_bootstrap(&config.bootstrap),
        edge.token_configured(),
        edge.trusted().to_vec(),
        Some(KeyPlace {
            dir: std::path::PathBuf::from(&config.geoip.data_dir),
            deployment: config.connection_key.clone(),
        }),
    );
    announce_sign_in(&sign_in).await;
    let gauges = sync::spawn_gauges(
        pool.clone(),
        config
            .placement_socket
            .clone()
            .map(std::path::PathBuf::from),
    );
    let (requested, mut requests) = tokio::sync::watch::channel(0);
    let (applied, _) = tokio::sync::watch::channel(-1);
    let (services, _) = tokio::sync::watch::channel(-1);
    let updates = Arc::new(ConnectionUpdates {
        bootstrap: config,
        pool: pool.clone(),
        requested,
        applied,
        services,
    });
    let first = effective_connection(&pool, &updates.bootstrap).await?;
    let (revision, trusted) = (first.revision, first.trusted);
    let mut loaded = (first.revision, first.services);
    let token = first.config.tmdb_token.clone();
    let initial = owner_generation(
        first.config,
        revision,
        trusted,
        true,
        journal.clone(),
        updates.clone(),
        metrics.clone(),
        sign_in.clone(),
    )
    .await?;
    let current = Arc::new(tokio::sync::RwLock::new(initial.routes()));
    updates
        .applied
        .send_replace(if trusted { revision } else { -1 });
    updates.services.send_replace(loaded.1);
    let live = current.clone();
    let database_ready = db::ready_check(pool.clone());
    let control = pool.clone();
    // The request site this process serves counts for its readiness.
    let site = Arc::new(tokio::sync::RwLock::new(
        match &updates.bootstrap.requests_site {
            RequestsSite::Here(_) => SiteState::Starting,
            RequestsSite::Off | RequestsSite::NoLogin => SiteState::Off,
        },
    ));
    let site_now = site.clone();
    let ready: http::ReadyCheck = Arc::new(move || {
        let live = live.clone();
        let database_ready = database_ready.clone();
        let control = control.clone();
        let site_now = site_now.clone();
        Box::pin(async move {
            let authority = {
                let live = live.read().await;
                if live.replacing {
                    return Err("The workspace is applying a connection change.".into());
                }
                live.authority
            };
            if let Some(authority) = authority
                && !authority.ready(&control).await
            {
                return Err("The workspace is reconnecting to the database.".into());
            }
            database_ready().await?;
            let site = site_now.read().await.clone();
            site.ready().await
        })
    });
    let app = front::router_with(current.clone(), edge, sign_in.clone(), ready, &metrics);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    let limits = http::ServeLimits::WORKSPACE.with_proxies(&listed_proxies);
    log_limits(&limits);
    tracing::info!("Singularr is listening on http://{addr}");

    let (stopping, mut stop) = tokio::sync::watch::channel(false);
    let mut serving = tokio::spawn(http::serve(listener, app, limits, async move {
        let _ = stop.wait_for(|s| *s).await;
    }));
    // The request site, on a port of its own, after the owner's listener has its address.
    let (site_state, mut site_serving) =
        start_requests_site(&updates.bootstrap, &pool, stopping.subscribe()).await;
    site_state.use_token(token);
    *site.write().await = site_state;
    let mut shutdown = std::pin::pin!(http::shutdown_signal());
    let mut installed = Some(initial);
    let mut check = tokio::time::interval(std::time::Duration::from_secs(4));
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            served = &mut serving => {
                if let Some(old) = installed.take() { old.stop().await; }
                gauges.abort();
                return served.map_err(|e| e.to_string())?.map_err(|e| e.to_string());
            }
            _ = check.tick() => {}
            _ = requests.changed() => {}
        }
        if let Some(installed) = &mut installed {
            let live = match &mut installed.lease {
                Some(lease) => lease.alive().await,
                None => true,
            };
            let durable = if live {
                match saved_revisions(&pool).await {
                    Ok(revisions) => Some(revisions),
                    Err(_) => continue,
                }
            } else {
                None
            };
            // Restore a repaired key without another save or a process restart.
            if durable == Some(loaded)
                && (installed.lease.is_some()
                    || !effective_connection(&pool, &updates.bootstrap)
                        .await
                        .is_ok_and(|next| next.trusted))
            {
                continue;
            }
        }

        // Stop admitting work on the retired adapter, then drain its workers and active
        // HTTP handlers before replacing the read model or acknowledging the new revision.
        current.write().await.replacing = true;
        updates.applied.send_replace(-1);
        updates.services.send_replace(-1);
        if let Some(old) = installed.take()
            && !old.drain(&mut shutdown).await
        {
            break;
        }
        let result = async {
            let next = effective_connection(&pool, &updates.bootstrap).await?;
            let saved = (next.revision, next.services);
            let token = next.config.tmdb_token.clone();
            let generation = owner_generation(
                next.config,
                next.revision,
                next.trusted,
                false,
                journal.clone(),
                updates.clone(),
                metrics.clone(),
                sign_in.clone(),
            )
            .await?;
            Ok::<_, String>((saved, generation, token))
        }
        .await;
        match result {
            Ok((next, generation, token)) => {
                site.read().await.use_token(token);
                *current.write().await = generation.routes();
                let effective = generation.lease.is_some();
                installed = Some(generation);
                loaded = next;
                updates
                    .applied
                    .send_replace(if effective { next.0 } else { -1 });
                updates.services.send_replace(next.1);
                tracing::info!(
                    revision = next.0,
                    services = next.1,
                    "Saved connections applied"
                );
            }
            Err(e) => tracing::warn!(error = %e, "owner runtime could not be started; retrying"),
        }
    }
    stopping.send_replace(true);
    if let Some(old) = installed {
        old.stop().await;
    }
    gauges.abort();
    // Event streams can outlive an HTTP shutdown. Workers are drained before the process ends.
    if tokio::time::timeout(std::time::Duration::from_secs(3), &mut serving)
        .await
        .is_err()
    {
        serving.abort();
    }
    if let Some(site_serving) = &mut site_serving
        && tokio::time::timeout(std::time::Duration::from_secs(3), &mut *site_serving)
            .await
            .is_err()
    {
        site_serving.abort();
    }
    Ok(())
}

/// The configuration with what is saved laid over it.
struct Effective {
    /// Of the media server's connection, and of the services' together.
    revision: i64,
    services: i64,
    config: Config,
    /// False: the saved media server cannot be used. What stands without it goes on.
    trusted: bool,
}

/// What is saved now, as [`Effective`] counts it.
async fn saved_revisions(
    pool: &sqlx::PgPool,
) -> Result<(i64, i64), singularr::core::error::AppError> {
    use singularr::engines::{connection, service_connection};
    Ok((
        connection::revision(pool).await?,
        service_connection::revision(pool).await?,
    ))
}

async fn effective_connection(
    pool: &sqlx::PgPool,
    bootstrap: &Config,
) -> Result<Effective, String> {
    let (revision, config, trusted) = effective_server(pool, bootstrap).await?;
    let (services, config) = singularr::engines::service_connection::apply(pool, config)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Effective {
        revision,
        services,
        config,
        trusted,
    })
}

async fn effective_server(
    pool: &sqlx::PgPool,
    bootstrap: &Config,
) -> Result<(i64, Config, bool), String> {
    use singularr::engines::connection::{self, ConnectionSource};
    let resolved = match connection::resolve(pool, bootstrap).await {
        Ok(resolved) => resolved,
        Err(singularr::core::error::AppError::Db(e)) => return Err(e.to_string()),
        Err(_) => {
            // The owner can still restore the key or explicitly disconnect an unreadable
            // saved credential. A failed decrypt never puts the old adapter back in service.
            let revision = connection::revision(pool)
                .await
                .map_err(|e| e.to_string())?;
            tracing::error!(revision, "Saved Plex credential is unavailable");
            return Ok((revision, bootstrap.clone(), false));
        }
    };
    let effective = match (resolved.view.source, resolved.server) {
        (ConnectionSource::Saved, Some(server)) => {
            match connection::with_saved_plex(bootstrap, &server) {
                Ok(config) => config,
                Err(_) => {
                    tracing::warn!(
                        revision = resolved.revision,
                        "Saved Plex connection conflicts with deployment settings"
                    );
                    return Ok((resolved.revision, bootstrap.clone(), false));
                }
            }
        }
        _ => bootstrap.clone(),
    };
    Ok((resolved.revision, effective, true))
}

/// One complete set of consumers of the same immutable configuration and transport.
struct Generation {
    router: Router,
    browse: tokio::task::JoinHandle<()>,
    /// The requests' fulfillment, with the jobs (#66).
    fulfillment: Option<tokio::task::JoinHandle<()>>,
    /// The searches again of failed downloads, with the jobs (GitHub #12).
    failed_searches: Option<tokio::task::JoinHandle<()>>,
    /// The searches the libraries' schedules make, with the jobs (#648).
    scheduled: Option<tokio::task::JoinHandle<()>>,
    /// The searches for the libraries' missing subtitles, with the jobs (#662).
    subtitles: Option<tokio::task::JoinHandle<()>>,
    /// The removal of what the owner's rules let go, with the jobs (#677).
    retention: Option<tokio::task::JoinHandle<()>>,
    /// The titles added from lists, with the jobs (#712).
    title_lists: Option<tokio::task::JoinHandle<()>>,
    jobs: Option<singularr::lifecycle::jobs::Jobs>,
    sync: Option<sync::SyncHandle>,
    lease: Option<singularr::lifecycle::plex_runtime::Lease>,
    fenced: Option<sqlx::PgPool>,
    /// The Plex calls' permits (`plex_runtime::permits`). The old router keeps a handle until
    /// the next generation is in place. After `stop` only calls already holding
    /// a permit can still use the old pool (#250, #270).
    permits: Option<sqlx::PgPool>,
    plex_id: Option<String>,
}

impl Generation {
    fn routes(&self) -> front::Current {
        front::Current {
            router: self.router.clone(),
            authority: self.lease.as_ref().map(|lease| lease.authority),
            replacing: false,
        }
    }

    async fn stop(self) {
        self.drain(std::future::ready(())).await;
    }

    /// Retire this generation. Only a process exit can leave a permit
    /// outstanding. Return true when a replacement may start.
    async fn drain(self, shutdown: impl std::future::Future<Output = ()>) -> bool {
        self.browse.abort();
        let _ = self.browse.await;
        if let Some(fulfillment) = self.fulfillment {
            fulfillment.abort();
            let _ = fulfillment.await;
        }
        if let Some(searches) = self.failed_searches {
            searches.abort();
            let _ = searches.await;
        }
        if let Some(scheduled) = self.scheduled {
            scheduled.abort();
            let _ = scheduled.await;
        }
        if let Some(subtitles) = self.subtitles {
            subtitles.abort();
            let _ = subtitles.await;
        }
        if let Some(retention) = self.retention {
            retention.abort();
            let _ = retention.await;
        }
        if let Some(lists) = self.title_lists {
            lists.abort();
            let _ = lists.await;
        }
        if let Some(sync) = &self.sync {
            sync.stop();
        }
        if let Some(jobs) = self.jobs {
            jobs.stop().await;
        }
        if let Some(pool) = self.fenced {
            pool.close().await;
        }
        // Closing stops new borrowers immediately. An outstanding call can
        // keep its permit longer than the shutdown grace. Its connection
        // closes on return even if this generation has stopped waiting.
        let mut drained = true;
        if let Some(pool) = self.permits {
            let mut close = std::pin::pin!(pool.close());
            if tokio::time::timeout(std::time::Duration::from_secs(3), &mut close)
                .await
                .is_err()
            {
                tracing::warn!("Plex permits are still in use after three seconds");
                // A replacement would open a second pool and exceed the
                // connection ceiling. Keep draining unless the process exits.
                tokio::select! {
                    biased;
                    _ = shutdown => drained = false,
                    _ = close => {}
                }
            }
        }
        // The authority's session ends with its lease. No further calls can
        // borrow from these pools. Clear their gauges until the next start.
        drop(self.lease);
        singularr::lifecycle::pools::stopped();
        if let Some(id) = self.plex_id {
            singularr::core::checks::recent().forget(&id);
        }
        drained
    }
}

/// `singularrd setup-code` and `singularrd reset-password`: a new one-time code for the owner
/// account, for the console only (`front::owner_code`). Nothing is migrated: the server's start
/// applies the migrations.
pub async fn owner_code(reset: bool) -> Result<String, String> {
    let config = Config::from_env().map_err(|e| e.to_string())?;
    let pool = db::connect(&config).await.map_err(|e| {
        format!(
            "the database is not reachable: {e}. Check DATABASE_URL (now {}).",
            singularr::core::config::redact_url(&config.bootstrap.database_url)
        )
    })?;
    let edge = Edge::from_env(&ProcessEnv);
    front::owner_code(pool, &config.bootstrap, &edge, reset).await
}

/// Say how the owner signs in. With no owner account yet, print the setup code on the console,
/// where only someone who runs the server reads it; it never goes to the log. An authenticator
/// key an earlier version stored as it is is sealed first, with password sign-in on or off.
async fn announce_sign_in(sign_in: &SignIn) {
    if !sign_in.password_on() {
        tracing::info!("password sign-in is off (SINGULARR_PASSWORD_SIGN_IN)");
        if let Err(e) = sign_in.seal_stored_keys().await {
            tracing::warn!(error = %e, "the authenticator key could not be sealed");
        }
        return;
    }
    match sign_in.prepare().await {
        Ok(Some(code)) => println!("{}", signin::setup_banner(&code)),
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(error = %e, "the setup code could not be made; run `singularrd setup-code`")
        }
    }
}

/// The Leptos interface (`singularr-ui`), while its flag is on: `SINGULARR_LEPTOS_SHELL=on`
/// (off by default) serves `/shell` and the build's files under `/pkg`, from the build in
/// `SINGULARR_LEPTOS_SITE` (default `/app/site`, where the image carries it) with `hash.txt`
/// beside the binary. Off, or without the build, those addresses are the web client's.
fn leptos_interface() -> Option<Arc<singularr::client::Leptos>> {
    let flag = std::env::var("SINGULARR_LEPTOS_SHELL").ok();
    match leptos_flag(flag.as_deref()) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(other) => {
            tracing::warn!("SINGULARR_LEPTOS_SHELL={other:?} is neither on nor off; it stays off");
            return None;
        }
    }
    let site = std::env::var("SINGULARR_LEPTOS_SITE").unwrap_or_else(|_| "/app/site".to_string());
    match singularr::client::Leptos::load(std::path::Path::new(&site)) {
        Ok(leptos) => {
            tracing::info!(site = %site, "the Leptos interface is on (SINGULARR_LEPTOS_SHELL): /shell");
            Some(Arc::new(leptos))
        }
        Err(why) => {
            tracing::warn!(
                site = %site,
                "SINGULARR_LEPTOS_SHELL is on but the Leptos build is not there ({why}): it stays off"
            );
            None
        }
    }
}

/// What `SINGULARR_LEPTOS_SHELL` says: on for `on`, `true`, `yes` or `1`; off when it is unset,
/// empty, `off`, `false`, `no` or `0`; any case, around spaces. Any other value is neither, and
/// comes back (trimmed, lower case) for the warning: the interface stays off.
fn leptos_flag(value: Option<&str>) -> Result<bool, String> {
    let Some(value) = value else {
        return Ok(false);
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Ok(true),
        "" | "off" | "false" | "no" | "0" => Ok(false),
        other => Err(other.to_string()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn owner_generation(
    config: Config,
    revision: i64,
    trusted: bool,
    starting: bool,
    journal: Journal,
    updates: Arc<ConnectionUpdates>,
    metrics: front::Metrics,
    sign_in: SignIn,
) -> Result<Generation, String> {
    let mut lease = if trusted {
        Some(singularr::lifecycle::plex_runtime::Lease::acquire(&config, revision).await?)
    } else {
        None
    };
    let fenced = match &lease {
        Some(lease) => Some(
            lease
                .authority
                .pool(
                    &config.bootstrap.database_url,
                    config.bootstrap.db_max_connections,
                )
                .await
                .map_err(|e| {
                    format!("the owner runtime could not acquire its database authority: {e}")
                })?,
        ),
        None => None,
    };
    let pool = fenced.clone().unwrap_or_else(|| updates.pool.clone());
    let plex_id = config
        .media_servers
        .iter()
        .find(|s| s.kind == singularr::core::config::MediaServerKind::Plex)
        .map(|s| s.id.clone());
    let allow = allowlist(&config).map_err(|e| e.to_string())?;
    for (origin, rule) in allow.hosts() {
        tracing::info!(target: "singularr::outbound", origin = %origin, label = %rule.label, read_only = rule.read_only, reads = rule.reads.len(), acts = rule.acts.len(), gets = rule.gets.len(), "outbound allowlist");
    }
    let outbound =
        singularr::engines::connection::outbound(&config, allow).map_err(|e| e.to_string())?;
    // The Plex server's calls take their permits from a pool of their own.
    let (outbound, permits) = match (&lease, &plex_id) {
        (Some(lease), Some(id)) => {
            let permits = singularr::lifecycle::plex_runtime::permits(&outbound, id, &config)
                .map_err(|e| e.to_string())?;
            (
                lease.authority.guard_with(outbound, id, permits.clone()),
                Some(permits),
            )
        }
        _ => (outbound, None),
    };
    let engines = Arc::new(EngineSet::from_config(&config, &outbound));
    // Refuse an incompatible replica before it can prune another owner's
    // requests, saved permissions or accounts. Fixed policy is already known.
    if let Some(owner) = &mut lease {
        owner
            .start_requests(&engines, config.sync.enabled, &config.request_rules)
            .await?;
    }
    // General deployment pruning runs once at startup. Saving Plex only refreshes Plex data.
    let pruned = if starting && trusted && !updates.bootstrap.integrations.is_empty() {
        singularr::api::state::prune_unconfigured(&pool, &journal, &config)
            .await
            .map_err(|e| format!("the rows of removed integrations could not be removed: {e}"))?
    } else if starting && trusted {
        singularr::api::state::prune_worker_access(&pool, &journal, &config)
            .await
            .map_err(|e| format!("placement permissions could not be checked: {e}"))?
    } else {
        Default::default()
    };
    if !pruned.is_empty() {
        tracing::warn!(report = ?pruned, "rows of integrations the configuration no longer lists were removed or set aside");
    }
    let loaded = policy::load(&config.policy_path).map_err(|e| e.to_string())?;
    if let Some(warning) = &loaded.warning {
        tracing::warn!("{warning}");
    }
    let file_policy = loaded.policy;
    tracing::info!(
        name = %file_policy.policy.name,
        version = %file_policy.policy.version,
        hash = %file_policy.hash,
        source = %file_policy.source.label(),
        "policy file loaded"
    );
    let (editions, editions_warning) =
        policy::load_editions(&config.editions_path).map_err(|e| e.to_string())?;
    if let Some(warning) = &editions_warning {
        tracing::warn!("{warning}");
    }
    let editions = Arc::new(editions);
    tracing::info!(
        editions = editions.list.editions.len(),
        hash = %editions.hash,
        source = %editions.source.label(),
        "edition list loaded"
    );

    singularr::api::state::sync_libraries(&pool, &config)
        .await
        .map_err(|e| format!("the libraries could not be written: {e}"))?;
    // Every setting with its source: the environment, the instance file, a value saved in the
    // interface, or the default.
    let instance_text = config
        .bootstrap
        .instance_path
        .as_deref()
        .and_then(|path| std::fs::read_to_string(path).ok());
    let settings = Arc::new(Settings::new(
        &config,
        &ProcessEnv,
        instance_text.as_deref(),
    ));
    let saved = settings
        .reload(&pool)
        .await
        .map_err(|e| format!("the saved settings could not be read: {e}"))?;
    tracing::info!(saved, "settings loaded");

    // What Singularr may do with each integration: what the configuration fixes is in force
    // already, what the owner saved in the interface is put in force here.
    engines
        .access
        .load(&pool)
        .await
        .map_err(|e| format!("the saved access of the integrations could not be read: {e}"))?;
    for (id, name, actions) in engines.access.acting_actions() {
        tracing::info!(
            integration = %id,
            actions = %actions.join(","),
            "Singularr may act on {name}: {}",
            actions.join(", ")
        );
    }
    // The consent an `act` of the environment or the file gave named the actions of its time.
    for warning in engines
        .access
        .note_declared(&pool)
        .await
        .map_err(|e| format!("the actions of the integrations could not be recorded: {e}"))?
    {
        tracing::warn!("{warning}");
    }
    let metadata =
        Arc::new(ProviderSet::from_config(&config, &outbound).with_locale(settings.locale()));
    let search = Arc::new(singularr::search::Search::new(
        pool.clone(),
        &config,
        &outbound,
    ));
    tracing::info!(provider = search.configured(), "search");

    // The policy in force: the file, or the saved model of quality profiles and lists
    // (system.policySource). A save puts a new one in force while the program runs.
    let active =
        policy::saved::starting_policy(&pool, &journal, &settings, &config, file_policy).await?;
    tracing::info!(
        name = %active.policy.name,
        version = %active.policy.version,
        hash = %active.hash,
        source = %active.source.label(),
        "policy in force"
    );
    let active = policy::PolicyCell::handle(active);

    // The processing flows pinned in a folder (system.flowsFolder): each file that changed since
    // the last start is recorded as its flow's next version, so a run names a version whatever
    // the source. A file that does not read is named in the log and on the Flows page.
    if let Some(path) = config.flows_path.as_deref()
        && flows::origin(&settings) == flows::Origin::File
    {
        let folder = flows::setup(Some(path), &settings, true).await;
        for problem in &folder.problems {
            tracing::warn!(
                folder = %path,
                file = %problem.file,
                what = %problem.what,
                detail = problem.detail.as_deref().unwrap_or_default(),
                "a processing flow file is not in force"
            );
        }
        match flows::record_pinned(&pool, &journal, &folder).await {
            Ok(recorded) => {
                tracing::info!(folder = %path, flows = folder.flows.len(), recorded, "processing flows pinned")
            }
            Err(e) => {
                tracing::warn!(folder = %path, error = %e, "the pinned processing flows could not be recorded")
            }
        }
    }
    let policy_event = policy::store::activate(&pool, &journal, &active.current())
        .await
        .map_err(|e| format!("the policy could not be recorded: {e}"))?;

    let owners = identity::Allowlist::parse(&config.bootstrap.owner_emails);
    for engine in &engines.slots {
        observe::engine_up(&engine.id, false);
    }
    // The pass rows of a loop this process does not run would keep their integration down.
    if trusted {
        match engines
            .forget_other_passes(&pool, config.sync.enabled)
            .await
        {
            Ok(0) => {}
            Ok(n) => tracing::info!(
                rows = n,
                "pass rows of passes this process does not run removed"
            ),
            Err(e) => tracing::warn!(error = %e, "the pass rows could not be tidied"),
        }
    }
    let sync = if trusted && config.sync.enabled {
        let assess = Arc::new(Assessor::live(
            active.clone(),
            editions.clone(),
            env!("SINGULARR_BUILD_ID"),
        ));
        Some(sync::spawn(
            SyncDeps {
                config: config.sync.clone(),
                settings: settings.clone(),
                pool: pool.clone(),
                journal: journal.clone(),
                engines: engines.clone(),
                assess,
                policy_event: policy_event.map(|e| e.id),
            },
            Requests::new(&config.request_rules).rules,
        ))
    } else {
        tracing::warn!("Integration sync is inactive: serving the existing catalog");
        None
    };

    // The processing services are engines too. With the sync, their passes and the processing
    // rules are jobs of the runtime (below). The rules' runs of Singularr's flows are started by
    // the API's starter, set once the API's state is made.
    let rule_starter = singularr::processing::service::Starters::default();
    let processing_deps = config.sync.enabled.then(|| ProcessingDeps {
        pool: pool.clone(),
        journal: journal.clone(),
        engines: engines.clone(),
        interval: config.sync.processing,
        jitter: config.sync.jitter,
        settings: settings.clone(),
        policy: active.clone(),
        flows: config.flows_path.clone(),
        starter: rule_starter.clone(),
    });
    // The location database the statistics place addresses with, whether or not the sync runs,
    // once a media server or a play history gives plays to locate. A job of the runtime (below).
    let location_deps = singularr::plays::locations::plays_are_read(&config).then(|| {
        singularr::plays::locations::LocationDeps {
            geoip: engines.geoip.clone(),
            out: outbound.clone(),
            settings: settings.clone(),
        }
    });
    // The guide catalog: what the tables hold is read into memory, then its job keeps it current
    // (below). A catalog that cannot be read starts empty: the next pass writes it anew.
    let guides = singularr::guides::Guides::default();
    match singularr::guides::load(&pool).await {
        Ok(held) => {
            tracing::info!(items = held.catalog.len(), "guide catalog loaded");
            guides.put(held);
        }
        Err(e) => tracing::warn!(error = %e, "the guide catalog could not be read"),
    }
    let guide_deps = singularr::guides::GuideDeps {
        pool: pool.clone(),
        journal: journal.clone(),
        out: outbound.clone(),
        settings: settings.clone(),
        guides: guides.clone(),
        limits: singularr_core::guide::layout::Limits::DEFAULT,
    };
    // Plays with the sync: the media servers' sessions and histories, Tautulli's plays. Jobs of the
    // runtime (below).
    let plays_deps = config.sync.enabled.then(|| {
        PlaysDeps::new(
            pool.clone(),
            journal.clone(),
            engines.clone(),
            settings.clone(),
        )
    });
    // The portal shows these request rules even when sync is off. Intake still
    // records previews then. Connected delivery requires sync and a named grant.
    let rules = Requests::new(&config.request_rules).rules;
    if trusted {
        singularr::requests::store::write_face_settings(
            &pool,
            i32::try_from(rules.max_seasons).unwrap_or(i32::MAX),
            &rules.gated_sites(),
            settings.text("general.url").as_deref(),
        )
        .await
        .map_err(|e| format!("the request face's settings could not be written: {e}"))?;
    }
    let music_library = Arc::new(MusicLibrary::new(&config.music.root));
    let home_movies = Arc::new(HomeMovies::new(
        &config.home_movies.root,
        &config.videos.root,
    ));

    // Notifications: every channel's address into the way out. The dispatcher is a job of the
    // runtime (below). Mail leaves through core::smtp. No channel sends to the address the
    // server listens at. The home's own networks count as the installation's.
    let home = std::env::var("SINGULARR_HOME_NETWORKS").unwrap_or_default();
    let home = singularr::notify::service::home_networks(&home)
        .map_err(|e| format!("SINGULARR_HOME_NETWORKS: {e}"))?;
    let proxy = singularr::notify::service::proxy_variable();
    if let Some(variable) = &proxy {
        tracing::warn!(variable = %variable, "notifications do not go through the proxy: each is sent to the address it was judged at");
    }
    let notify = singularr::notify::service::Notifier::new(
        pool.clone(),
        journal.clone(),
        outbound.clone(),
        Arc::new(singularr::core::smtp::Smtp::new(
            config.bootstrap.http_timeout,
        )),
    )
    .listening(listen_address()?)
    .home_networks(home)
    .test_limit(singularr::notify::service::TESTS_PER_MINUTE)
    .sealing(singularr::engines::feeds::Sealer::of(&config))
    .proxy_set(proxy);
    let channels = notify
        .load()
        .await
        .map_err(|e| format!("the notification channels could not be read: {e}"))?;
    tracing::info!(channels, "notification channels loaded");
    // The request site subscribes a person's device with the public half of this key. It can read
    // that half and cannot make the key, so a start does.
    if let Err(e) = notify.push_public_key().await {
        tracing::warn!(error = %e, "no device can be told anything: the push signing key could not be made or read");
    }
    // The same for the key it seals a person's address with.
    if let Err(e) = notify.publish_address_key().await {
        tracing::warn!(error = %e, "nobody who requests gets email: the key for their addresses could not be made or saved");
    }
    for (key, listed) in outbound.targets().list() {
        let (host, label) = (listed.host(), listed.label);
        tracing::info!(target: "singularr::outbound", key = %key, host = %host, label = %label, "notification target");
    }

    // The job runtime: the three folder scans, the search index, the notification dispatcher, the
    // intents and the location database, whether or not the sync runs. The scans read mounts. The
    // index and the dispatcher read Singularr's own tables. With the sync it runs the passes of the
    // integrations, the processing rules and the plays too. The runtime's own statements have a
    // pool of their own: a heartbeat never waits behind a query of the app. Its size is the same
    // whatever the integrations (#250).
    let (jobs, runtime) = if trusted {
        let sync_engines = sync.as_ref().map(|_| engines.as_ref());
        let runtime_pool = db::connect_url(
            &config.bootstrap.database_url,
            singularr::lifecycle::jobs::connections(sync_engines),
        )
        .await
        .map_err(|e| format!("the job runtime could not reach the database: {e}"))?;
        let jobs = singularr::lifecycle::jobs::start(
            &config,
            singularr::lifecycle::jobs::JobsDeps {
                runtime: runtime_pool.clone(),
                pool: pool.clone(),
                journal: journal.clone(),
                settings: settings.clone(),
                editions: Arc::new(editions.list.clone()),
                music: music_library.clone(),
                home_movies: home_movies.clone(),
                search: search.clone(),
                metadata: metadata.clone(),
                notify: notify.clone(),
                describe: Arc::new(singularr::api::notifications::Describer::new(
                    pool.clone(),
                    &config,
                    settings.clone(),
                )),
                engines: engines.clone(),
                sync: sync.as_ref().map(|s| s.jobs()),
                processing: processing_deps,
                // The imports with the sync: they read the grabs' downloads and the libraries.
                imports: config.sync.enabled.then(|| {
                    let imports = singularr::import::ImportDeps::of(
                        &config,
                        pool.clone(),
                        journal.clone(),
                        active.clone(),
                        Arc::new(editions.list.clone()),
                        metadata.clone(),
                    )
                    .with_media(engines.clone());
                    match &sync {
                        Some(s) => imports.with_reading(&config, s.jobs().deps.assess.clone()),
                        None => imports,
                    }
                }),
                plays: plays_deps,
                locations: location_deps,
                guides: Some(guide_deps),
                intents: rules,
            },
        )
        .await
        .map_err(|e| format!("the job schedules could not be written: {e}"))?;

        (Some(jobs), Some(runtime_pool))
    } else {
        (None, None)
    };

    // The most connections this process holds now, said at each start of the owner runtime
    // (#250).
    singularr::lifecycle::pools::opened(
        &updates.pool,
        fenced.as_ref(),
        runtime.as_ref(),
        permits.as_ref(),
        singularr::lifecycle::pools::site_pool(&updates.bootstrap),
    )
    .report();

    let state = AppState::new(Inner {
        notify,
        config: config.clone(),
        pool: pool.clone(),
        journal,
        policy: active,
        engines,
        metadata,
        owners,
        requests: Arc::new(Requests::new(&config.request_rules)),
        music: music_library,
        home_movies,
        settings,
        pages: Default::default(),
        native_searches: Default::default(),
        search,
        guides,
    })
    .with_connection_updates(updates)
    .with_sign_in(sign_in);
    let _ = rule_starter.set(Arc::new(singularr::api::processing_runs::RuleStarter(
        state.clone(),
    )));

    // The interface is a client of the API: static files, handed out for every address the
    // API does not answer.
    let web_dir = std::env::var("SINGULARR_WEB_DIR").unwrap_or_else(|_| "/app/web".to_string());
    if !std::path::Path::new(&web_dir).join("index.html").is_file() {
        tracing::warn!(
            dir = %web_dir,
            "the web client is not there (SINGULARR_WEB_DIR holds no index.html): only the API answers"
        );
    }

    let client = singularr::client::Interface::new(web_dir, leptos_interface());

    let admission = plex_id
        .clone()
        .zip(lease.as_ref().map(|lease| lease.authority));
    let browse = singularr::api::pages::spawn_movie_browse(state.clone());
    // The requests' fulfillment runs where the jobs run: one process at a time.
    let fulfillment = jobs
        .is_some()
        .then(|| singularr::workflows::fulfillment::spawn(state.clone()));
    // So do the searches again of failed downloads.
    let failed_searches = jobs
        .is_some()
        .then(|| singularr::workflows::recovery::spawn(state.clone()));
    // And the searches the libraries' schedules make.
    let scheduled = jobs
        .is_some()
        .then(|| singularr::workflows::scheduled::spawn(state.clone()));
    // And those for their missing subtitles, with the work on what they bring.
    let subtitles = jobs
        .is_some()
        .then(|| singularr::subtitles::spawn(state.clone()));
    // And the removal of what the owner's rules let go.
    let retention = jobs
        .is_some()
        .then(|| singularr::retention::spawn(state.clone()));
    // And the titles the lists name.
    let title_lists = jobs
        .is_some()
        .then(|| singularr::title_lists::spawn(state.clone()));
    let router = front::workspace(state, admission, &metrics, client);
    Ok(Generation {
        router,
        browse,
        fulfillment,
        failed_searches,
        scheduled,
        subtitles,
        retention,
        title_lists,
        jobs,
        sync,
        lease,
        fenced,
        permits,
        plex_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generation_with_pools(fenced: sqlx::PgPool, permits: sqlx::PgPool) -> Generation {
        Generation {
            router: Router::new(),
            browse: tokio::spawn(async {}),
            jobs: None,
            fulfillment: None,
            failed_searches: None,
            scheduled: None,
            subtitles: None,
            retention: None,
            title_lists: None,
            sync: None,
            lease: None,
            fenced: Some(fenced),
            permits: Some(permits),
            plex_id: None,
        }
    }

    async fn test_permits() -> Option<sqlx::PgPool> {
        use sqlx::postgres::PgPoolOptions;

        let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
            assert!(std::env::var("SINGULARR_TEST_DATABASE").as_deref() != Ok("required"));
            return None;
        };
        Some(
            PgPoolOptions::new()
                .max_connections(1)
                .connect(&url)
                .await
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn a_borrowed_plex_permit_cannot_keep_a_generation_alive() {
        use sqlx::postgres::PgPoolOptions;
        use std::time::Duration;

        let Some(permits) = test_permits().await else {
            return;
        };
        let held = permits.acquire().await.unwrap();
        let fenced =
            PgPoolOptions::new().connect_lazy_with(permits.connect_options().as_ref().clone());
        let generation = generation_with_pools(fenced.clone(), permits.clone());
        tokio::time::timeout(Duration::from_secs(6), generation.stop())
            .await
            .expect("a borrowed Plex permit held up shutdown");
        assert!(fenced.is_closed());
        assert!(permits.is_closed());
        assert!(matches!(
            permits.acquire().await,
            Err(sqlx::Error::PoolClosed)
        ));
        drop(held);
        tokio::time::timeout(Duration::from_secs(3), permits.close())
            .await
            .expect("returned permit did not finish closing");
    }

    #[tokio::test]
    async fn replacement_waits_for_the_last_permit_unless_the_process_stops() {
        use sqlx::postgres::PgPoolOptions;
        use tokio::time::{Duration, timeout};

        for exit in [false, true] {
            let Some(permits) = test_permits().await else {
                return;
            };
            let held = permits.acquire().await.unwrap();
            let fenced =
                PgPoolOptions::new().connect_lazy_with(permits.connect_options().as_ref().clone());
            let generation = generation_with_pools(fenced, permits.clone());
            let (stop, stopping) = tokio::sync::oneshot::channel::<()>();
            let mut drain = std::pin::pin!(generation.drain(async { stopping.await.unwrap() }));
            assert!(
                timeout(Duration::from_secs(4), &mut drain).await.is_err(),
                "replacement was allowed while a permit was still borrowed"
            );
            assert!(permits.is_closed());
            if exit {
                stop.send(()).unwrap();
                assert!(!timeout(Duration::from_secs(3), &mut drain).await.unwrap());
                drop(held);
            } else {
                drop(held);
                assert!(timeout(Duration::from_secs(3), &mut drain).await.unwrap());
            }
        }
    }

    /// A stopped generation closes the Plex permits' pool beside its fenced pool (#250): the old
    /// router keeps a handle until the next generation is in place. It cannot borrow from
    /// the closed pool.
    #[tokio::test]
    async fn a_stopped_generation_closes_its_permits_pool() {
        let lazy = || {
            sqlx::postgres::PgPoolOptions::new()
                .max_connections(2)
                .connect_lazy("postgres://x@127.0.0.1:1/x")
                .unwrap()
        };
        let (fenced, permits) = (lazy(), lazy());
        let generation = generation_with_pools(fenced.clone(), permits.clone());
        generation.stop().await;
        assert!(
            fenced.is_closed(),
            "the stopped generation left its fenced pool open"
        );
        assert!(
            permits.is_closed(),
            "the stopped generation left its permits' pool open"
        );
    }

    /// The Leptos interface's flag is off unless it says on: unset, off and its words are off;
    /// on, true, yes and 1 are on; any other value is named for the warning and stays off.
    #[test]
    fn the_leptos_flag_is_off_unless_it_says_on() {
        assert_eq!(leptos_flag(None), Ok(false));
        for off in ["", "off", "false", "no", "0", "Off", " no "] {
            assert_eq!(leptos_flag(Some(off)), Ok(false), "{off:?}");
        }
        for on in ["on", "true", "yes", "1", "ON", " Yes "] {
            assert_eq!(leptos_flag(Some(on)), Ok(true), "{on:?}");
        }
        for (wrong, named) in [("enabled", "enabled"), (" Shell ", "shell"), ("2", "2")] {
            assert_eq!(
                leptos_flag(Some(wrong)),
                Err(named.to_string()),
                "{wrong:?}"
            );
        }
    }
}
