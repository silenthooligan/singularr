//! Operator-managed direct release feeds. Each revision owns its credential and capability cache.
use crate::core::{
    config::{Config, plex_base_url},
    error::{AppError, AppResult},
    outbound::{Allowlist, Outbound},
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use singularr_platform::credentials::CredentialKey;
use singularr_platform::integrations::EngineStateRow;
use singularr_sdk::error::OutboundError;
use singularr_sdk::indexers::{
    IndexerInventory, IndexerPage, IndexerPreferences, IndexerQuery, IndexerSource,
};
use singularr_sdk::kinds::EngineError;
use sqlx::PgPool;
use sqlx::types::Json;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex},
};
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectIndexer {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub endpoint: String,
    pub revision: i64,
    pub enabled: bool,
    pub key_set: bool,
    pub preferences: IndexerPreferences,
}
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectIndexerWrite {
    name: String,
    protocol: String,
    endpoint: String,
    enabled: bool,
    revision: Option<i64>,
    preferences: Option<IndexerPreferences>,
    /// Omit to retain the saved key. Supply an empty string to use a public feed.
    #[schema(write_only)]
    api_key: Option<String>,
}
#[derive(sqlx::FromRow)]
pub struct Saved {
    id: String,
    name: String,
    protocol: String,
    endpoint: String,
    enabled: bool,
    revision: i64,
    sealed_key: Option<Vec<u8>>,
    preferences: Json<IndexerPreferences>,
    /// The indexer manager the source is read through, and its indexer there. None: the source
    /// has an address of its own.
    connector: Option<String>,
    connector_indexer: Option<i64>,
}

impl Saved {
    /// Its own address, or the indexer manager it is read through.
    pub(crate) fn answers_at(&self) -> Result<reqwest::Url, Option<String>> {
        match &self.connector {
            Some(manager) => Err(Some(manager.clone())),
            None => reqwest::Url::parse(&self.endpoint).map_err(|_| None),
        }
    }
}

fn key_error() -> AppError {
    AppError::Internal("Could not use the indexer credential store.".into())
}

/// The installation's key for what it seals besides an integration's secret: the link of a
/// release (`release_links`). Where the key is read: the data folder, or the deployment's own.
#[derive(Clone, Default)]
pub struct Sealer {
    dir: String,
    deployment: Option<String>,
}

impl std::fmt::Debug for Sealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sealer").finish_non_exhaustive()
    }
}

impl Sealer {
    pub fn of(c: &Config) -> Sealer {
        Sealer {
            dir: c.geoip.data_dir.clone(),
            deployment: c.connection_key.clone(),
        }
    }

    /// The key itself, to seal many values with one read of it. `create`: it is made on first
    /// use. `None` when it cannot be read or made.
    pub fn key(&self, create: bool) -> Option<CredentialKey> {
        CredentialKey::load(Path::new(&self.dir), self.deployment.as_deref(), create).ok()
    }

    /// A value sealed for a context: the key is made on first use. `None` when the key cannot be
    /// read or made.
    pub fn seal(&self, context: &str, value: &[u8]) -> Option<Vec<u8>> {
        self.key(true)?.seal(context.as_bytes(), value).ok()
    }

    /// A sealed value opened for its context. `None` when the key or the context differ.
    pub fn open(&self, context: &str, sealed: &[u8]) -> Option<Vec<u8>> {
        self.key(false)?.open(context.as_bytes(), sealed).ok()
    }
}
/// What a direct indexer's key is sealed for: the indexer, its revision, protocol and address. A
/// restore check opens it through this context too (`backup`).
pub fn key_context(id: &str, revision: i64, protocol: &str, endpoint: &str) -> String {
    format!("singularr/indexer/v1\0{id}\0{revision}\0{protocol}\0{endpoint}")
}

