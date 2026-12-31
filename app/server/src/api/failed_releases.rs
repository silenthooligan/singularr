//! `GET /api/v1/titles/{id}/failed-releases`: a title's releases whose download failed in its
//! client, by scope; `POST /api/v1/titles/{id}/failed-releases/{failure}/allow`: Allow again. And
//! the searches again those failures start (GitHub #12).
//!
//! - **The list** reads every failure of the title in each library, newest first: the release, the
//!   client and its word, the reason its searches give, the search it started, and Allow again
//!   once it was allowed. A read in `acquire`.
//! - **Allow again** lifts the refusal (`acquire::failed::allow`): the owner, or a key with the
//!   grab's grant of the failure's client. A failure allowed already is answered as it stands.
//! - The background worker is in `workflows::recovery`.

use super::routes::{ApiPath, ApiQuery};
use super::state::AppState;
use crate::acquire::failed::{self, Failure};
use crate::acquire::grabs::GRAB;
use crate::catalog::model::TitleKind;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, Need};
use crate::core::schema::ProblemDoc;
pub use crate::workflows::recovery::{FAILED_DOWNLOAD, Passed, pass, spawn};
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};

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
    /// The episodes, when it was a release of several.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    episodes: Vec<i32>,
    /// A movie's edition, as the grab asked it.
    edition: Option<String>,
    release: String,
    indexer: String,
    /// The download client, by integration id and by name.
    client: String,
    client_name: String,
    /// The client where the release failed, or what its import found in it. Display the time from `failedAt` using the workspace clock.
    reason: String,
    /// The client's own word for the download's state, how long it went without progress, or what
    /// its import found in it.
    message: Option<String>,
    /// Given up on without progress, not failed in its client.
    stuck: bool,
    /// Refused by its import for what it holds: no failure of its client.
    refused: bool,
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
            episodes: if f.episodes.len() > 1 {
                f.episodes
            } else {
                Vec::new()
            },
            edition: f.edition,
            release: f.release,
            indexer: f.indexer,
            client: f.client,
            client_name: f.client_name,
            message: f.message,
            stuck: f.stuck_hours.is_some(),
            refused: f.refused,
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
