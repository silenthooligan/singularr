//! What every request handler can reach, built once at startup.

use super::model::{LaneSummary, Overview, PolicySummary};
use crate::catalog::store as catalog_store;
use crate::catalog::store::{LibraryWrite, Pruned};
use crate::core::config::{ArrKind, Config, IntegrationType};
use crate::core::error::AppResult;
use crate::core::identity::Allowlist;
use crate::core::journal::Journal;
use crate::core::journal::event;
use crate::core::model::{Event, EventQuery, Page};
use crate::core::store as core_store;
use crate::engines::model::Health;
use crate::engines::service::{EngineSet, statuses};
use crate::lifecycle::model::DownloadQuery;
use crate::lifecycle::service as downloads;
use crate::metadata::service::ProviderSet;
use crate::policy::PolicyHandle;
use sqlx::PgPool;
use std::ops::Deref;
use std::sync::Arc;

pub struct Inner {
    pub config: Config,
    pub pool: PgPool,
    pub journal: Journal,
    pub policy: PolicyHandle,
    pub engines: Arc<EngineSet>,
    pub metadata: Arc<ProviderSet>,
    /// The addresses that are the owner (`SINGULARR_OWNER_EMAILS`).
    pub owners: Allowlist,
    /// The request rules and the discover cache.
    pub requests: Arc<crate::requests::service::Requests>,
    /// The lock of the music libraries' scan.
    pub music: Arc<crate::music::service::MusicLibrary>,
    /// The lock of the scan of the home video and other video libraries.
    pub home_movies: Arc<crate::homemovies::service::HomeMovies>,
    /// Every setting with its source, and the values saved here.
    pub settings: Arc<crate::settings::Settings>,
    /// What the page routes keep a short time (`api::pages`).
    pub pages: super::pages::PageCache,
    /// The Native searches' slots, and the runs of the automatic search: going on (the same
    /// caller's second press joins the first), and ended within minutes, read by their caller.
    pub native_searches: crate::workflows::automatic::Running,
    /// Search: built in, or Meilisearch when configured.
    pub search: Arc<crate::search::Search>,
    /// The notification channels: their changes, their tests and their deliveries.
    pub notify: crate::notify::service::Notifier,
    /// The guide catalog in memory: the items of one revision, read.
    pub guides: crate::guides::Guides,
}

#[derive(Clone)]
pub struct AppState(
    Arc<Inner>,
    Option<Arc<ConnectionUpdates>>,
    singularr_platform::signin::SignIn,
);

/// Shared by successive owner routers. A committed change is acknowledged only after
/// the replacement router and its jobs have been installed.
pub struct ConnectionUpdates {
    pub bootstrap: Config,
    pub pool: PgPool,
    pub requested: tokio::sync::watch::Sender<i64>,
    pub applied: tokio::sync::watch::Sender<i64>,
    /// The revision of the services in use (`engines::service_connection`).
    pub services: tokio::sync::watch::Sender<i64>,
}

impl AppState {
    pub fn new(inner: Inner) -> Self {
        AppState(
            Arc::new(inner),
            None,
            singularr_platform::signin::SignIn::disabled(),
        )
    }

    /// The owner's built-in sign-in, shared by every workspace of the process.
    pub fn with_sign_in(mut self, sign_in: singularr_platform::signin::SignIn) -> Self {
        self.2 = sign_in;
        self
    }

    pub fn sign_in(&self) -> singularr_platform::signin::SignIn {
        self.2.clone()
    }

    pub fn with_connection_updates(mut self, updates: Arc<ConnectionUpdates>) -> Self {
        self.1 = Some(updates);
        self
    }

    /// Deployment settings before any saved connection was overlaid.
    pub fn bootstrap_config(&self) -> &Config {
        self.1.as_ref().map_or(&self.config, |u| &u.bootstrap)
    }

    /// Credential changes and their acknowledgments outlive the retired worker pool.
    pub fn connection_pool(&self) -> &PgPool {
        self.1.as_ref().map_or(&self.pool, |u| &u.pool)
    }

    /// The shared, applied generation used to qualify short-lived media references.
    pub(super) fn applied_revision(&self) -> i64 {
        self.1.as_ref().map_or(0, |u| *u.applied.borrow())
    }

