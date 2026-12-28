//! Owner permission, viewer consent and idempotent signed-in Watchlist intake.
use super::{IntentWrite, Submitted};
use crate::core::journal::{Journal, event};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

#[derive(sqlx::FromRow, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WatchlistPermission {
    pub account: String,
    pub revision: i64,
    pub movies: bool,
    pub shows: bool,
    pub current: bool,
    pub checked_at: Option<DateTime<Utc>>,
    pub last_result: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WatchlistChange {
    pub revision: i64,
    pub movies: bool,
    pub shows: bool,
    pub confirm: bool,
}

pub async fn permissions(pool: &PgPool) -> Result<Vec<WatchlistPermission>, sqlx::Error> {
    sqlx::query_as(
        "SELECT w.plex_account_id::text AS account,w.revision,w.movies,w.shows,
        EXISTS(SELECT FROM request_viewer_access a CROSS JOIN request_portal_policy p
           WHERE a.plex_account_id=w.plex_account_id AND a.allowed AND a.seerr_user_id IS NULL
             AND a.generation=w.generation AND w.portal_revision=p.revision) AS current,
        w.checked_at,w.last_result FROM request_watchlists w ORDER BY w.plex_account_id",
    )
    .fetch_all(pool)
    .await
}

pub async fn change(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    account: i64,
    c: &WatchlistChange,
) -> Result<bool, sqlx::Error> {
    if !c.confirm || account <= 0 || c.revision < 0 {
        return Ok(false);
    }
    let mut tx = journal.begin(pool).await?;
    super::bound_lock_waits(tx.conn(), std::time::Duration::from_secs(3)).await?;
    let portal: i64 = sqlx::query_scalar("SELECT revision FROM request_portal_policy FOR SHARE")
        .fetch_one(tx.conn())
        .await?;
    sqlx::query("SELECT lock_request_viewer($1)")
        .bind(account)
        .execute(tx.conn())
        .await?;
    let current: Option<i64> = sqlx::query_scalar(
        "SELECT revision FROM request_watchlists WHERE plex_account_id=$1 FOR UPDATE",
    )
    .bind(account)
    .fetch_optional(tx.conn())
    .await?;
    if current.unwrap_or_default() != c.revision {
        return Ok(false);
    }
    let generation: Option<i64> = sqlx::query_scalar(
        "SELECT generation FROM request_viewer_access WHERE plex_account_id=$1
        AND allowed AND seerr_user_id IS NULL",
    )
    .bind(account)
    .fetch_optional(tx.conn())
    .await?;
    if (c.movies || c.shows) && generation.is_none() {
        return Ok(false);
    }
    sqlx::query("INSERT INTO request_watchlists(plex_account_id,generation,portal_revision,movies,shows)
        VALUES($1,$2,$3,$4,$5) ON CONFLICT(plex_account_id) DO UPDATE SET generation=$2,portal_revision=$3,
        revision=request_watchlists.revision+1,movies=$4,shows=$5,follow_movies=false,follow_shows=false,
        seen='{}',scan_offset=0,baseline=false,last_result=NULL,checked_at=NULL")
        .bind(account).bind(generation.unwrap_or_default()).bind(portal).bind(c.movies).bind(c.shows)
        .execute(tx.conn()).await?;
    tx.append_one(event(
        "request_watchlist_permission",
        "request_viewer",
        account,
        actor,
        serde_json::json!({"movies":c.movies,"shows":c.shows}),
    ))
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[derive(sqlx::FromRow)]
pub struct Preference {
    pub revision: i64,
    pub movies: bool,
    pub shows: bool,
    pub follow_movies: bool,
    pub follow_shows: bool,
    pub baseline: bool,
    pub seen: Vec<String>,
    pub scan_offset: i32,
    pub checked_at: Option<DateTime<Utc>>,
    pub last_result: Option<String>,
}
pub async fn preference(pool: &PgPool, token: &str) -> Result<Option<Preference>, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let result = sqlx::query_as("SELECT * FROM face_watchlist")
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(result)
}

/// A claim and any new receipt commit together, under the viewer lock.
/// The normal worker evaluates the exact same immutable policy and quotas.
pub async fn submit(
    pool: &PgPool,
    token: &str,
    revision: i64,
    command: &str,
    items: &[String],
    request: Option<(&IntentWrite<'_>, &[(i32, i32)])>,
) -> Result<Submitted, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    if let Err(e) = sqlx::query(
        "INSERT INTO request_watchlist_choices(revision,command,items) VALUES($1,$2,$3)",
    )
    .bind(revision)
    .bind(command)
    .bind(items)
    .execute(&mut *tx)
    .await
    {
        return if matches!(
            e.as_database_error().and_then(|db| db.code()).as_deref(),
            Some("28000" | "55P03" | "23505")
        ) {
            Ok(Submitted::Unchanged)
        } else {
            Err(e)
        };
    }
    if let Some((w, counts)) = request {
        if command != "claim" || items.len() != 1 || !items[0].starts_with(&format!("{}:", w.kind))
        {
            return Ok(Submitted::Unchanged);
        }
        // The claim trigger holds the admission, viewer, rules and destination locks.
        // Re-read coverage here, after every external lookup. The destination can
        // have changed while Plex and the metadata provider were answering.
        let target = super::targets::viewer_on(&mut tx, w.kind, w.tmdb_id, false).await?;
        if !target.scoped {
            return Ok(Submitted::Unchanged);
        }
        let mut seasons = Vec::new();
        if w.kind == "show" {
            for &(number, count) in counts {
                if number > 0
                    && count > 0
                    && !matches!(
                        target.season(number, count),
                        Some("available" | "requested")
                    )
                {
                    seasons.push(number);
                }
            }
            seasons.sort_unstable();
            seasons.dedup();
            if seasons.len() > 100 || counts.is_empty() {
                return Ok(Submitted::Unchanged);
            }
        }
        if (w.kind == "movie" && target.movie().is_some())
            || (w.kind == "show" && seasons.is_empty())
        {
            tx.commit().await?;
            return Ok(Submitted::Recorded);
        }
        let used: i64 = sqlx::query_scalar(
            "SELECT count(asked_at) FROM face_my_requests
          WHERE source='intent' AND asked_at>statement_timestamp()-interval '1 hour'",
        )
        .fetch_one(&mut *tx)
        .await?;
        if used >= super::REQUESTS_PER_HOUR as i64 {
            return Ok(Submitted::HourlyLimit);
        }
        super::record_intent(
            &mut tx,
            &IntentWrite {
                seasons: &seasons,
                ..*w
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Submitted::Recorded)
}
