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
}

impl Authority {
    pub async fn of(conn: &mut PgConnection) -> Result<Self, sqlx::Error> {
        sqlx::query_as(
            "SELECT pid, backend_start FROM pg_stat_activity WHERE pid = pg_backend_pid()",
        )
        .fetch_one(conn)
        .await
    }

    async fn present(self, conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
              WHERE l.pid = $1 AND a.backend_start = $2 AND l.locktype = 'advisory'
                AND l.database = a.datid AND l.objsubid = 1 AND l.granted AND l.mode = 'ShareLock'
                AND l.classid = ($3::bigint >> 32)::oid AND l.objid = ($3::bigint & 4294967295)::oid)",
        )
        .bind(self.pid).bind(self.backend_start).bind(super::store::PLEX_RUNTIME_LOCK)
        .fetch_one(conn).await
    }

    pub async fn ready(self, pool: &PgPool) -> bool {
        let Ok(mut conn) = pool.acquire().await else {
            return false;
        };
        self.present(&mut conn).await.unwrap_or(false)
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
                    if acquired && self.present(conn).await? {
                        Ok(())
                    } else {
                        Err(sqlx::Error::Protocol(
                            "The media connection generation has retired.".into(),
                        ))
                    }
                })
            })
            .before_acquire(move |conn, _| Box::pin(async move { self.present(conn).await }))
            .connect(url)
            .await
    }
}