    /// Another owner replica may have just saved a revision and still be draining this one.
    pub async fn plex_is_current(&self) -> AppResult<bool> {
        let Some(updates) = &self.1 else {
            return Ok(true);
        };
        let revision = crate::engines::connection::revision(self.connection_pool()).await?;
        Ok(*updates.applied.borrow() == revision)
    }

    /// Wake the owner process that serves this request and wait for its effective revision.
    pub async fn plex_changed(&self, revision: i64) -> AppResult<()> {
        let Some(updates) = &self.1 else {
            return Ok(());
        };
        let mut applied = updates.applied.subscribe();
        updates.requested.send_if_modified(|requested| {
            if *requested >= revision {
                return false;
            }
            *requested = revision;
            true
        });
        match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            applied.wait_for(|value| *value >= revision),
        )
        .await
        {
            Ok(Ok(_)) => Ok(()),
            _ => Err(crate::core::error::AppError::Upstream(
                "The Plex change was saved and is waiting to be applied.".to_string(),
            )),
        }
    }

    /// The same for the services connected on the page.
    pub async fn services_changed(&self, revision: i64) -> AppResult<()> {
        let Some(updates) = &self.1 else {
            return Ok(());
        };
        let mut services = updates.services.subscribe();
        updates.requested.send_modify(|_| {});
        let applied = services.wait_for(|value| *value >= revision);
        match tokio::time::timeout(std::time::Duration::from_secs(30), applied).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(crate::core::error::AppError::Upstream(
                "The change was saved and is waiting to be applied.".to_string(),
            )),
        }
    }

    /// The outbox of this process: the deliveries of the actions it sends acts of.
    pub fn outbox(&self) -> crate::core::outbox::Outbox {
        crate::lifecycle::jobs::outbox(
            &self.pool,
            &self.journal,
            &self.engines,
            self.config.sync.enabled,
        )
    }

    /// The policy's lanes placed in the libraries of the arrs they stand for.
    pub fn lane_slots(&self) -> Vec<crate::catalog::service::LaneSlot> {
        crate::catalog::service::lane_slots(&self.policy.current().policy, &self.config.arrs)
    }

    pub fn policy_summary(&self) -> PolicySummary {
        let p = self.policy.current();
        PolicySummary {
            hash: p.hash.clone(),
            name: p.policy.name.clone(),
            version: p.policy.version.clone(),
            source: p.source.label(),
            loaded_at: p.loaded_at,
            traits: p.policy.traits.len(),
            lanes: p
                .policy
                .lanes
                .iter()
                .map(|l| LaneSummary {
                    id: l.id.clone(),
                    label: l.label.clone(),
                })
                .collect(),
            protections: p.policy.protections.len(),
        }
    }

    /// Liveness and engine reachability, whole but for the reasons of a failure. The public
    /// route answers a caller that is not signed in with its states and numbers alone.
    pub async fn health(&self) -> Health {
        let database = core_store::ping(&self.pool).await.is_ok();
        let mut engines = if database {
            statuses(&self.pool, &self.engines)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for e in &mut engines {
            e.last_error = None;
        }
        let all_up = engines.iter().filter(|e| e.configured).all(|e| e.ok);
        let policy = self.policy.current();
        Health {
            status: if database && all_up { "ok" } else { "degraded" }.to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            database,
            sync_enabled: self.config.sync.enabled,
            policy_hash: Some(policy.hash.clone()),
            policy_source: Some(policy.source.label()),
            engines,
        }
    }

    pub async fn overview(&self) -> AppResult<Overview> {
        let attention = |stuck: bool| DownloadQuery {
            stuck: stuck.then_some(true),
            orphan: (!stuck).then_some(true),
            per_page: Some(10),
            ..DownloadQuery::default()
        };
        Ok(Overview {
            catalog: catalog_store::counts(&self.pool).await?,
            downloads: downloads::counts(&self.pool).await?,
            shadow: catalog_store::diff_counts(&self.pool, None).await?,
            engines: statuses(&self.pool, &self.engines).await?,
            stuck: downloads::downloads(&self.pool, &attention(true))
                .await?
                .items,
            orphans: downloads::downloads(&self.pool, &attention(false))
                .await?
                .items,
            policy: self.policy_summary(),
            latest_event_id: core_store::latest_event_id(&self.pool).await?,
            sync_enabled: self.config.sync.enabled,
        })
    }

    pub async fn events(&self, q: &EventQuery) -> AppResult<Page<Event>> {
        singularr_platform::api::events_page(&self.pool, q).await
    }
}

