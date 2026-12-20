//! `GET /api/v1/titles/{id}/failed-releases`: a title's releases whose download failed in its
//! client, by scope; `POST /api/v1/titles/{id}/failed-releases/{failure}/allow`: Allow again. And
//! the searches again those failures start (GitHub #12).
//!
//! - **The list** reads every failure of the title in each library, newest first: the release, the
//!   client and its word, the reason its searches give, the search it started, and Allow again
//!   once it was allowed. A read in `acquire`.
//! - **Allow again** lifts the refusal (`acquire::failed::allow`): the owner, or a key with the
//!   grab's grant of the failure's client. A failure allowed already is answered as it stands.
//! - **The searches again** ([`pass`], [`spawn`]): each failure recorded starts one automatic
//!   search of its scope, by the failed download ([`FAILED_DOWNLOAD`]) through
//!   `native_auto::for_failure`, while the scope is wanted. A scope whose failures started
//!   `acquire::failed::SEARCHES_PER_DAY` searches in the last day waits instead
//!   (`acquire::failed::SEARCH_CAPPED`): a press still searches it. They run where the jobs run.

use super::native_auto::{self, FailureSearch};
use super::routes::{ApiPath, ApiQuery};
use super::state::AppState;
use crate::acquire::failed::{self, Failure, SEARCH_CAPPED, SEARCHES_PER_DAY};
use crate::acquire::grabs::GRAB;
use crate::catalog::defined;
use crate::catalog::model::TitleKind;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, Need};
use crate::core::schema::ProblemDoc;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgListener;
use std::time::Duration;
use tokio::task::JoinHandle;
use utoipa::{IntoParams, OpenApi, ToSchema};

/// Who starts a failure's search: the failed download, as the journal keeps it
/// (`user:failed-download`).
pub const FAILED_DOWNLOAD: &str = "failed-download";
/// How often the searches again run when nothing wakes them.
const EVERY: Duration = Duration::from_secs(30);
/// The failures one pass takes.
const PER_PASS: i64 = 10;

/// One release that failed for a title's scope.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FailedRelease {
    id: i64,
    /// The grab whose download failed.
    act: i64,
    /// The Native library, by its id.
    library: String,
    /// A show's season and episode; absent for a movie.
    season: Option<i32>,
    episode: Option<i32>,
    /// A movie's edition, as the grab asked it.
    edition: Option<String>,
    release: String,
    indexer: String,
    /// The download client, by integration id and by name.
    client: String,
    client_name: String,
    /// The client where the release failed. Display the time from `failedAt` using the workspace clock.
    reason: String,
    /// The client's own word for the download's state.
    message: Option<String>,
    failed_at: DateTime<Utc>,
    /// The search the failure starts: `due`, `started`, `waiting` (a press still searches) or
    /// `skipped`, with why.
    search: String,
    search_reason: Option<String>,
    searched_at: Option<DateTime<Utc>>,
    /// Allow again: the refusal lifted, when and by whom.
    allowed_at: Option<DateTime<Utc>>,
    allowed_by: Option<String>,
}

impl FailedRelease {
    fn of(f: Failure) -> FailedRelease {
        FailedRelease {
            reason: f.reason(),
            id: f.id,
            act: f.act_id,
            library: f.library_id,
            season: f.season,
            episode: f.episodes.first().copied().filter(|_| f.kind == "show"),
            edition: f.edition,
            release: f.release,
            indexer: f.indexer,
            client: f.client,
            client_name: f.client_name,
            message: f.message,
            failed_at: f.failed_at,
            search: f.search,
            search_reason: f.search_reason,
            searched_at: f.searched_at,
            allowed_at: f.allowed_at,
            allowed_by: f.allowed_by,
        }
    }
}

/// A title's failed releases.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FailedReleases {
    /// `movie-603` or `show-1396`.
    title: String,
    /// Newest first.
    failures: Vec<FailedRelease>,
    /// An older entry exists. Pass the last failure's id as before.
    has_more: bool,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
pub(super) struct HistoryPage {
    /// Return entries older than this failure id, excluding the id itself.
    before: Option<i64>,
}

fn title_of(id: &str) -> AppResult<(TitleKind, i64)> {
    let pick = || AppError::bad_request("Choose a movie or show by its TMDB ID.");
    let (k, n) = id.split_once('-').ok_or_else(pick)?;
    let kind = match k {
        "movie" => TitleKind::Movie,
        "show" => TitleKind::Show,
        _ => return Err(pick()),
    };
    let tmdb = n
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::bad_request("Invalid TMDB ID."))?;
    Ok((kind, tmdb))
}