fn credential_key(c: &Config, create: bool) -> AppResult<CredentialKey> {
    CredentialKey::load(
        Path::new(&c.geoip.data_dir),
        c.connection_key.as_deref(),
        create,
    )
    .map_err(|_| key_error())
}
impl Saved {
    pub fn view(&self) -> DirectIndexer {
        DirectIndexer {
            id: self.id.clone(),
            name: self.name.clone(),
            protocol: self.protocol.clone(),
            endpoint: self.endpoint.clone(),
            enabled: self.enabled,
            revision: self.revision,
            key_set: self.sealed_key.is_some(),
            preferences: self.preferences.0.clone(),
        }
    }
    /// Whether it is read through a connected indexer manager.
    pub(crate) fn through(&self) -> bool {
        self.connector.is_some()
    }
    fn context(&self) -> String {
        key_context(&self.id, self.revision, &self.protocol, &self.endpoint)
    }
    fn key(&self, c: &Config) -> AppResult<Option<String>> {
        self.sealed_key
            .as_ref()
            .map(|blob| {
                let plain = credential_key(c, false)?
                    .open(self.context().as_bytes(), blob)
                    .map_err(|_| key_error())?;
                String::from_utf8(plain).map_err(|_| key_error())
            })
            .transpose()
    }
}
pub(crate) fn address(config: &Config, input: &str) -> AppResult<reqwest::Url> {
    let invalid = || {
        AppError::bad_request(
            "Enter the full HTTP or HTTPS API endpoint. Enter the API key in its own field.",
        )
    };
    let mut url =
        reqwest::Url::parse(&plex_base_url(input).ok_or_else(invalid)?).map_err(|_| invalid())?;
    if url.path() == "/" {
        url.set_path("/api");
    } else if input.trim_end().ends_with('/') {
        // Some feeds give their trailing slash a distinct, non-redirecting endpoint.
        url.set_path(&format!("{}/", url.path()));
    }
    let reserved = super::service::reserved(config).map_err(|_| key_error())?;
    if reserved.overlaps(url.as_str()) {
        return Err(AppError::bad_request(
            "Use the indexer's own endpoint. This address belongs to a configured integration.",
        ));
    }
    Ok(url)
}
/// Eligibility of a direct source for a live query of the requested media type.
pub(crate) fn live_block(preferences: &IndexerPreferences, movie: bool) -> Option<&'static str> {
    if !preferences.interactive {
        Some("Live search disabled")
    } else if movie && !preferences.movies {
        Some("Movie search disabled")
    } else if !movie && !preferences.episodes {
        Some("Episode search disabled")
    } else {
        None
    }
}

