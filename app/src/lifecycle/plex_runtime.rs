//! Fence successive Plex runtimes on one database, including a second owner process.
//! Each active generation holds a shared advisory lock on a dedicated session. Only after
//! its requests and jobs drain may an endpoint change retire the old read models. The plays
//! stay with their integration: the plays passes tell a server by its machine identifier.

use crate::catalog::store as catalog;
use crate::core::config::{Config, MediaServerKind};
use crate::engines::connection;
use crate::lifecycle::store;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};
use std::time::Duration;

#[path = "plex_runtime/store.rs"]
mod authority_store;
pub use authority_store::{Authority, permits};

/// The connection is dedicated: dropping it releases its session-level advisory lock.
pub struct Lease {
    session: PgConnection,
    pub authority: Authority,
}

impl Lease {
    pub async fn acquire(config: &Config, revision: i64) -> Result<Self, String> {
        tokio::time::timeout(
            Duration::from_secs(25),
            Self::acquire_inner(config, revision),
        )
        .await
        .map_err(|_| {
            "Another owner did not release the previous Plex runtime in time.".to_string()
        })?
    }

    /// Only a trusted owner holds this lease. Replicas taking jobs from the
    /// same queue must agree about the request site, sync and fixed access.
    /// Startup retires placement grants only after every active owner agrees
    /// about the worker's role. A replica can mount the socket elsewhere.
    /// Editable grants are compared to the original saved row on every send.
    pub async fn start_requests(
        &mut self,
        engines: &crate::engines::service::EngineSet,
        sync: bool,
        rules: &crate::core::config::RequestRulesConfig,
    ) -> Result<(), String> {
        let mut sites: Vec<_> = engines
            .request_sites
            .iter()
            .map(|site| {
                let access = engines.access.of(site.id());
                (
                    site.site(),
                    site.id(),
                    site.request_endpoint(),
                    access.fixed().then(|| access.allows("request")),
                )
            })
            .collect();
        sites.sort_unstable();
        let mut owners = rules.owners.clone();
        owners.sort_unstable();
        owners.dedup();
        let policy = serde_json::json!({
            "placement":engines.placement_socket.is_some(),
            "sync":sync,"sites":sites,"gate":rules.season_gate,
            "limit":rules.max_seasons,"owners":owners,
        });
        let run = tokio::time::timeout(
            Duration::from_secs(10),
            store::request_run(&mut self.session, &policy),
        )
        .await
        .map_err(|_| {
            "The request worker did not release its previous configuration in time.".to_string()
        })?
        .map_err(|e| format!("Request intake could not start: {e}"))?
        .ok_or("Owner replicas must have the same request sites, rules, sync, access and placement worker configuration.")?;
        engines
            .request_run
            .set(run)
            .map_err(|_| "Request intake already started.".to_string())
    }

    pub async fn alive(&mut self) -> bool {
        matches!(
            tokio::time::timeout(Duration::from_secs(2), self.session.ping()).await,
            Ok(Ok(()))
        )
    }

