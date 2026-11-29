//! Cached native Seerr ratings. Cards read a bulk database projection. Opening a title can
//! refresh that one title; a discover sync also warms a bounded number of due titles.
use crate::catalog::model::TitleKind;
use crate::engines::RequestSite;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, types::Json};
use std::time::Duration;

pub async fn refresh(
    pool: &PgPool,
    site: &dyn RequestSite,
    kind: TitleKind,
    tmdb: i64,
) -> Result<(), sqlx::Error> {
    if !site.supports_ratings() || tmdb <= 0 {
        return Ok(());
    }
    let fence: Option<DateTime<Utc>> = sqlx::query_scalar(
        "INSERT INTO request_rating_sets (connector,kind,tmdb_id,retry_at)
         VALUES ($1,$2,$3,now()+interval '5 minutes')
         ON CONFLICT (kind,tmdb_id,connector) DO UPDATE SET retry_at=EXCLUDED.retry_at
         WHERE request_rating_sets.retry_at <= now() RETURNING retry_at",
    )
    .bind(site.id())
    .bind(kind.as_str())
    .bind(tmdb)
    .fetch_optional(pool)
    .await?;
    let Some(fence) = fence else {
        return Ok(());
    };
    if let Ok(Ok(readings)) =
        tokio::time::timeout(Duration::from_secs(3), site.ratings(kind, tmdb)).await
    {
        sqlx::query("UPDATE request_rating_sets SET readings=$5, observed_at=now(), retry_at=now()+interval '1 day'
                     WHERE connector=$1 AND kind=$2 AND tmdb_id=$3 AND retry_at=$4")
            .bind(site.id()).bind(kind.as_str()).bind(tmdb).bind(fence).bind(Json(readings)).execute(pool).await?;
    }
    Ok(())
}

pub async fn warm_discover(pool: &PgPool, site: &dyn RequestSite) -> Result<(), sqlx::Error> {
    if !site.supports_ratings() {
        return Ok(());
    }
    let due: Vec<(String, i64)> = sqlx::query_as(
        "WITH targets AS (
            SELECT kind,tmdb_id,min(position) AS position FROM discover_items GROUP BY kind,tmdb_id
            UNION ALL SELECT kind,tmdb_id,2147483647 FROM titles WHERE tmdb_id IS NOT NULL
         )
         SELECT d.kind,d.tmdb_id FROM targets d LEFT JOIN request_rating_sets r
         ON r.kind=d.kind AND r.tmdb_id=d.tmdb_id AND r.connector=$1
         WHERE r.retry_at IS NULL OR r.retry_at <= now() GROUP BY d.kind,d.tmdb_id,r.retry_at
         ORDER BY r.retry_at NULLS FIRST,min(d.position),d.kind,d.tmdb_id LIMIT 8",
    )
    .bind(site.id())
    .fetch_all(pool)
    .await?;
    use futures::{StreamExt, TryStreamExt, stream};
    stream::iter(due)
        .filter_map(|(kind, id)| async move { TitleKind::parse(&kind).map(|k| (k, id)) })
        .map(|(kind, id)| refresh(pool, site, kind, id))
        .buffer_unordered(2)
        .try_collect::<Vec<_>>()
        .await?;
    Ok(())
}
