//! HTTP entry points for starting and following an automatic Native search.
use super::native_search::ineligible;
use super::processing::titled;
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::AppResult;
use crate::core::schema::ProblemDoc;
pub use crate::workflows::automatic::Running;
use crate::workflows::automatic::{NativeAutoRun, SEARCH_BUSY, Start, follow, start};
use crate::workflows::search::Search;
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use utoipa::ToSchema;

/// An automatic search of a Native title: the library, and a movie, one episode or a season.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct NativeAutoRequest {
    /// The Native library, and the revision the page knows.
    library: String,
    revision: i64,
    /// A show's season: alone, its wanted episodes (aired, nothing of them held by the library);
    /// with `episode`, that one episode.
    season: Option<i32>,
    episode: Option<i32>,
    /// A movie's edition.
    edition: Option<String>,
    /// Where the offers come from, as in the interactive list: `collected` (the default), or
    /// `direct`, `prowlarr` or `jackett`, which spend upstream queries.
    source: Option<String>,
}

/// A press refused while its caller's presses have ten runs going on: 429.
fn busy() -> Response {
    let mut res = titled(
        StatusCode::TOO_MANY_REQUESTS,
        "singularr.busy",
        SEARCH_BUSY,
        "10 automatic searches started by this caller are running. Try again once one ends.",
    )
    .into_response();
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    res
}
/// Search a Native movie, one episode, or a season's wanted episodes, and send what the decision
/// takes. Answered at once with the run, which goes on: `GET
/// /api/v1/titles/{id}/native-search/{run}` reads it as it goes. The search is the interactive
/// list's (`source` as there, `collected` by default; a manager's indexers set for automatic
/// search); an episode not aired yet, and a scope a grab holds (open, or its download in its
/// client), are not searched; the decision is made with the library, its quality profile and its
/// files as they are once the search ends; the release taken goes through the grab's checks and
/// its act. A movie or an episode waits for the client's answer as a grab does (30 s at most); the
/// episodes of a season do not wait. One run per caller, source and scope at a time: the same
/// caller's second press joins it. A caller's presses have 10 runs going on at most.
#[utoipa::path(post, path = "/api/v1/titles/{id}/native-search", tag = "acquire",
    params(("id" = String, Path, description = "`movie-603` or `show-1396`")),
    request_body = NativeAutoRequest,
    responses((status = 202, description = "The run, begun or joined (`joined`); `Location` names it", body = NativeAutoRun),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, description = "`singularr.forbidden`: a key not granted the `grab` of any download client; `singularr.not_allowed`: the `grab` of every download client so granted is read-only", body = ProblemDoc),
        (status = 404, description = "The library does not exist", body = ProblemDoc),
        (status = 409, description = "`singularr.conflict`: the sync is off, the library changed, its quality profile is unavailable, or no download client adds releases", body = ProblemDoc),
        (status = 429, description = "`singularr.busy`: the caller's presses have 10 runs going on; `Retry-After` says when to press again", body = ProblemDoc),
        (status = 502, body = ProblemDoc)))]
pub(super) async fn native_search(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<NativeAutoRequest>,
) -> AppResult<Response> {
    let search = Search {
        title: id,
        library: body.library,
        revision: body.revision,
        source: body.source,
        season: body.season,
        episode: body.episode,
        edition: body.edition,
    };
    let view = match start(&s, &caller, search).await? {
        Start::Running(view) => view,
        Start::Busy => return Ok(busy()),
        Start::Ineligible(block) => return ineligible(block),
        Start::Refused(reason) => return Ok(reason.into_response()),
    };
    let location = format!("/api/v1/titles/{}/native-search/{}", view.title, view.run);
    Ok((
        StatusCode::ACCEPTED,
        [
            (header::CACHE_CONTROL, "private, no-store".to_string()),
            (header::LOCATION, location),
        ],
        Json(view),
    )
        .into_response())
}

/// A run of the automatic search as it is now: each search's result as soon as it is decided,
/// held or failed, and its state. Only the caller who pressed reads it, under its title, while it
/// runs and 10 min after it ends; after a restart it is gone, and the journal holds every
/// decision.
#[utoipa::path(get, path = "/api/v1/titles/{id}/native-search/{run}", tag = "acquire",
    params(("id" = String, Path, description = "`movie-603` or `show-1396`"),
        ("run" = u64, Path, description = "The run, as the press answered it")),
    responses((status = 200, body = NativeAutoRun),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, description = "No such run of this caller and title: it ended over 10 min ago, or before a restart", body = ProblemDoc)))]
pub(super) async fn native_search_run(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath((id, run)): ApiPath<(String, u64)>,
) -> AppResult<Response> {
    let view = follow(&s, &caller, run, &id)?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)).into_response())
}