    async fn held(mut session: PgConnection, revision: i64) -> Result<Self, String> {
        let authority = Authority::of(&mut session, revision)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Self { session, authority })
    }

    async fn acquire_inner(config: &Config, revision: i64) -> Result<Self, String> {
        let mut session = PgConnection::connect(&config.bootstrap.database_url)
            .await
            .map_err(|e| e.to_string())?;
        let server = config
            .media_servers
            .iter()
            .find(|s| s.kind == MediaServerKind::Plex && s.configured());
        let id = server.map(|s| s.id.as_str());
        let endpoint = server
            .and_then(|s| s.url.as_deref())
            .map(|url| hex::encode(Sha256::digest(url.trim_end_matches('/').as_bytes())));
        let credential = server.and_then(|s| s.secret.as_deref()).map(|token| {
            let mut digest = Sha256::new();
            digest.update(b"singularr/plex/authority/v1");
            digest.update(token.as_bytes());
            hex::encode(digest.finalize())
        });
        // Two replicas must never both queue an exclusive upgrade while one of them
        // already started its new generation. Try the exclusive lock, then reread.
        loop {
            store::plex_lock_shared(&mut session)
                .await
                .map_err(|e| e.to_string())?;
            let state = store::plex_runtime(&mut session)
                .await
                .map_err(|e| e.to_string())?;
            if state.revision == revision
                && state.integration.as_deref() == id
                && state.endpoint_hash == endpoint
                && state.credential_hash == credential
            {
                return Self::held(session, revision).await;
            }
            store::plex_unlock_shared(&mut session)
                .await
                .map_err(|e| e.to_string())?;
            if store::plex_try_exclusive(&mut session)
                .await
                .map_err(|e| e.to_string())?
            {
                let mut tx = session.begin().await.map_err(|e| e.to_string())?;
                let current = connection::locked_revision(&mut tx)
                    .await
                    .map_err(|e| e.to_string())?;
                if current != revision {
                    return Err("A newer Plex connection is being applied.".into());
                }
                let state = store::plex_runtime(&mut tx)
                    .await
                    .map_err(|e| e.to_string())?;
                // Plays stay with their integration when its address changes or the connection
                // is removed: which server answers is the plays passes' to say, by its machine
                // identifier (`plays::service::confirm_server`). Another integration id keeps
                // apart the plays of the one before.
                let another_integration = matches!(
                    (state.integration.as_deref(), id),
                    (Some(old), Some(new)) if old != new
                );
                if state.revision < 0 {
                    // Older releases did not record an endpoint. Refresh their inventory even
                    // when the upgrade also removed a named deployment connector.
                    for old in catalog::legacy_plex_servers(&mut tx)
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        clear_inventory(&mut tx, &old)
                            .await
                            .map_err(|e| e.to_string())?;
                        if Some(old.as_str()) != id {
                            crate::plays::store::rename_server(
                                &mut tx,
                                &old,
                                &format!("retired:{old}:legacy"),
                            )
                            .await
                            .map_err(|e| e.to_string())?;
                        }
                    }
                } else if let Some(old) = &state.integration {
                    // Rotating a token at a stable address can reduce the visible libraries.
                    // Start that credential with an empty baseline before accepting its reads.
                    clear_inventory(&mut tx, old)
                        .await
                        .map_err(|e| e.to_string())?;
                    if another_integration && let Some(hash) = &state.endpoint_hash {
                        crate::plays::store::rename_server(
                            &mut tx,
                            old,
                            &format!("retired:{old}:{hash}"),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    }
                }
                if state.revision >= 0
                    && another_integration
                    && let (Some(id), Some(hash)) = (id, &endpoint)
                {
                    crate::plays::store::rename_server(
                        &mut tx,
                        &format!("retired:{id}:{hash}"),
                        id,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                }
                store::set_plex_runtime(
                    &mut tx,
                    revision,
                    id,
                    endpoint.as_deref(),
                    credential.as_deref(),
                )
                .await
                .map_err(|e| e.to_string())?;
                tx.commit().await.map_err(|e| e.to_string())?;
                store::plex_lock_shared(&mut session)
                    .await
                    .map_err(|e| e.to_string())?;
                store::plex_unlock_exclusive(&mut session)
                    .await
                    .map_err(|e| e.to_string())?;
                return Self::held(session, revision).await;
            }
            if state.revision == revision {
                // An active replica already owns this durable revision under another
                // deployment's URL, token or integration id. Waiting cannot resolve a pin.
                return Err(
                    "Owner replicas must have the same Plex deployment configuration.".into(),
                );
            }
            if state.revision > revision {
                return Err("A newer Plex connection is being applied.".into());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
}

async fn clear_inventory(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    catalog::clear_server_inventory(conn, id).await?;
    crate::music::store::replace_server_music(conn, id, &[], &[], &[]).await?;
    crate::engines::store::forget_server(conn, id).await
}
