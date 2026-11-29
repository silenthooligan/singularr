//! Fence successive Plex runtimes on one database, including a second owner process.
//! Each active generation holds a shared advisory lock on a dedicated session. Only after
//! its requests and jobs drain may an endpoint change retire the old read models.

use crate::catalog::store as catalog;
use crate::core::config::{Config, MediaServerKind};
use crate::engines::connection;
use crate::lifecycle::store;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};
use std::time::Duration;

/// The connection is dedicated: dropping it releases its session-level advisory lock.
pub struct Lease {
    _session: PgConnection,
}

impl Lease {
    pub async fn acquire(config: &Config, revision: i64) -> Result<Self, String> {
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
            {
                return Ok(Self { _session: session });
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
                if state.revision >= 0
                    && (state.integration.as_deref() != id || state.endpoint_hash != endpoint)
                {
                    if let (Some(old), Some(hash)) = (&state.integration, &state.endpoint_hash) {
                        catalog::write_title_server(&mut tx, old, &[])
                            .await
                            .map_err(|e| e.to_string())?;
                        catalog::write_server_libraries(&mut tx, old, &[])
                            .await
                            .map_err(|e| e.to_string())?;
                        crate::music::store::replace_server_music(&mut tx, old, &[], &[], &[])
                            .await
                            .map_err(|e| e.to_string())?;
                        crate::plays::store::rename_plex_history(
                            &mut tx,
                            old,
                            &format!("retired:{old}:{hash}"),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                        crate::engines::store::forget_server(&mut tx, old)
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    if let (Some(id), Some(hash)) = (id, &endpoint) {
                        crate::plays::store::rename_plex_history(
                            &mut tx,
                            &format!("retired:{id}:{hash}"),
                            id,
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    }
                }
                store::set_plex_runtime(&mut tx, revision, id, endpoint.as_deref())
                    .await
                    .map_err(|e| e.to_string())?;
                tx.commit().await.map_err(|e| e.to_string())?;
                store::plex_lock_shared(&mut session)
                    .await
                    .map_err(|e| e.to_string())?;
                store::plex_unlock_exclusive(&mut session)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(Self { _session: session });
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
}
