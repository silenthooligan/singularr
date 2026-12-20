//! On-demand and scheduled reads share the last good publisher scores and per-title claim.
//!
//! A read the site answered with an error for one title (a 5xx, an error envelope, an answer
//! that cannot be read) is that title's: its short reason is kept on the title, and the title
//! waits longer each time it fails in a row (`store::record_rating_failure`: 5 minutes, an hour,
//! a day). A read the site did not answer (no connection, none in time, a gateway's 502 to 504:
//! a proxy in front of a site that is down) keeps its reason too, but is no fault of the title: it
//! waits 5 minutes, however long the site is down. A scheduled batch reads on past failures; it
//! stops when the site asks for a pause, when its ratings reads are paused, and after three reads
//! in a row the site did not answer. Ratings reads keep a pause of their own on the way out
//! (`CallKind::Ratings`): when they fail past its limit, the site's request and account reads go
//! on. If a batch has failures and no answers, the job fails with the cause even when the next
//! read finds a pause. A pause alone fails no job. Both results include the end of a known
//! pause. Successful batches count the titles waiting for another read and give the reasons.
use super::store;
use crate::catalog::model::TitleKind;
use crate::core::error::{AppError, AppResult};
use crate::core::outbound::{OutboundError, short_reason};
use crate::engines::{EngineError, RequestSite};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgPool;
use std::time::Duration;

pub const BATCH_INTERVAL: Duration = Duration::from_secs(120);
const BATCH_SIZE: i64 = 12;
/// Reads in a row the site did not answer before a batch stops: the site is down, and the rest
/// waits for the next batch.
const UNANSWERED_IN_A_ROW: usize = 3;

enum Outcome {
    Skipped,
    Scored,
    NoScores,
    /// The read failed: its short reason, and whether the site answered it at all.
    Failed {
        reason: &'static str,
        answered: bool,
    },
    /// The ratings reads pause until then: the site asked for a wait, or they failed past the
    /// limit of the way out.
    Paused(DateTime<Utc>),
}

/// The end of a pause of `seconds` from now.
fn ends(seconds: u64) -> DateTime<Utc> {
    let now = Utc::now();
    i64::try_from(seconds)
        .ok()
        .and_then(TimeDelta::try_seconds)
        .and_then(|wait| now.checked_add_signed(wait))
        .unwrap_or(now)
}

/// The words of a pause of the ratings reads: `Ratings reads paused until 14:20 UTC`, the minute
/// it is over by, with the date when that is another day than `now`'s.
fn paused_until(until: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = until.timestamp() + i64::from(until.timestamp_subsec_nanos() > 0);
    let minute = (secs + 59) / 60 * 60;
    let over = DateTime::from_timestamp(minute, 0).unwrap_or(until);
    let at = if over.date_naive() == now.date_naive() {
        over.format("%H:%M")
    } else {
        over.format("%Y-%m-%d %H:%M")
    };
    format!("Ratings reads paused until {at} UTC")
}