pub async fn list(pool: &PgPool) -> AppResult<Vec<Saved>> {
    Ok(sqlx::query_as("SELECT id::text,name,protocol,endpoint,enabled,revision,sealed_key,preferences,connector,connector_indexer FROM native_indexers WHERE connector IS NULL ORDER BY lower(name),id")
        .fetch_all(pool)
        .await?)
}
pub async fn one(pool: &PgPool, id: &str) -> AppResult<Saved> {
    sqlx::query_as("SELECT id::text,name,protocol,endpoint,enabled,revision,sealed_key,preferences,connector,connector_indexer FROM native_indexers WHERE id::text=$1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::not_found("Indexer not found."))
}
async fn prepare<'p>(
    pool: &'p PgPool,
    config: &Config,
    id: Option<&str>,
    input: DirectIndexerWrite,
) -> AppResult<Option<(sqlx::Transaction<'p, sqlx::Postgres>, Saved)>> {
    let name = input.name.trim();
    if name.is_empty()
        || name.len() > 120
        || name.chars().any(char::is_control)
        || !matches!(input.protocol.as_str(), "torznab" | "newznab")
    {
        return Err(AppError::bad_request(
            "Choose a protocol and enter a name of up to 120 characters.",
        ));
    }
    if input.api_key.as_ref().is_some_and(|k| {
        k.len() > 2048 || k.chars().any(char::is_whitespace) || k.chars().any(char::is_control)
    }) {
        return Err(AppError::bad_request(
            "The API key contains invalid characters or is too long.",
        ));
    }
    if id.is_some() != input.revision.is_some() {
        return Err(AppError::bad_request(
            "Supply the current revision when editing an indexer.",
        ));
    }
    let endpoint = address(config, &input.endpoint)?.to_string();
    // Ask the worker before taking the configuration row lock. The revision check below
    // fences edits that race with this read.
    if let Some(prefs) = &input.preferences {
        let existing = match id {
            Some(id) => Some(one(pool, id).await?),
            None => None,
        };
        super::provider_accounts::validate_preferences(
            &endpoint,
            prefs,
            existing
                .as_ref()
                .filter(|r| r.endpoint == endpoint)
                .map(|r| &r.preferences.0),
        )
        .await?;
    }
    let mut tx = pool.begin().await?;
    let old: Option<Saved> = if let Some(id) = id {
        let saved = sqlx::query_as::<_, Saved>("SELECT id::text,name,protocol,endpoint,enabled,revision,sealed_key,preferences,connector,connector_indexer FROM native_indexers WHERE id::text=$1 AND connector IS NULL FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::not_found("Indexer not found."))?;
        if Some(saved.revision) != input.revision {
            return Ok(None);
        }
        Some(saved)
    } else {
        None
    };
    if old.as_ref().is_some_and(|r| {
        r.sealed_key.is_some() && (r.endpoint != endpoint || r.protocol != input.protocol)
    }) && input.api_key.is_none()
    {
        return Err(AppError::bad_request(
            "Enter a key for the new endpoint, or explicitly choose a public feed.",
        ));
    }
    if input.preferences.is_none()
        && old
            .as_ref()
            .is_some_and(|r| r.endpoint != endpoint && !r.preferences.provider_options.is_empty())
    {
        return Err(AppError::bad_request(
            "Clear the previous provider options when changing its endpoint.",
        ));
    }
    let mut prefs = input
        .preferences
        .or_else(|| old.as_ref().map(|r| r.preferences.0.clone()))
        .unwrap_or_default();
    let categories_valid =
        |ids: &[u32]| ids.len() <= 32 && ids.iter().all(|n| (1..=999999).contains(n));
    if !(1..=50).contains(&prefs.priority)
        || prefs
            .timeout_seconds
            .is_some_and(|n| !(2..=45).contains(&n))
        || prefs.minimum_seeders > 1000000
        || (input.protocol != "torznab" && prefs.minimum_seeders != 0)
        || !categories_valid(&prefs.movie_categories)
        || !categories_valid(&prefs.episode_categories)
        || prefs.tags.len() > 16
        || prefs
            .tags
            .iter()
            .any(|t| t.trim().is_empty() || t.len() > 40 || t.chars().any(char::is_control))
        || prefs.provider_options.len() > 16
        || prefs
            .provider_options
            .iter()
            .any(|(k, v)| k.len() > 50 || v.len() > 120 || v.chars().any(char::is_control))
    {
        return Err(AppError::bad_request(
            "Check priority (1–50), timeout (2–45 seconds), tags, categories and torrent requirements.",
        ));
    }
    for ids in [&mut prefs.movie_categories, &mut prefs.episode_categories] {
        ids.sort_unstable();
        ids.dedup();
    }
    prefs.tags = prefs
        .tags
        .into_iter()
        .map(|t| t.trim().to_owned())
        .collect();
    prefs.tags.sort_by_key(|t| t.to_lowercase());
    prefs.tags.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let key = match &old {
        Some(r) => r.key(config)?,
        None => None,
    };
    let mut saved = Saved {
        id: old
            .as_ref()
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), |r| r.id.clone()),
        revision: old.as_ref().map_or(1, |r| r.revision + 1),
        name: name.into(),
        protocol: input.protocol,
        endpoint,
        enabled: input.enabled,
        sealed_key: None,
        preferences: Json(prefs),
        connector: None,
        connector_indexer: None,
    };
    if let Some(k) = input.api_key.or(key).filter(|k| !k.is_empty()) {
        saved.sealed_key = Some(
            credential_key(config, true)?
                .seal(saved.context().as_bytes(), k.as_bytes())
                .map_err(|_| key_error())?,
        );
    }
    Ok(Some((tx, saved)))
}

