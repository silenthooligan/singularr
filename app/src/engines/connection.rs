//! Effective Plex connection. Read deployment pins from the original bootstrap configuration.
//! The public view never opens a credential. Only an owner runtime resolves a saved token.
mod overlay;
use crate::core::config::{Config, MediaServerConfig, MediaServerKind};
use crate::core::error::{AppError, AppResult};
pub use overlay::with_saved_plex;
use reqwest::Url;
use serde::Serialize;
use singularr_platform::credentials::{CredentialError, CredentialKey};
use sqlx::{PgConnection, PgPool};
use std::net::IpAddr;
use std::path::Path;
use utoipa::ToSchema;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionSource {
    None,
    Deployment,
    Saved,
}

#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    pub integration_id: String,
    pub source: ConnectionSource,
    /// The HTTP(S) base address. A deployment URL containing credentials is withheld.
    pub url: Option<String>,
    pub token_set: bool,
    /// An address and token are configured. A separate test checks the server.
    pub configured: bool,
    pub editable: bool,
    pub revision: i64,
}

pub struct ResolvedPlex {
    pub revision: i64,
    pub server: Option<MediaServerConfig>,
    pub view: ConnectionView,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Saved {
    installation: String,
    pub(crate) revision: i64,
    pub(crate) endpoint: Option<String>,
    pub(crate) sealed_token: Option<Vec<u8>>,
}

const SELECT: &str = "SELECT installation::text, revision, endpoint, sealed_token FROM plex_connection WHERE singleton";

/// The first Plex stanza governs the runtime. An explicit file declaration pins even an
/// incomplete named connection; environmental defaults with both values blank stay editable.
pub(crate) fn pinned_server(config: &Config) -> Option<&MediaServerConfig> {
    config
        .media_servers
        .iter()
        .find(|m| m.kind == MediaServerKind::Plex)
        .filter(|m| {
            m.url.is_some()
                || m.secret.is_some()
                || config
                    .integration(&m.id)
                    .is_some_and(|i| i.source == "instance file")
        })
}

impl Saved {
    pub(crate) async fn locked(conn: &mut PgConnection) -> AppResult<Self> {
        Ok(sqlx::query_as("SELECT installation::text, revision, endpoint, sealed_token FROM plex_connection WHERE singleton FOR UPDATE")
            .fetch_one(conn)
            .await?)
    }

    /// Commit the masked audit receipt and replacement (or tombstone) with the row lock.
    pub(crate) async fn replace(
        mut self,
        mut tx: crate::core::journal::JournalTx,
        config: &Config,
        actor: &str,
        revision: i64,
        endpoint: Option<String>,
        sealed: Option<Vec<u8>>,
    ) -> AppResult<ConnectionView> {
        sqlx::query(
            "UPDATE plex_connection SET endpoint=$1, sealed_token=$2, revision=$3 WHERE singleton",
        )
        .bind(&endpoint)
        .bind(&sealed)
        .bind(revision)
        .execute(tx.conn())
        .await?;
        self.endpoint = endpoint;
        self.sealed_token = sealed;
        self.revision = revision;
        let view = self.view(config);
        tx.append_one(crate::core::journal::event(
            "plex_connection_changed",
            "integration",
            &view.integration_id,
            actor,
            serde_json::json!({"revision":revision,"configured":view.configured}),
        ))
        .await?;
        tx.commit().await?;
        Ok(view)
    }

    pub(crate) fn view(&self, config: &Config) -> ConnectionView {
        if let Some(server) = pinned_server(config) {
            let safe_url = server.url.as_deref().and_then(normalize_url).filter(|url| {
                !server
                    .secret
                    .as_deref()
                    .is_some_and(|secret| url.contains(secret))
            });
            return ConnectionView {
                integration_id: server.id.clone(),
                source: ConnectionSource::Deployment,
                url: safe_url,
                token_set: server.secret.is_some(),
                configured: server.configured(),
                editable: false,
                revision: self.revision,
            };
        }
        ConnectionView {
            integration_id: config
                .media_servers
                .iter()
                .find(|m| m.kind == MediaServerKind::Plex)
                .map(|m| m.id.clone())
                .unwrap_or_else(|| "plex".into()),
            source: if self.endpoint.is_some() {
                ConnectionSource::Saved
            } else {
                ConnectionSource::None
            },
            url: self.endpoint.clone(),
            token_set: self.sealed_token.is_some(),
            configured: self.endpoint.is_some() && self.sealed_token.is_some(),
            editable: true,
            revision: self.revision,
        }
    }

