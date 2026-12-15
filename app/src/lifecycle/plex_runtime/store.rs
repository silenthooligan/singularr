use chrono::{DateTime, Utc};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;

/// Both values identify a particular server session, including across a primary restart
/// that recycles backend PIDs. Only that session holds this generation's coordinating lock.
#[derive(Clone, Copy, sqlx::FromRow)]
pub struct Authority {
    pid: i32,
    backend_start: DateTime<Utc>,
    revision: i64,
}

impl Authority {
    pub async fn of(conn: &mut PgConnection, revision: i64) -> Result<Self, sqlx::Error> {
        sqlx::query_as(
            "SELECT pid, backend_start, $1::bigint AS revision FROM pg_stat_activity WHERE pid = pg_backend_pid()",
        )
        .bind(revision)
        .fetch_one(conn)
        .await
    }

    async fn authorized(self, conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
              WHERE l.pid = $1 AND a.backend_start = $2 AND l.locktype = 'advisory'
                AND l.database = a.datid AND l.objsubid = 1 AND l.granted AND l.mode = 'ShareLock'
                AND l.classid = ($3::bigint >> 32)::oid AND l.objid = ($3::bigint & 4294967295)::oid)
             AND EXISTS (SELECT 1 FROM plex_connection WHERE singleton AND revision = $4)",
        )
        .bind(self.pid).bind(self.backend_start).bind(super::store::PLEX_RUNTIME_LOCK).bind(self.revision)
        .fetch_one(conn).await
    }

    pub async fn ready(self, pool: &PgPool) -> bool {
        let Ok(mut conn) = pool.acquire().await else {
            return false;
        };
        self.authorized(&mut conn).await.unwrap_or(false)
    }

    /// The permits have their own small pool. A slow server cannot use up the pool needed
    /// to change its credentials or the pool needed to write the library.
    pub fn guard_outbound(
        self,
        out: crate::core::outbound::Outbound,
        id: &str,
        config: &crate::core::config::Config,
    ) -> Result<crate::core::outbound::Outbound, sqlx::Error> {
        let permits = permits(&out, id, config)?;
        Ok(self.guard_with(out, id, permits))
    }

    /// [`guard_outbound`](Self::guard_outbound) with the permits' pool made by [`permits`].
    pub fn guard_with(
        self,
        out: crate::core::outbound::Outbound,
        id: &str,
        permits: PgPool,
    ) -> crate::core::outbound::Outbound {
        out.with_admission(
            id,
            std::sync::Arc::new(PlexDispatch {
                authority: self,
                permits,
            }),
        )
    }

    /// Every physical app connection independently fences its existing transaction against
    /// a source replacement. After a PostgreSQL failover a replacement connection must
    /// prove its coordinator still exists before it can read or write the new primary.
    pub async fn pool(self, url: &str, max: u32) -> Result<PgPool, sqlx::Error> {
        PgPoolOptions::new()
            .max_connections(max)
            .acquire_timeout(Duration::from_secs(10))
            .after_connect(move |conn, _| {
                Box::pin(async move {
                    let acquired: bool =
                        sqlx::query_scalar("SELECT pg_try_advisory_lock_shared($1)")
                            .bind(super::store::PLEX_RUNTIME_LOCK)
                            .fetch_one(&mut *conn)
                            .await?;
                    if acquired && self.authorized(conn).await? {
                        Ok(())
                    } else {
                        Err(sqlx::Error::Protocol(
                            "The media connection generation has retired.".into(),
                        ))
                    }
                })
            })
            .before_acquire(move |conn, _| Box::pin(async move { self.authorized(conn).await }))
            .connect(url)
            .await
    }
}

/// The pool of a guarded server's permits: one connection for each call to it at once, its
/// profile's `in_flight` (16 for a media server). Each call holds its permit's transaction while
/// it is out. One process guards one server, the Plex server of its owner runtime, so this pool
/// is one whatever the number of servers (#250).
pub fn permits(
    out: &crate::core::outbound::Outbound,
    id: &str,
    config: &crate::core::config::Config,
) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(u32::from(out.allowlist().profile_of(id).in_flight).max(1))
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy(&config.bootstrap.database_url)
}

struct PlexDispatch {
    authority: Authority,
    permits: PgPool,
}

#[async_trait::async_trait]
impl crate::core::outbound::DispatchAdmission for PlexDispatch {
    async fn acquire(&self) -> Option<Box<dyn Send>> {
        let mut tx = self.permits.begin().await.ok()?;
        let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock_shared($1)")
            .bind(super::store::PLEX_RUNTIME_LOCK)
            .fetch_one(&mut *tx)
            .await
            .ok()?;
        if held && self.authority.authorized(&mut tx).await.ok()? {
            Some(Box::new(tx))
        } else {
            None
        }
    }
}