pub async fn preview(
    pool: &PgPool,
    config: &Config,
    id: &str,
    input: DirectIndexerWrite,
) -> AppResult<Option<Saved>> {
    let Some((tx, proposed)) = prepare(pool, config, Some(id), input).await? else {
        return Ok(None);
    };
    tx.rollback().await?;
    Ok(Some(proposed))
}

/// None indicates a concurrent edit or an endpoint already in use.
pub async fn save(
    pool: &PgPool,
    config: &Config,
    id: Option<&str>,
    input: DirectIndexerWrite,
) -> AppResult<Option<DirectIndexer>> {
    let Some((mut tx, saved)) = prepare(pool, config, id, input).await? else {
        return Ok(None);
    };
    let result=sqlx::query("INSERT INTO native_indexers(id,name,protocol,endpoint,enabled,revision,sealed_key,preferences) VALUES($1::text::uuid,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(id) DO UPDATE SET name=excluded.name,protocol=excluded.protocol,endpoint=excluded.endpoint,enabled=excluded.enabled,revision=excluded.revision,sealed_key=excluded.sealed_key,preferences=excluded.preferences")
        .bind(&saved.id).bind(&saved.name).bind(&saved.protocol).bind(&saved.endpoint).bind(saved.enabled).bind(saved.revision).bind(&saved.sealed_key).bind(&saved.preferences).execute(&mut *tx).await;
    if result
        .as_ref()
        .err()
        .and_then(sqlx::Error::as_database_error)
        .is_some_and(|e| e.is_unique_violation())
    {
        return Ok(None);
    }
    result?;
    tx.commit().await?;
    Ok(Some(saved.view()))
}
pub async fn remove(pool: &PgPool, id: &str, revision: i64) -> AppResult<bool> {
    Ok(sqlx::query(
        "DELETE FROM native_indexers WHERE id::text=$1 AND revision=$2 AND connector IS NULL",
    )
    .bind(id)
    .bind(revision)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}
/// How many of an indexer's newest releases one read through its manager takes.
const NEWEST: usize = 100;

/// One indexer of a connected indexer manager (Prowlarr, Jackett), read for its newest releases alone. A
/// search goes through the manager itself, so no indexer is asked twice for one.
struct Through {
    pool: PgPool,
    source: String,
    id: String,
    name: String,
    indexer: i64,
    manager: Arc<dyn IndexerSource>,
}

#[async_trait]
impl IndexerSource for Through {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    async fn recent(&self, _offset: usize, _limit: usize) -> Result<IndexerPage, EngineError> {
        let account = crate::acquire::inbox::reserve(&self.pool, &self.source, true, false)
            .await
            .map_err(EngineError::Outbound)?;
        let page = self.manager.newest(self.indexer, NEWEST).await;
        if let Err(EngineError::Outbound(OutboundError::Status { status: 429, .. })) = &page
            && let Some(account) = account
        {
            crate::acquire::inbox::cooldown(&self.pool, &account, None)
                .await
                .map_err(EngineError::Outbound)?;
        }
        let mut page = page?;
        // The newest page is all there is: older releases are found by a search.
        page.has_more = Some(false);
        Ok(page)
    }
    async fn inventory(&self) -> Result<IndexerInventory, EngineError> {
        let mut all = self.manager.inventory().await?;
        all.indexers.retain(|i| i.id == self.indexer);
        Ok(all)
    }
    async fn search(&self, _query: &IndexerQuery) -> Result<IndexerPage, EngineError> {
        Err(EngineError::Decode {
            engine: self.name.clone(),
            what: "release search",
            message: "Searched through its indexer manager".into(),
        })
    }
}

/// What the reads through each connected indexer manager say of it, as the state row a pass would
/// leave (#834). A manager has no pass of its own: it is reached whenever one of its indexers is read.
///
/// - Up while one of its indexers was read within three of its intervals, and 90 minutes at least.
/// - `indexersRead` counts those. An indexer that is off in the manager is none of them, and does not
///   take the manager down.
/// - No row for a manager none of whose indexers was ever read: nothing is known of it yet.
pub async fn manager_states(pool: &PgPool) -> Result<Vec<EngineStateRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.engine, 'indexers' AS kind, NULL::text AS library_id, r.lately > 0 AS ok,
                NULL::text AS version, r.newest AS last_sync_at, r.newest AS last_ok_at,
                CASE WHEN r.lately = 0 THEN 'no indexer was read through it lately' END AS last_error,
                NULL::int AS latency_ms, '{}'::int[] AS latency_history,
                jsonb_build_object('indexersRead', r.lately) AS counts, 0 AS failures
         FROM (SELECT n.connector AS engine, max(c.last_ok) AS newest,
                      count(*) FILTER (WHERE c.last_ok > now()
                          - make_interval(mins => greatest(3 * c.interval_minutes, 90))) AS lately
               FROM native_indexers n JOIN release_collectors c ON c.source_id = n.id
               WHERE n.connector IS NOT NULL AND c.mode <> 'off' AND c.last_ok IS NOT NULL
               GROUP BY n.connector) r
         ORDER BY r.engine",
    )
    .fetch_all(pool)
    .await
}

