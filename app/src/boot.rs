//! Start the server: read the configuration, load the policy, connect and migrate the
//! database, build the engines, start the sync loops, serve the API and the web client.

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use singularr::api::routes;
use singularr::api::state::{AppState, ConnectionUpdates, Inner};
use singularr::core::config::{Config, Face, ProcessEnv, RequestsFaceConfig};
use singularr::core::identity::{self, Edge};
use singularr::core::journal::Journal;
use singularr::core::outbound::{Allowlist, Outbound};
use singularr::core::{db, http, observe};
use singularr::engines::service::{EngineSet, allowlist};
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
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;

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
        .map_err(|e| {
            format!(
                "the database is not reachable: {e}. Check SINGULARR_REQUESTS_DATABASE_URL (now {}).",
                singularr::core::config::redact_url(&config.database_url)
            )
        })?;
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

async fn serve_owner() -> Result<(), String> {
    init_logging();
    // /metrics: HTTP requests by route and status from the layer, the rest from the app.
    // The pair installs the recorder, so it comes before anything records a metric.
    let (prometheus_layer, metric_handle) = axum_prometheus::PrometheusMetricLayerBuilder::new()
        .with_endpoint_label_type(axum_prometheus::EndpointLabel::MatchedPathWithFallbackFn(
            |_| "unmatched".to_owned(),
        ))
        .with_default_metrics()
        .build_pair();
    let config = Config::from_env().map_err(|e| e.to_string())?;
    // The whole configuration, with every secret replaced.
    println!("{config}");
    if config.bootstrap.edge_token_placeholder {
        // The identity middleware would take the placeholder for the token, which anyone can
        // guess.
        return Err(
            "SINGULARR_EDGE_TOKEN is still the placeholder CHANGEME. Set it to the edge's token (the value the proxy sends as X-Edge-Token), or leave it empty to trust the proxy address alone."
                .to_string(),
        );
    }

    let pool = db::connect(&config).await.map_err(|e| {
        format!(
            "the database is not reachable: {e}. Check DATABASE_URL (now {}) and that the database exists.",
            singularr::core::config::redact_url(&config.bootstrap.database_url)
        )
    })?;
    db::migrate(&pool)
        .await
        .map_err(|e| format!("the migrations could not be applied: {e}"))?;
    tracing::info!("database migrations are applied");
    // The portal's role, when a portal password is set (requests::role). A refusal is one
    // warning. The start goes on.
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
    } else {
        tracing::info!("identity headers are trusted from {:?}", edge.trusted());
        if !edge.token_configured() {
            tracing::warn!(
                "SINGULARR_EDGE_TOKEN is not set: identity headers are trusted on the peer address alone"
            );
        }
    }

    let journal = Journal::new();
    let gauges = sync::spawn_gauges(pool.clone());
    let (requested, mut requests) = tokio::sync::watch::channel(0);
    let (applied, _) = tokio::sync::watch::channel(-1);
    let updates = Arc::new(ConnectionUpdates {
        bootstrap: config,
        pool: pool.clone(),
        requested,
        applied,
    });
    let (revision, effective, trusted) = effective_connection(&pool, &updates.bootstrap).await?;
    let initial = owner_generation(
        effective,
        revision,
        trusted,
        true,
        journal.clone(),
        updates.clone(),
        prometheus_layer.clone(),
    )
    .await?;
    let current = Arc::new(tokio::sync::RwLock::new(initial.routes()));
    updates
        .applied
        .send_replace(if trusted { revision } else { -1 });
    let front = current.clone();
    let live = current.clone();
    let database_ready = db::ready_check(pool.clone());
    let control = pool.clone();
    let ready: http::ReadyCheck = Arc::new(move || {
        let live = live.clone();
        let database_ready = database_ready.clone();
        let control = control.clone();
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
            database_ready().await
        })
    });
    let app = Router::new()
        .merge(http::health_routes(ready))
        .route(
            "/metrics",
            get(move || {
                let handle = metric_handle.clone();
                async move { handle.render() }
            }),
        )
        // These routes live on the stable listener. Workspace routes record their own
        // matched route pattern inside the current generation.
        .route_layer(prometheus_layer.clone())
        .fallback(move |req: axum::extract::Request| {
            let front = front.clone();
            async move {
                // A credential mutation waits for its replacement. It only reads the bootstrap
                // config and writes the store, so let its generation drain while it waits.
                let path = req.uri().path();
                let independent = !path.starts_with("/api/v1/")
                    || matches!(
                        path,
                        "/api/v1/integrations/plex/connection"
                            | "/api/v1/whoami"
                            | "/api/v1/health"
                    );
                let guard = front.read().await;
                if !independent && guard.replacing {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let router = guard.router.clone();
                let guard = if independent {
                    drop(guard);
                    None
                } else {
                    Some(guard)
                };
                let result = router.oneshot(req).await;
                drop(guard);
                match result {
                    Ok(response) => response,
                    Err(never) => match never {},
                }
            }
        })
        .layer(axum::middleware::from_fn_with_state(
            edge,
            identity::strip_untrusted_identity,
        ))
        .layer(axum::middleware::from_fn(http::request_id));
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
    let mut shutdown = std::pin::pin!(http::shutdown_signal());
    let mut installed = Some(initial);
    let mut loaded = revision;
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
                match singularr::engines::connection::revision(&pool).await {
                    Ok(revision) => Some(revision),
                    Err(_) => continue,
                }
            } else {
                None
            };
            // Restore a repaired key without another save or a process restart.
            if durable == Some(loaded)
                && (installed.lease.is_some()
                    || !matches!(
                        effective_connection(&pool, &updates.bootstrap).await,
                        Ok((_, _, true))
                    ))
            {
                continue;
            }
        }

        // Stop admitting work on the retired adapter, then drain its workers and active
        // HTTP handlers before replacing the read model or acknowledging the new revision.
        current.write().await.replacing = true;
        updates.applied.send_replace(-1);
        if let Some(old) = installed.take() {
            old.stop().await;
        }
        let result = async {
            let (next, config, trusted) = effective_connection(&pool, &updates.bootstrap).await?;
            let generation = owner_generation(
                config,
                next,
                trusted,
                false,
                journal.clone(),
                updates.clone(),
                prometheus_layer.clone(),
            )
            .await?;
            Ok::<_, String>((next, generation))
        }
        .await;
        match result {
            Ok((next, generation)) => {
                *current.write().await = generation.routes();
                let effective = generation.lease.is_some();
                installed = Some(generation);
                loaded = next;
                updates
                    .applied
                    .send_replace(if effective { next } else { -1 });
                tracing::info!(revision = next, "Plex connection applied");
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
    Ok(())
}

async fn effective_connection(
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
    jobs: Option<singularr::lifecycle::jobs::Jobs>,
    sync: Option<sync::SyncHandle>,
    lease: Option<singularr::lifecycle::plex_runtime::Lease>,
    fenced: Option<sqlx::PgPool>,
    plex_id: Option<String>,
}

struct GenerationRoutes {
    router: Router,
    authority: Option<singularr::lifecycle::plex_runtime::Authority>,
    replacing: bool,
}

impl Generation {
    fn routes(&self) -> GenerationRoutes {
        GenerationRoutes {
            router: self.router.clone(),
            authority: self.lease.as_ref().map(|lease| lease.authority),
            replacing: false,
        }
    }

    async fn stop(self) {
        self.browse.abort();
        let _ = self.browse.await;
        if let Some(sync) = &self.sync {
            sync.stop();
        }
        if let Some(jobs) = self.jobs {
            jobs.stop().await;
        }
        if let Some(pool) = self.fenced {
            pool.close().await;
        }
        if let Some(id) = self.plex_id {
            singularr::core::checks::recent().forget(&id);
        }
    }
}

async fn owner_generation(
    config: Config,
    revision: i64,
    trusted: bool,
    starting: bool,
    journal: Journal,
    updates: Arc<ConnectionUpdates>,
    metrics: axum_prometheus::PrometheusMetricLayer<'static>,
) -> Result<Generation, String> {
    let lease = if trusted {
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
    // General deployment pruning runs once at startup. Saving Plex only refreshes Plex data.
    let pruned = if starting && trusted && !updates.bootstrap.integrations.is_empty() {
        singularr::api::state::prune_unconfigured(&pool, &journal, &config)
            .await
            .map_err(|e| format!("the rows of removed integrations could not be removed: {e}"))?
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

    let allow = allowlist(&config).map_err(|e| e.to_string())?;
    for (origin, rule) in allow.hosts() {
        tracing::info!(target: "singularr::outbound", origin = %origin, label = %rule.label, read_only = rule.read_only, reads = rule.reads.len(), acts = rule.acts.len(), gets = rule.gets.len(), "outbound allowlist");
    }
    let outbound =
        singularr::engines::connection::outbound(&config, allow).map_err(|e| e.to_string())?;
    let outbound = match (&lease, &plex_id) {
        (Some(lease), Some(id)) => lease
            .authority
            .guard_outbound(outbound, id, &config)
            .map_err(|e| e.to_string())?,
        _ => outbound,
    };
    let engines = Arc::new(EngineSet::from_config(&config, &outbound));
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
        let folder = flows::folder(path, true).await;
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
    // rules are jobs of the runtime (below).
    let processing_deps = config.sync.enabled.then(|| ProcessingDeps {
        pool: pool.clone(),
        journal: journal.clone(),
        engines: engines.clone(),
        interval: config.sync.processing,
        jitter: config.sync.jitter,
        settings: settings.clone(),
        policy: active.clone(),
        flows: config.flows_path.clone(),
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
    // Singularr Requests: what it states about the rules. The job that records its intents (in R1
    // as shadow: nothing reaches Seerr) runs whether or not the sync does.
    let rules = Requests::new(&config.request_rules).rules;
    singularr::requests::store::write_face_settings(
        &pool,
        i32::try_from(rules.max_seasons).unwrap_or(i32::MAX),
        &rules.gated_sites(),
        settings.text("general.url").as_deref(),
    )
    .await
    .map_err(|e| format!("the request face's settings could not be written: {e}"))?;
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
    .proxy_set(proxy);
    let channels = notify
        .load()
        .await
        .map_err(|e| format!("the notification channels could not be read: {e}"))?;
    tracing::info!(channels, "notification channels loaded");
    for (key, listed) in outbound.targets().list() {
        let (host, label) = (listed.host(), listed.label);
        tracing::info!(target: "singularr::outbound", key = %key, host = %host, label = %label, "notification target");
    }

    // The job runtime: the three folder scans, the search index, the notification dispatcher, the
    // intents and the location database, whether or not the sync runs. The scans read mounts. The
    // index and the dispatcher read Singularr's own tables. With the sync it runs the passes of the
    // integrations, the processing rules and the plays too. The runtime's own statements have a
    // pool of their own: a heartbeat never waits behind a query of the app.
    let jobs = if trusted {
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
                runtime: runtime_pool,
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
                    singularr::import::ImportDeps::of(
                        &config,
                        pool.clone(),
                        journal.clone(),
                        active.clone(),
                        Arc::new(editions.list.clone()),
                        metadata.clone(),
                    )
                }),
                plays: plays_deps,
                locations: location_deps,
                guides: Some(guide_deps),
                intents: rules,
            },
        )
        .await
        .map_err(|e| format!("the job schedules could not be written: {e}"))?;

        Some(jobs)
    } else {
        None
    };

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
    .with_connection_updates(updates);

    // The interface is a client of the API: static files, handed out for every address the
    // API does not answer.
    let web_dir = std::env::var("SINGULARR_WEB_DIR").unwrap_or_else(|_| "/app/web".to_string());
    if !std::path::Path::new(&web_dir).join("index.html").is_file() {
        tracing::warn!(
            dir = %web_dir,
            "the web client is not there (SINGULARR_WEB_DIR holds no index.html): only the API answers"
        );
    }

    let admission = plex_id
        .clone()
        .zip(lease.as_ref().map(|lease| lease.authority));
    let browse = singularr::api::pages::spawn_movie_browse(state.clone());
    let router = routes::router_with_plex_authority(state, admission)
        .layer(metrics)
        .fallback_service(singularr::client::router(web_dir));
    Ok(Generation {
        router,
        browse,
        jobs,
        sync,
        lease,
        fenced,
        plex_id,
    })
}
