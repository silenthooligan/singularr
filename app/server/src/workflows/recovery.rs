//! - **The searches again** ([`pass`], [`spawn`]): each failure recorded starts one automatic
//!   search of its scope, by the failed download ([`FAILED_DOWNLOAD`]) through
//!   `workflows::automatic::for_failure`, while the scope is wanted. A scope whose failures started
//!   `acquire::failed::SEARCHES_PER_DAY` searches in the last day waits instead
//!   (`acquire::failed::SEARCH_CAPPED`): a press still searches it. They run where the jobs run.
//!
//! Reconcile a failed download before repeating its original search.
use super::Runtime;
use super::automatic::{self as native_auto, FailureSearch};
use crate::acquire::failed::{self, Failure, SEARCH_CAPPED, SEARCHES_PER_DAY};
use crate::catalog::defined;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use futures::FutureExt;
use sqlx::postgres::PgListener;
use std::time::Duration;
use tokio::task::JoinHandle;

/// Who starts a failure's search: the failed download, as the journal keeps it
/// (`user:failed-download`).
pub const FAILED_DOWNLOAD: &str = "failed-download";
/// How often the searches again run when nothing wakes them.
const EVERY: Duration = Duration::from_secs(30);
/// The failures one pass takes.
const PER_PASS: i64 = 10;

/// What one pass did with the failures whose search was due.
#[derive(Debug, Default)]
pub struct Passed {
    pub started: usize,
    pub waiting: usize,
    pub skipped: usize,
}

fn searcher() -> Caller {
    Caller::Owner {
        email: FAILED_DOWNLOAD.to_string(),
    }
}

/// What came of one due failure: its search started, waiting on the day's searches, or skipped
/// with why.
enum Next {
    Queued,
    Started,
    Waiting,
    Interrupted(String),
    Skipped(String),
}

async fn next(s: &impl Runtime, f: &Failure) -> AppResult<Next> {
    if failed::searches_today(s.pool(), &f.open_key).await? >= SEARCHES_PER_DAY {
        return Ok(Next::Waiting);
    }
    let library = {
        let mut conn = s.pool().acquire().await?;
        defined::read(&mut conn, &f.library_id).await?
    };
    let Some(library) = library else {
        return Ok(Next::Skipped("The library no longer exists".to_string()));
    };
    let scope = match (f.kind.as_str(), f.season, f.episodes.as_slice()) {
        ("movie", _, _) => None,
        ("show", Some(season), numbers @ [_, ..]) => Some((season, numbers)),
        _ => return Ok(Next::Skipped("Not a movie or an episode".to_string())),
    };
    let caller = searcher();
    let retry = failed::retry_of(s.pool(), f, &caller.actor()).await?;
    let searched = native_auto::for_failure(
        s,
        &caller,
        library,
        f.tmdb_id,
        f.edition.clone(),
        scope,
        retry,
    )
    .await?;
    Ok(match searched {
        FailureSearch::Queued => Next::Queued,
        FailureSearch::Searched => Next::Started,
        FailureSearch::Interrupted(why) => Next::Interrupted(why),
        FailureSearch::Skipped(why) => Next::Skipped(why),
    })
}

/// One pass over the failures whose search is due, oldest first, one search at a time: each
/// starts its search, waits on its scope's searches of the day, or is skipped with why. Each
/// failure once.
pub async fn pass(s: &impl Runtime) -> AppResult<Passed> {
    let mut out = Passed::default();
    for f in failed::due(s.pool(), PER_PASS).await? {
        // An earlier search may have taken time. Recheck each candidate
        // here and again in the transaction that queues a replacement.
        let Some(f) = failed::due_now(s.pool(), f.id).await? else {
            continue;
        };
        // Errors propagated from next are from preflight. Once a search
        // begins its outcome is handled by the run, including uncertain sends.
        let outcome = match next(s, &f).await {
            Err(AppError::Db(e)) => {
                tracing::warn!(failure = f.id, error = %e, "failed to prepare a replacement search");
                Ok(Next::Interrupted("Database unavailable".to_string()))
            }
            Err(AppError::Upstream(_)) => Ok(Next::Interrupted("Metadata unavailable".to_string())),
            other => other,
        };
        let (search, reason) = match outcome {
            Ok(Next::Interrupted(why)) => {
                if let Some(waiting) = failed::interrupted(s.pool(), f.id, &why).await? {
                    if waiting {
                        out.waiting += 1;
                    } else {
                        out.skipped += 1;
                    }
                }
                continue;
            }
            Ok(Next::Queued) => {
                out.started += 1;
                continue;
            }
            Ok(Next::Started) => ("started", None),
            Ok(Next::Waiting) => ("waiting", Some(SEARCH_CAPPED.to_string())),
            Ok(Next::Skipped(why)) => ("skipped", Some(why)),
            Err(e) => {
                tracing::warn!(failure = f.id, error = %e, "a failed download's search did not run");
                ("skipped", Some(super::reason(e)))
            }
        };
        if failed::settle_search(s.pool(), f.id, search, reason.as_deref()).await? {
            match search {
                "started" => out.started += 1,
                "waiting" => out.waiting += 1,
                _ => out.skipped += 1,
            }
        }
    }
    Ok(out)
}

/// The searches again: a pass every [`EVERY`], and at once when a failure is recorded
/// (`NOTIFY failed_downloads`). Stop it by aborting the handle.
pub fn spawn(s: impl Runtime) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut listener = listen(&s).await;
        loop {
            match pass(&s).await {
                Ok(p) if p.started + p.waiting + p.skipped > 0 => {
                    tracing::info!(
                        started = p.started,
                        waiting = p.waiting,
                        skipped = p.skipped,
                        "the failed downloads' searches ran"
                    );
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "the failed downloads' searches did not run"),
            }
            match listener.as_mut() {
                Some(l) => match tokio::time::timeout(EVERY, l.recv()).await {
                    Ok(Ok(_)) => {
                        // The next pass answers every wake-up so far.
                        if let Err(e) = drain(l).await {
                            tracing::warn!(error = %e, "the failed downloads' listener broke off");
                            listener = None;
                        }
                    }
                    Err(_) => {}
                    Ok(Err(e)) => {
                        tracing::warn!(error = %e, "the failed downloads' listener broke off");
                        listener = None;
                    }
                },
                None => {
                    tokio::time::sleep(EVERY).await;
                    listener = listen(&s).await;
                }
            }
        }
    })
}

/// The wake-ups already come, taken off without waiting.
async fn drain(l: &mut PgListener) -> Result<(), sqlx::Error> {
    while let Some(n) = l.try_recv().now_or_never() {
        if n?.is_none() {
            break;
        }
    }
    Ok(())
}

async fn listen(s: &impl Runtime) -> Option<PgListener> {
    let mut l = PgListener::connect_with(s.pool()).await.ok()?;
    l.listen(failed::CHANNEL).await.ok()?;
    Some(l)
}