/// The indexers of one manager whose newest releases are collected, and how often.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ManagedCollection {
    /// The least time between two reads of one indexer.
    pub interval_minutes: i32,
    pub indexers: Vec<ManagedSource>,
}

/// One indexer read through its manager, and how its last read went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSource {
    /// Its number in the manager.
    pub indexer: i64,
    pub name: String,
    pub coverage: String,
    pub last_success: Option<DateTime<Utc>>,
    pub next_check: Option<DateTime<Utc>>,
    /// Since when it has brought nothing new though it answers: a day at least.
    pub quiet_since: Option<DateTime<Utc>>,
    /// Releases kept from it.
    pub releases: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedChoice {
    /// The indexers to collect from, by their numbers in the manager.
    pub indexers: Vec<i64>,
    /// The ones the choice was made over: another change since is refused.
    pub known: Vec<i64>,
    /// 10 to 1440.
    pub interval_minutes: i32,
}

/// Minutes between two reads when nothing was chosen, as the managers read their indexers.
const EVERY: i32 = 15;

pub async fn managed(pool: &PgPool, connector: &str) -> AppResult<ManagedCollection> {
    let indexers: Vec<ManagedSource> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT n.connector_indexer AS indexer,n.name,
                coalesce(c.coverage,'Collection off') AS coverage,c.last_ok AS last_success,
                CASE WHEN c.mode<>'off' THEN greatest(c.next_at,d.until_at) END AS next_check,
                {} AS quiet_since,
                (SELECT count(*) FROM release_observations o WHERE o.source_id=n.id) AS releases
         FROM native_indexers n LEFT JOIN release_collectors c ON c.source_id=n.id
         LEFT JOIN release_cooldowns d ON d.account_key=c.account_key AND d.until_at>now()
         WHERE n.connector=$1 ORDER BY lower(n.name),n.connector_indexer",
        crate::acquire::inbox::QUIET
    )))
    .bind(connector)
    .fetch_all(pool)
    .await?;
    let every: Option<i32> = sqlx::query_scalar(
        "SELECT min(c.interval_minutes) FROM release_collectors c
         JOIN native_indexers n ON n.id=c.source_id WHERE n.connector=$1",
    )
    .bind(connector)
    .fetch_one(pool)
    .await?;
    Ok(ManagedCollection {
        interval_minutes: every.unwrap_or(EVERY),
        indexers,
    })
}

