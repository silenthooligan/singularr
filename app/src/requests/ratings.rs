//! On-demand and scheduled reads share the last good publisher scores and per-title claim.
use super::store;
use crate::catalog::model::TitleKind;
use crate::core::error::{AppError, AppResult};
use crate::core::outbound::OutboundError;
use crate::engines::{EngineError, RequestSite};
use sqlx::PgPool;
use std::time::Duration;

pub const BATCH_INTERVAL: Duration = Duration::from_secs(120);
const BATCH_SIZE: i64 = 12;

enum Outcome {
    Skipped,
    Scored,
    NoScores,
    Failed,
    Paused,
}

async fn fetch(
    pool: &PgPool,
    site: &dyn RequestSite,
    kind: TitleKind,
    tmdb: i64,
) -> Result<Outcome, sqlx::Error> {
    if !site.supports_ratings() || tmdb <= 0 {
        return Ok(Outcome::Skipped);
    }
    let Some(fence) = store::claim_rating(pool, site.id(), kind.as_str(), tmdb).await? else {
        return Ok(Outcome::Skipped);
    };
    match tokio::time::timeout(Duration::from_secs(4), site.ratings(kind, tmdb)).await {
        Ok(Ok(readings)) => {
            store::record_ratings(pool, site.id(), kind.as_str(), tmdb, fence, &readings).await?;
            Ok(if readings.is_empty() {
                Outcome::NoScores
            } else {
                Outcome::Scored
            })
        }
        Ok(Err(EngineError::RateLimited { seconds })) => {
            store::block_rating_site(pool, site.id(), i64::from(seconds)).await?;
            Ok(Outcome::Paused)
        }
        Ok(Err(EngineError::Outbound(OutboundError::CircuitOpen { .. }))) => Ok(Outcome::Paused),
        _ => Ok(Outcome::Failed),
    }
}

pub async fn refresh(
    pool: &PgPool,
    site: &dyn RequestSite,
    kind: TitleKind,
    tmdb: i64,
) -> Result<(), sqlx::Error> {
    fetch(pool, site, kind, tmdb).await?;
    Ok(())
}

/// A scheduled batch uses one request at a time and caps the attempted titles even if a job
/// is manually retriggered. A provider pause ends the batch without claiming later titles.
pub async fn warm(pool: &PgPool, site: &dyn RequestSite) -> AppResult<String> {
    if !site.supports_ratings() {
        return Ok("Publisher ratings unavailable".into());
    }
    if !store::claim_rating_batch(pool, site.id(), BATCH_INTERVAL.as_secs() as i32).await? {
        return Ok("Waiting for the next ratings window".into());
    }
    let due = store::due_ratings(pool, site.id(), BATCH_SIZE).await?;
    if due.is_empty() {
        return Ok("Publisher ratings up to date".into());
    }
    let (mut scored, mut empty, mut failed) = (0, 0, 0);
    let mut paused = false;
    for (i, (kind, tmdb)) in due.iter().enumerate() {
        let Some(kind) = TitleKind::parse(kind) else {
            continue;
        };
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        match fetch(pool, site, kind, *tmdb).await? {
            Outcome::Scored => scored += 1,
            Outcome::NoScores => empty += 1,
            Outcome::Failed => {
                failed += 1;
                if failed >= 3 && scored + empty == 0 {
                    break;
                }
            }
            Outcome::Skipped => {}
            Outcome::Paused => {
                paused = true;
                break;
            }
        }
    }
    if failed > 0 && scored + empty == 0 {
        return Err(AppError::Upstream(format!(
            "Publisher ratings unavailable. {failed} awaiting retry."
        )));
    }
    let suffix = if paused { " · Provider paused" } else { "" };
    Ok(format!(
        "{scored} with scores · {empty} without scores · {failed} awaiting retry{suffix}"
    ))
}
