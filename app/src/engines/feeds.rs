//! Operator-managed direct release feeds. Each revision owns its credential and capability cache.
use crate::core::{
    config::{Config, plex_base_url},
    error::{AppError, AppResult},
    outbound::{Allowlist, Outbound},
};
use serde::{Deserialize, Serialize};
use singularr_platform::credentials::CredentialKey;
use singularr_sdk::indexers::{IndexerPreferences, IndexerSource};
use sqlx::PgPool;
use sqlx::types::Json;
use std::{
    collections::HashMap,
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
    let mut reserved = super::service::allowlist(config).map_err(|_| key_error())?;
    for i in &config.integrations {
        if let Some(base) = &i.url {
            reserved
                .allow_engine(&i.id, base, &[])
                .map_err(|_| key_error())?;
        }
    }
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
    Ok(sqlx::query_as("SELECT id::text,name,protocol,endpoint,enabled,revision,sealed_key,preferences FROM native_indexers ORDER BY lower(name),id")
        .fetch_all(pool)
        .await?)
}
pub async fn one(pool: &PgPool, id: &str) -> AppResult<Saved> {
    sqlx::query_as("SELECT id::text,name,protocol,endpoint,enabled,revision,sealed_key,preferences FROM native_indexers WHERE id::text=$1")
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
        let saved = sqlx::query_as::<_, Saved>("SELECT id::text,name,protocol,endpoint,enabled,revision,sealed_key,preferences FROM native_indexers WHERE id::text=$1 FOR UPDATE")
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
    Ok(
        sqlx::query("DELETE FROM native_indexers WHERE id::text=$1 AND revision=$2")
            .bind(id)
            .bind(revision)
            .execute(pool)
            .await?
            .rows_affected()
            == 1,
    )
}
type Cached = HashMap<String, (i64, Arc<dyn IndexerSource>)>;
#[derive(Default)]
pub struct Sources(Mutex<Cached>);
impl Sources {
    /// A source made elsewhere for one revision of a saved feed, held as a source made here
    /// would be: the database tests' feeds, which call nothing.
    pub fn hold(&self, id: &str, revision: i64, source: Arc<dyn IndexerSource>) {
        self.0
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
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((revision, source)) = cache.get(&r.id)
            && *revision == r.revision
        {
            return Ok(source.clone());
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
        self.0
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