/// Collect from these indexers of a manager and from no others of it. What was collected from one
/// left out goes with it. False: the choice changed since it was read.
pub async fn collect_through(
    pool: &PgPool,
    connector: &str,
    inventory: &IndexerInventory,
    choice: &ManagedChoice,
) -> AppResult<bool> {
    if !(10..=1440).contains(&choice.interval_minutes) {
        return Err(AppError::bad_request(
            "Choose from 10 to 1440 minutes between two reads.",
        ));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,683))")
        .bind(connector)
        .execute(&mut *tx)
        .await?;
    let now: BTreeSet<i64> =
        sqlx::query_scalar("SELECT connector_indexer FROM native_indexers WHERE connector=$1")
            .bind(connector)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
    if now != choice.known.iter().copied().collect() {
        return Ok(false);
    }
    let to: BTreeSet<i64> = choice.indexers.iter().copied().collect();
    let gone: Vec<i64> = now.difference(&to).copied().collect();
    sqlx::query("DELETE FROM native_indexers WHERE connector=$1 AND connector_indexer=ANY($2)")
        .bind(connector)
        .bind(&gone)
        .execute(&mut *tx)
        .await?;
    // Reads spread over the day, and a few to spare for a restart.
    let daily = (1440 + choice.interval_minutes - 1) / choice.interval_minutes + 4;
    for indexer in to {
        let known = inventory.indexers.iter().find(|i| i.id == indexer);
        if known.is_none() && !now.contains(&indexer) {
            return Err(AppError::bad_request(
                "An indexer in this choice is no longer in its manager. Read the list again.",
            ));
        }
        if let Some(i) = known {
            let protocol = match i.protocol.as_deref() {
                Some("usenet") => "newznab",
                _ => "torznab",
            };
            sqlx::query(
                "INSERT INTO native_indexers(name,protocol,endpoint,connector,connector_indexer)
                 VALUES($1,$2,$3,$4,$5) ON CONFLICT(endpoint) DO UPDATE SET name=excluded.name",
            )
            .bind(i.name.trim())
            .bind(protocol)
            .bind(format!("{connector}#{indexer}"))
            .bind(connector)
            .bind(indexer)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO release_collectors(source_id,mode,account_key,daily_limit,manual_reserve,interval_minutes)
             SELECT id,'recent',id::text,$3,0,$4 FROM native_indexers
             WHERE connector=$1 AND connector_indexer=$2
             ON CONFLICT(source_id) DO UPDATE SET daily_limit=excluded.daily_limit,
                interval_minutes=excluded.interval_minutes,next_at=now(),
                revision=release_collectors.revision+1
             WHERE release_collectors.interval_minutes<>excluded.interval_minutes",
        )
        .bind(connector)
        .bind(indexer)
        .bind(daily)
        .bind(choice.interval_minutes)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

type Cached = HashMap<String, (i64, Arc<dyn IndexerSource>)>;
#[derive(Default)]
pub struct Sources {
    made: Mutex<Cached>,
    /// The connected indexer managers, whose indexers can be read through them.
    managers: Vec<Arc<dyn IndexerSource>>,
}
impl Sources {
    pub fn beside(managers: Vec<Arc<dyn IndexerSource>>) -> Sources {
        Sources {
            made: Mutex::default(),
            managers,
        }
    }
    /// A source made elsewhere for one revision of a saved feed, held as a source made here
    /// would be: the database tests' feeds, which call nothing.
    pub fn hold(&self, id: &str, revision: i64, source: Arc<dyn IndexerSource>) {
        self.made
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_string(), (revision, source));
    }
    /// An owner connection check always has a private, cold capabilities cache.
    pub(crate) fn probe(pool: &PgPool, c: &Config, r: &Saved) -> AppResult<Arc<dyn IndexerSource>> {
        Self::default().build(pool, c, r, true)
    }
    pub fn get(&self, pool: &PgPool, c: &Config, r: &Saved) -> AppResult<Arc<dyn IndexerSource>> {
        self.build(pool, c, r, false)
    }
    fn build(
        &self,
        pool: &PgPool,
        c: &Config,
        r: &Saved,
        standalone: bool,
    ) -> AppResult<Arc<dyn IndexerSource>> {
        let mut cache = self
            .made
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((revision, source)) = cache.get(&r.id)
            && *revision == r.revision
        {
            return Ok(source.clone());
        }
        if let Some((connector, indexer)) = r.connector.as_deref().zip(r.connector_indexer) {
            let manager = self.managers.iter().find(|m| m.id() == connector);
            let source: Arc<dyn IndexerSource> = Arc::new(Through {
                pool: pool.clone(),
                source: r.id.clone(),
                id: format!("feed-{}", r.id),
                name: r.name.clone(),
                indexer,
                manager: manager.cloned().ok_or_else(|| {
                    AppError::bad_request("The indexer manager is not connected.")
                })?,
            });
            cache.insert(r.id.clone(), (r.revision, source.clone()));
            return Ok(source);
        }
        let url = address(c, &r.endpoint)?;
        let id = format!("feed-{}", r.id);
        let mut allow = Allowlist::default();
        let error = |_| AppError::Internal("Could not prepare the indexer transport.".into());
        allow
            .allow_integration(
                &id,
                &url.origin().ascii_serialization(),
                (singularr_connector_znab::REGISTRATION.calls)(url.path()),
            )
            .map_err(error)?;
        let timeout = r
            .preferences
            .timeout_seconds
            .map(|n| std::time::Duration::from_secs(n.into()))
            .unwrap_or(c.bootstrap.http_timeout);
        let transport = Outbound::new(allow, timeout)
            .and_then(|o| o.with_direct_resolver(&id, timeout, super::connection::SavedEndpointDns))
            .map_err(error)?;
        let source: Arc<dyn IndexerSource> = Arc::new(
            (singularr_connector_znab::REGISTRATION.connect)(
                id,
                r.name.clone(),
                r.protocol == "torznab",
                Arc::new(crate::acquire::inbox::Budgeted {
                    standalone,
                    pool: pool.clone(),
                    source: r.id.clone(),
                    endpoint: transport.feed_endpoint(url.to_string(), r.key(c)?),
                }),
            )
            .with_preferences(r.preferences.0.clone()),
        );
        let source: Arc<dyn IndexerSource> = Arc::new(crate::acquire::inbox::Remember {
            pool: pool.clone(),
            id: r.id.clone(),
            revision: r.revision,
            name: r.name.clone(),
            sealer: Sealer::of(c),
            inner: source,
        });
        cache.insert(r.id.clone(), (r.revision, source.clone()));
        Ok(source)
    }
    pub async fn active(
        &self,
        pool: &PgPool,
        c: &Config,
        movie: bool,
    ) -> AppResult<(
        Vec<Arc<dyn IndexerSource>>,
        Vec<(String, String, &'static str)>,
    )> {
        let mut rows = list(pool).await?;
        rows.sort_by_key(|r| r.preferences.priority);
        self.made
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|id, (rev, _)| {
                rows.iter()
                    .any(|r| r.enabled && &r.id == id && r.revision == *rev)
            });
        let mut sources = Vec::new();
        let mut errors = Vec::new();
        for r in rows.into_iter().filter(|r| r.enabled) {
            let reason = live_block(&r.preferences, movie);
            if let Some(reason) = reason {
                errors.push((format!("feed-{}", r.id), r.name, reason));
                continue;
            }
            match self.get(pool, c, &r) {
                Ok(s) => sources.push(s),
                Err(_) => errors.push((
                    format!("feed-{}", r.id),
                    r.name,
                    "Connection settings unavailable",
                )),
            }
        }
        Ok((sources, errors))
    }
}