    fn context(&self, endpoint: &str, revision: i64) -> String {
        format!(
            "singularr/plex/v1\0{}\0{revision}\0{endpoint}",
            self.installation
        )
    }

    fn key(config: &Config, create: bool) -> AppResult<CredentialKey> {
        CredentialKey::load(
            Path::new(&config.geoip.data_dir),
            config.connection_key.as_deref(),
            create,
        )
        .map_err(key_error)
    }

    pub(crate) fn seal(
        &self,
        config: &Config,
        url: &str,
        revision: i64,
        token: &str,
    ) -> AppResult<Vec<u8>> {
        let key = Self::key(config, self.sealed_token.is_none())?;
        // Never overwrite encrypted data with a different installation key by accident.
        if self.sealed_token.is_some() {
            self.open(&key)?;
        }
        key.seal(self.context(url, revision).as_bytes(), token.as_bytes())
            .map_err(key_error)
    }

    fn open(&self, key: &CredentialKey) -> AppResult<String> {
        let endpoint = self
            .endpoint
            .as_deref()
            .ok_or_else(|| key_error(CredentialError::Authentication))?;
        let sealed = self
            .sealed_token
            .as_deref()
            .ok_or_else(|| key_error(CredentialError::Authentication))?;
        let plain = key
            .open(self.context(endpoint, self.revision).as_bytes(), sealed)
            .map_err(key_error)?;
        String::from_utf8(plain).map_err(|_| key_error(CredentialError::Authentication))
    }
}

fn key_error(e: CredentialError) -> AppError {
    AppError::Internal(e.to_string())
}

/// Serialize installing derived Plex state with the credential transaction.
pub async fn locked_revision(conn: &mut PgConnection) -> AppResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT revision FROM plex_connection WHERE singleton FOR SHARE")
            .fetch_one(conn)
            .await?,
    )
}

/// A lightweight durable revision check for other owner replicas.
pub async fn revision(pool: &PgPool) -> AppResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT revision FROM plex_connection WHERE singleton")
            .fetch_one(pool)
            .await?,
    )
}

/// Read the public connection status even when a key is unavailable so the owner can recover.
pub async fn view(pool: &PgPool, config: &Config) -> AppResult<ConnectionView> {
    Ok(sqlx::query_as::<_, Saved>(SELECT)
        .fetch_one(pool)
        .await?
        .view(config))
}

pub async fn resolve(pool: &PgPool, config: &Config) -> AppResult<ResolvedPlex> {
    let saved: Saved = sqlx::query_as(SELECT).fetch_one(pool).await?;
    let view = saved.view(config);
    let server = match view.source {
        ConnectionSource::Deployment => pinned_server(config).filter(|s| s.configured()).cloned(),
        ConnectionSource::Saved => {
            let key = Saved::key(config, false)?;
            Some(MediaServerConfig {
                id: view.integration_id.clone(),
                kind: MediaServerKind::Plex,
                url: view.url.clone(),
                secret: Some(saved.open(&key)?),
                web_url: None,
            })
        }
        ConnectionSource::None => None,
    };
    Ok(ResolvedPlex {
        revision: view.revision,
        view,
        server,
    })
}

/// A saved endpoint is an HTTP(S) base address. Local Plex servers and reverse proxy prefixes
/// are supported. Secrets belong in the token field, never in userinfo, a query or fragment.
/// Cloud metadata, link-local, multicast and unspecified addresses cannot be Plex endpoints.
pub(crate) fn normalize_url(input: &str) -> Option<String> {
    let input = input.trim();
    if input.len() > 2048
        || input
            .chars()
            .any(|c| c.is_control() || c == '\\' || c == '@')
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url
            .path()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._~-".contains(&b))
    {
        return None;
    }
    let host = url
        .host_str()?
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    if matches!(
        host,
        "metadata.google.internal" | "instance-data.ec2.internal" | "metadata.azure.internal"
    ) || host.parse::<IpAddr>().is_ok_and(forbidden_ip)
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_owned())
}

fn forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.octets() == [100, 100, 100, 200]
        }
        IpAddr::V6(ip) => {
            ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip == std::net::Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| forbidden_ip(IpAddr::V4(v4)))
        }
    }
}