/// A failed read in short (`docs/copy.md`, rule 5), and whether the site answered it. No answer:
/// no connection, none in time, a gateway's 502 to 504 (the way out counts them the same), or a
/// call the way out refused before it went.
fn failure(error: &EngineError) -> (&'static str, bool) {
    let answered = match error {
        EngineError::Outbound(OutboundError::Status { status, .. }) => {
            !matches!(*status, 502..=504)
        }
        EngineError::Outbound(e) => {
            matches!(e, OutboundError::Decode(_) | OutboundError::TooLarge { .. })
        }
        EngineError::Decode { .. } => true,
        EngineError::RateLimited { .. }
        | EngineError::Login { .. }
        | EngineError::NotSent { .. } => false,
    };
    let reason = match error {
        // An answer the site sent with an error in it, or one that is no rating.
        EngineError::Decode { .. } => "Provider error",
        e => short_reason(&e.to_string()).unwrap_or("Not read"),
    };
    (reason, answered)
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
    let read = tokio::time::timeout(Duration::from_secs(4), site.ratings(kind, tmdb)).await;
    let (reason, answered) = match read {
        Ok(Ok(readings)) => {
            store::record_ratings(pool, site.id(), kind.as_str(), tmdb, fence, &readings).await?;
            return Ok(if readings.is_empty() {
                Outcome::NoScores
            } else {
                Outcome::Scored
            });
        }
        Ok(Err(EngineError::RateLimited { seconds })) => {
            store::block_rating_site(pool, site.id(), i64::from(seconds)).await?;
            return Ok(Outcome::Paused(ends(u64::from(seconds))));
        }
        // The ratings reads' own pause: the site's other reads go on.
        Ok(Err(EngineError::Outbound(OutboundError::CircuitOpen { seconds, .. }))) => {
            return Ok(Outcome::Paused(ends(seconds)));
        }
        Ok(Err(e)) => {
            let (reason, answered) = failure(&e);
            tracing::info!(site = site.id(), kind = kind.as_str(), tmdb, error = %e, "a title's publisher ratings were not read");
            (reason, answered)
        }
        Err(_) => ("No answer in time", false),
    };
    store::record_rating_failure(
        pool,
        site.id(),
        kind.as_str(),
        tmdb,
        fence,
        reason,
        answered,
    )
    .await?;
    Ok(Outcome::Failed { reason, answered })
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

/// The reasons of a batch's failed reads, each once, in the order they came.
fn reasons(all: &[&'static str]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for reason in all {
        if !seen.contains(reason) {
            seen.push(reason);
        }
    }
    seen.join(", ")
}

/// The titles that wait for their next read after a failed one, whichever batch failed them, and
/// the words for them: `4 waiting for the next read (Service error, No connection)`, each reason
/// kept on them once, the most common first.
async fn waiting(pool: &PgPool, site: &dyn RequestSite) -> Result<(i64, String), sqlx::Error> {
    let by_reason = store::waiting_ratings(pool, site.id()).await?;
    let total: i64 = by_reason.iter().map(|(_, n)| n).sum();
    let mut words = format!("{total} waiting for the next read");
    if total > 0 {
        let reasons: Vec<&str> = by_reason.iter().map(|(r, _)| r.as_str()).collect();
        words.push_str(&format!(" ({})", reasons.join(", ")));
    }
    Ok((total, words))
}

/// A scheduled batch uses one request at a time and caps the attempted titles even if a job
/// is manually retriggered. A pause of the ratings reads ends the batch without claiming later
/// titles. Its line says how many titles of the batch have scores and have none, how many titles
/// wait for their next read after a failed one, and why, and until when the ratings reads are
/// paused.
pub async fn warm(pool: &PgPool, site: &dyn RequestSite) -> AppResult<String> {
    if !site.supports_ratings() {
        return Ok("Publisher ratings unavailable".into());
    }
    if !store::claim_rating_batch(pool, site.id(), BATCH_INTERVAL.as_secs() as i32).await? {
        return Ok("Waiting for the next ratings window".into());
    }
    let due = store::due_ratings(pool, site.id(), BATCH_SIZE).await?;
    if due.is_empty() {
        let (total, words) = waiting(pool, site).await?;
        return Ok(if total > 0 {
            words
        } else {
            "Publisher ratings up to date".into()
        });
    }
    let (mut scored, mut empty, mut answered) = (0, 0, false);
    let (mut failed, mut unanswered_in_a_row) = (Vec::new(), 0);
    let mut paused = None;
    for (i, (kind, tmdb)) in due.iter().enumerate() {
        let Some(kind) = TitleKind::parse(kind) else {
            continue;
        };
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        match fetch(pool, site, kind, *tmdb).await? {
            Outcome::Scored => {
                (scored, answered, unanswered_in_a_row) = (scored + 1, true, 0);
            }
            Outcome::NoScores => {
                (empty, answered, unanswered_in_a_row) = (empty + 1, true, 0);
            }
            Outcome::Failed {
                reason,
                answered: true,
            } => {
                failed.push(reason);
                (answered, unanswered_in_a_row) = (true, 0);
            }
            Outcome::Failed { reason, .. } => {
                failed.push(reason);
                unanswered_in_a_row += 1;
                if unanswered_in_a_row >= UNANSWERED_IN_A_ROW {
                    break;
                }
            }
            Outcome::Skipped => {}
            Outcome::Paused(until) => {
                paused = Some(until);
                break;
            }
        }
    }
    let outage = !answered && !failed.is_empty();
    let mut line = if outage {
        format!("Publisher ratings not read: {}", reasons(&failed))
    } else {
        let (_, waits) = waiting(pool, site).await?;
        format!("{scored} with scores · {empty} without scores · {waits}")
    };
    if let Some(until) = paused {
        line.push_str(&format!(" · {}", paused_until(until, Utc::now())));
    }
    if outage {
        Err(AppError::Upstream(line))
    } else {
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_read_says_why_and_whether_the_site_answered() {
        let status = EngineError::Outbound(OutboundError::Status {
            host: "seerr".into(),
            path: "/api/v1/movie/7/ratingscombined".into(),
            status: 500,
        });
        assert_eq!(failure(&status), ("Service error", true));
        // N3 of the re-review of #178: a gateway's 502 to 504 is a proxy's answer for a site it
        // could not reach, as the way out counts it.
        for status in [502, 503, 504] {
            let gateway = EngineError::Outbound(OutboundError::Status {
                host: "seerr".into(),
                path: "/api/v1/movie/7/ratingscombined".into(),
                status,
            });
            assert_eq!(failure(&gateway), ("Service error", false), "{status}");
        }
        let envelope = EngineError::Decode {
            engine: "seerr".into(),
            what: "ratings",
            message: "the provider reported an error".into(),
        };
        assert_eq!(failure(&envelope), ("Provider error", true));
        let down = EngineError::Outbound(OutboundError::Transport {
            host: "seerr".into(),
            message: singularr_sdk::error::UNREACHABLE.into(),
        });
        assert_eq!(failure(&down), ("No connection", false));
        let slow = EngineError::Outbound(OutboundError::Transport {
            host: "seerr".into(),
            message: singularr_sdk::error::TIMED_OUT.into(),
        });
        assert_eq!(failure(&slow), ("No answer in time", false));
        assert_eq!(
            reasons(&["Service error", "No answer in time", "Service error"]),
            "Service error, No answer in time"
        );
    }

    /// A pause of the ratings reads names the minute it is over by, and its date when that is
    /// another day.
    #[test]
    fn a_pause_of_the_ratings_reads_says_when_it_is_over() {
        let at = |text: &str| DateTime::parse_from_rfc3339(text).unwrap().to_utc();
        let now = at("2026-12-15T14:10:00Z");
        assert_eq!(
            paused_until(at("2026-12-15T14:20:00Z"), now),
            "Ratings reads paused until 14:20 UTC"
        );
        assert_eq!(
            paused_until(at("2026-12-15T14:19:01Z"), now),
            "Ratings reads paused until 14:20 UTC"
        );
        assert_eq!(
            paused_until(at("2026-12-16T09:00:30Z"), now),
            "Ratings reads paused until 2026-12-16 09:01 UTC"
        );
        let soon = ends(60) - Utc::now();
        assert!((59..=60).contains(&soon.num_seconds()), "{soon:?}");
    }
}
