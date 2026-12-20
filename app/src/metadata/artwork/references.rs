// A source reference can be shared by several titles. It never proves
// that a caller may see it. Always resolve the title before using it.
use super::{Budget, Picture, Size, read, source::Reference};
use sqlx::PgPool;
use std::path::Path;

pub(crate) const LIMIT: Budget = Budget {
    entries: 1024,
    bytes: 256 * 1024 * 1024,
};

impl Reference {
    pub(crate) fn revision(&self) -> String {
        super::digest(self.key().as_bytes())
    }

    pub(crate) async fn local(&self, pool: &PgPool, data: &Path) -> Option<Picture> {
        let id = sqlx::query_scalar::<_, String>(
            "SELECT artwork FROM artwork_references WHERE source = $1",
        )
        .bind(self.revision())
        .fetch_optional(pool)
        .await
        .ok()??;
        static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = READERS.acquire().await.ok()?;
        let data = data.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read(&data, &id, Size::Detail)
        })
        .await
        .ok()?
        .ok()
    }

    pub(crate) async fn link(&self, pool: &PgPool, id: &str) -> Result<(), sqlx::Error> {
        // Serialize only the short admission transaction. An evicted file
        // leaves a cache miss. The next successful fetch replaces the link.
        let mut tx = pool.begin().await?;
        sqlx::query("LOCK TABLE artwork_references IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO artwork_references (source, artwork) VALUES ($1, $2)
                     ON CONFLICT (source) DO UPDATE SET artwork = EXCLUDED.artwork,
                     stored_at = clock_timestamp()",
        )
        .bind(self.revision())
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM artwork_references WHERE source IN
                     (SELECT source FROM artwork_references ORDER BY stored_at DESC, source OFFSET $1)")
            .bind(LIMIT.entries as i64).execute(&mut *tx).await?;
        tx.commit().await
    }
}