/// The platform's routes reach the pool, the journal and the owners of this state. The health
/// route shows its report.
impl axum::extract::FromRef<AppState> for singularr_platform::api::PlatformState {
    fn from_ref(state: &AppState) -> Self {
        singularr_platform::api::PlatformState {
            pool: state.pool.clone(),
            journal: state.journal.clone(),
            owners: state.owners.clone(),
            report: Arc::new(state.clone()),
            sign_in: state.sign_in(),
        }
    }
}

#[async_trait::async_trait]
impl singularr_platform::api::Report for AppState {
    async fn health(&self) -> Health {
        AppState::health(self).await
    }

    fn grantable(&self) -> Vec<crate::core::model::GrantableArea> {
        super::gates::grantable(self)
    }
}

/// What the start removed of the integrations the configuration no longer lists, and the rows
/// of download clients it set aside.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct PruneReport {
    pub catalog: Pruned,
    /// Downloads removed: those an engine no longer listed owned, and those set aside longer
    /// than `lifecycle::store::SET_ASIDE_DAYS` days.
    pub downloads: u64,
    /// Downloads of a client no longer listed, set aside now and kept for its return.
    pub downloads_set_aside: u64,
    pub requests: u64,
    /// Requests of a Seerr that is gone, still open there, that ended. Its history stays.
    pub requests_ended: u64,
    pub accounts: u64,
    pub engine_state: u64,
    /// Saved permissions to act on an integration.
    pub access: u64,
}

impl PruneReport {
    pub fn is_empty(&self) -> bool {
        let c = &self.catalog;
        c.engines.is_empty()
            && c.libraries == 0
            && self.downloads == 0
            && self.downloads_set_aside == 0
            && self.requests == 0
            && self.requests_ended == 0
            && self.accounts == 0
            && self.engine_state == 0
            && self.access == 0
    }
}

/// A worker can be the only configured service. Retire its permissions on a
/// trusted removal even when general pruning would erase unrelated history.
pub async fn prune_worker_access(
    pool: &PgPool,
    journal: &Journal,
    config: &Config,
) -> Result<PruneReport, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let report = PruneReport {
        access: prune_worker_rows(tx.conn(), config).await?,
        ..PruneReport::default()
    };
    if !report.is_empty() {
        tx.append_one(event(
            "integrations_pruned",
            "config",
            "integrations",
            "config",
            serde_json::to_value(&report).unwrap_or_default(),
        ))
        .await?;
    }
    tx.commit().await?;
    Ok(report)
}

async fn prune_worker_rows(
    conn: &mut sqlx::PgConnection,
    config: &Config,
) -> Result<u64, sqlx::Error> {
    let worker = crate::engines::access::placement(config);
    Ok(sqlx::query(
        "DELETE FROM integration_access WHERE integration = $1 AND (action = ANY($2)) <> $3",
    )
    .bind(crate::engines::access::PLACEMENT)
    .bind(
        crate::engines::access::PLACEMENT_ACTIONS
            .iter()
            .map(|a| a.id)
            .collect::<Vec<_>>(),
    )
    .bind(worker.is_some())
    .execute(conn)
    .await?
    .rows_affected())
}