/// A title's releases that failed in their download client, newest first: each refused for its
/// scope until it is allowed again.
#[utoipa::path(get, path = "/api/v1/titles/{id}/failed-releases", tag = "acquire",
    params(("id" = String, Path, description = "`movie-603` or `show-1396`"), HistoryPage),
    responses((status = 200, body = FailedReleases), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
async fn failed_releases(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(page): ApiQuery<HistoryPage>,
) -> AppResult<Json<FailedReleases>> {
    let (kind, tmdb) = title_of(&id)?;
    if page.before.is_some_and(|id| id <= 0) {
        return Err(AppError::bad_request("Choose a positive failure ID."));
    }
    let (rows, has_more) = failed::of_title(&s.pool, kind.as_str(), tmdb, page.before).await?;
    let failures = rows.into_iter().map(FailedRelease::of).collect();
    Ok(Json(FailedReleases {
        title: format!("{}-{tmdb}", kind.as_str()),
        failures,
        has_more,
    }))
}

/// Allow again: the release is no longer refused for its scope. The record stays, so the same
/// download is never recorded again. With the grab's grant of the failure's client.
#[utoipa::path(post, path = "/api/v1/titles/{id}/failed-releases/{failure}/allow", tag = "acquire",
    params(("id" = String, Path, description = "`movie-603` or `show-1396`"),
        ("failure" = i64, Path, description = "The failure's id")),
    responses((status = 200, body = FailedRelease), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, description = "`singularr.forbidden`: a key whose grants leave the client's `grab` out", body = ProblemDoc),
        (status = 404, description = "No such failure of this title", body = ProblemDoc)))]
async fn allow(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath((id, failure)): ApiPath<(String, i64)>,
) -> AppResult<Json<FailedRelease>> {
    let (kind, tmdb) = title_of(&id)?;
    let f = failed::one(&s.pool, failure)
        .await?
        .filter(|f| f.kind == kind.as_str() && f.tmdb_id == tmdb)
        .ok_or_else(|| AppError::not_found("This title has no such failed release."))?;
    caller.may(Need::act(Area::Acquire, &f.client, GRAB))?;
    let allowed = failed::allow(&s.pool, &s.journal, f.id, &caller.actor())
        .await?
        .ok_or_else(|| AppError::not_found("This title has no such failed release."))?;
    Ok(Json(FailedRelease::of(allowed)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/titles/{id}/failed-releases", get(failed_releases))
        .route("/titles/{id}/failed-releases/{failure}/allow", post(allow))
}

#[derive(OpenApi)]
#[openapi(
    paths(failed_releases, allow),
    components(schemas(FailedReleases, FailedRelease))
)]
struct FailedReleasesDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
    FailedReleasesDoc::openapi()
}

// The searches again ---------------------------------------------------------------------------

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

async fn next(s: &AppState, f: &Failure) -> AppResult<Next> {
    if failed::searches_today(&s.pool, &f.open_key).await? >= SEARCHES_PER_DAY {
        return Ok(Next::Waiting);
    }
    let library = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &f.library_id).await?
    };
    let Some(library) = library else {
        return Ok(Next::Skipped("The library no longer exists".to_string()));
    };
    let episode = match (f.kind.as_str(), f.season, f.episodes.as_slice()) {
        ("movie", _, _) => None,
        ("show", Some(season), [number]) => Some((season, *number)),
        _ => return Ok(Next::Skipped("Not a movie or one episode".to_string())),
    };
    let caller = searcher();
    let retry = failed::retry_of(&s.pool, f, &caller.actor()).await?;
    let searched = native_auto::for_failure(
        s,
        &caller,
        library,
        f.tmdb_id,
        f.edition.clone(),
        episode,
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
pub async fn pass(s: &AppState) -> AppResult<Passed> {
    let mut out = Passed::default();
    for f in failed::due(&s.pool, PER_PASS).await? {
        // An earlier search may have taken time. Recheck each candidate
        // here and again in the transaction that queues a replacement.
        let Some(f) = failed::due_now(&s.pool, f.id).await? else {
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
                if let Some(waiting) = failed::interrupted(&s.pool, f.id, &why).await? {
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
                let p = e.problem();
                ("skipped", Some(p.detail.unwrap_or(p.title)))
            }
        };
        if failed::settle_search(&s.pool, f.id, search, reason.as_deref()).await? {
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
pub fn spawn(s: AppState) -> JoinHandle<()> {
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

async fn listen(s: &AppState) -> Option<PgListener> {
    let mut l = PgListener::connect_with(&s.pool).await.ok()?;
    l.listen(failed::CHANNEL).await.ok()?;
    Some(l)
}
