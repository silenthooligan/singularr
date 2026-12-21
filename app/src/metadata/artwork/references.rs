// A source reference can be shared by several titles. It never proves
// that a caller may see it. Always resolve the title before using it.
use super::{Budget, Picture, Size, read, source::Reference};
use sqlx::PgPool;
use std::collections::HashMap;
use std::path::Path;

pub(crate) const LIMIT: Budget = Budget {
    entries: 1024,
    bytes: 256 * 1024 * 1024,
};

static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Verify one requested page without retaining the image bodies. Use the same
/// rendition as the title route, and share its limit on concurrent disk reads.
pub(crate) async fn placeholders(
    pool: &PgPool,
    data: &Path,
    revisions: &[String],
) -> HashMap<String, String> {
    if revisions.is_empty() || revisions.len() > 250 {
        return HashMap::new();
    }
    let Ok(links) = sqlx::query_as::<_, (String, String)>(
        "SELECT source, artwork FROM artwork_references WHERE source = ANY($1)",
    )
    .bind(revisions)
    .fetch_all(pool)
    .await
    else {
        return HashMap::new();
    };
    if links.is_empty() {
        return HashMap::new();
    }
    let Ok(permit) = READERS.acquire().await else {
        return HashMap::new();
    };
    let data = data.to_owned();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        links
            .into_iter()
            .filter_map(|(revision, id)| {
                let picture = read(&data, &id, Size::Detail).ok()?;
                Some((
                    revision,
                    singularr_platform::smtp::base64(&picture.artwork.thumbhash),
                ))
            })
            .collect::<HashMap<_, _>>()
    })
    .await
    .unwrap_or_default()
}

impl Reference {
    pub(crate) fn revision(&self) -> String {
        super::digest(self.key().as_bytes())
    }

    pub(crate) async fn local(&self, pool: &PgPool, data: &Path) -> Option<Picture> {
        let (id, needs_hash) = sqlx::query_as::<_, (String, bool)>(
            "SELECT artwork, thumbhash IS NULL FROM artwork_references WHERE source = $1",
        )
        .bind(self.revision())
        .fetch_optional(pool)
        .await
        .ok()??;
        let permit = READERS.acquire().await.ok()?;
        let data = data.to_owned();
        let picture = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read(&data, &id, Size::Detail)
        })
        .await
        .ok()?
        .ok()?;
        // Older links have no placeholder. Backfill only the exact entry
        // verified on disk, without refreshing retention or changing a newer link.
        if needs_hash {
            let _ = sqlx::query(
                "UPDATE artwork_references SET thumbhash = $3
                  WHERE source = $1 AND artwork = $2 AND thumbhash IS NULL",
            )
            .bind(self.revision())
            .bind(&picture.artwork.id)
            .bind(&picture.artwork.thumbhash)
            .execute(pool)
            .await;
        }
        Some(picture)
    }

    pub(crate) async fn link(
        &self,
        pool: &PgPool,
        artwork: &super::Artwork,
    ) -> Result<(), sqlx::Error> {
        // Serialize only the short admission transaction. An evicted file
        // leaves a cache miss. The next successful fetch replaces the link.
        let mut tx = pool.begin().await?;
        sqlx::query("LOCK TABLE artwork_references IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO artwork_references (source, artwork, thumbhash) VALUES ($1, $2, $3)
                     ON CONFLICT (source) DO UPDATE SET artwork = EXCLUDED.artwork,
                     thumbhash = EXCLUDED.thumbhash,
                     stored_at = clock_timestamp()",
        )
        .bind(self.revision())
        .bind(&artwork.id)
        .bind(&artwork.thumbhash)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM artwork_references WHERE source IN
                     (SELECT source FROM artwork_references ORDER BY stored_at DESC, source OFFSET $1)")
            .bind(LIMIT.entries as i64).execute(&mut *tx).await?;
        tx.commit().await
    }
}