/// The read models follow the configuration: rows that came from an integration it no longer
/// lists are removed (copies, untracked files, title links, the titles only it held, the
/// downloads it owned, the requests and accounts of a request site that is gone, its engine
/// state, what was saved that Singularr may do with it), in one transaction with one
/// `integrations_pruned` event. The journal keeps its history.
///
/// The downloads of a download client it no longer lists are set aside and kept
/// ([`crate::lifecycle::store::set_aside`]). A variable lost or an id renamed takes nothing
/// away: the client's return finds them as they were.
///
/// An empty or indexer-only configuration declares no source of media, downloads or requests.
/// Discovering search capabilities must preserve holdings and history from disconnected services.
pub async fn prune_unconfigured(
    pool: &PgPool,
    journal: &Journal,
    config: &Config,
) -> Result<PruneReport, sqlx::Error> {
    let Some(keep) = config.catalog_keep(None) else {
        return prune_worker_access(pool, journal, config).await;
    };
    let mut tx = journal.begin(pool).await?;
    let mut report = PruneReport {
        catalog: catalog_store::prune_engines(tx.conn(), &keep).await?,
        ..PruneReport::default()
    };
    let set_aside = crate::lifecycle::store::set_aside(tx.conn(), &keep).await?;
    report.downloads =
        crate::lifecycle::store::prune_owners(tx.conn(), &keep).await? + set_aside.expired;
    report.downloads_set_aside = set_aside.set_aside;
    let site = config
        .integrations
        .iter()
        .any(|i| i.kind == IntegrationType::Seerr)
        || config
            .resting_services
            .contains(&IntegrationType::Seerr.as_str());
    // Requests Singularr has taken over are its own history: they stay when Seerr goes.
    let history = !site && crate::requests::store::taken_over(tx.conn()).await?;
    let site = (site || history).then_some(crate::engines::seerr::SITE);
    let (requests, accounts) = crate::requests::store::prune_sites(tx.conn(), site).await?;
    if history && let Some(site) = site {
        report.requests_ended = crate::requests::store::close_site(tx.conn(), site).await?;
    }
    (report.requests, report.accounts) = (requests, accounts.len() as u64);
    report.engine_state = crate::engines::store::prune(tx.conn(), &keep).await?;
    // The placement worker and the subtitle, Whisper and AI services have
    // permissions but no catalog rows or downloads: what the owner allowed
    // stands as long as the configuration lists them. A remote connector may
    // use the worker's ID. Never transfer its legacy all-actions grant to the
    // worker, or carry a worker grant through that connector.
    let listed = crate::engines::access::integrations(config);
    let access_ids: Vec<String> = listed.into_iter().map(|l| l.id).collect();
    report.access = crate::engines::store::prune_access(tx.conn(), &access_ids).await?;
    report.access += prune_worker_rows(tx.conn(), config).await?;
    if !report.is_empty() {
        let mut events = vec![event(
            "integrations_pruned",
            "config",
            "integrations",
            "config",
            serde_json::to_value(&report).unwrap_or_default(),
        )];
        // Each account that went names who lost access to the portal, as a pass's removal does.
        events.extend(
            accounts
                .iter()
                .map(|(site, a)| crate::requests::sync::account_pruned(site, a)),
        );
        tx.append(events).await?;
    }
    tx.commit().await?;
    Ok(report)
}

/// The libraries of the arr integrations, with the names the configuration gives them.
pub async fn sync_libraries(pool: &PgPool, config: &Config) -> Result<(), sqlx::Error> {
    let libraries: Vec<LibraryWrite> = config
        .arrs
        .iter()
        .map(|a| LibraryWrite {
            id: a.library.clone(),
            name: config
                .integration(&a.id)
                .map(|i| i.name.clone())
                .unwrap_or_else(|| a.id.clone()),
            kind: match a.kind {
                ArrKind::Radarr => "movie",
                ArrKind::Sonarr => "show",
            }
            .to_string(),
            integration: a.id.clone(),
        })
        .collect();
    catalog_store::upsert_libraries(pool, &libraries).await
}

impl Deref for AppState {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl crate::workflows::Runtime for AppState {
    fn config(&self) -> &Config {
        &self.config
    }

    fn pool(&self) -> &PgPool {
        &self.pool
    }

    fn journal(&self) -> &Journal {
        &self.journal
    }

    fn engines(&self) -> &Arc<EngineSet> {
        &self.engines
    }

    fn metadata(&self) -> &ProviderSet {
        &self.metadata
    }

    fn policy(&self) -> &PolicyHandle {
        &self.policy
    }

    fn native_searches(&self) -> &crate::workflows::automatic::Running {
        &self.native_searches
    }

    fn download_rules(&self) -> crate::acquire::cleanup::Rules {
        crate::acquire::cleanup::Rules::of(&self.settings)
    }

    fn plays_kept(&self) -> Option<i64> {
        crate::plays::service::keep_days(&self.settings)
    }

    fn files(&self) -> crate::core::error::AppResult<crate::import::ImportDeps> {
        crate::api::imports::deps(self)
    }

    fn outbox(&self) -> crate::core::outbox::Outbox {
        AppState::outbox(self)
    }
}
