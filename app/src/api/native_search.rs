//! Interactive Native search. The application operation is shared with scheduled work.
use super::{
    config::conflict_of,
    routes::{ApiPath, ApiQuery},
    state::AppState,
};
use crate::acquire::eligibility::Block;
use crate::core::error::{AppError, AppResult};
use crate::core::schema::ProblemDoc;
pub(super) use crate::workflows::search::title_tags;
use crate::workflows::search::{Discovery, NativeSearch, Search, interactive};
use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use utoipa::IntoParams;

/// Keep the same HTTP contract for interactive search, automatic search and grab.
pub(super) fn ineligible(block: Block) -> AppResult<Response> {
    match block {
        Block::Changed => Ok(conflict_of(
            "Library changed",
            "Reopen the title to use the current library revision.",
        )),
        Block::NotNative | Block::WrongKind => Err(AppError::bad_request(
            "Choose a Native library for this media type.",
        )),
        Block::ProfileUnavailable => Ok(conflict_of(
            "Quality profile unavailable",
            "Select an available quality profile in the library settings.",
        )),
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct SearchQuery {
    /// Collected releases by default. Select direct or prowlarr to spend upstream queries.
    source: Option<String>,
    library: String,
    revision: i64,
    season: Option<i32>,
    episode: Option<i32>,
    edition: Option<String>,
}

#[utoipa::path(get,path="/api/v1/titles/{id}/native-releases",tag="acquire",params(("id"=String,Path,description="movie or show and TMDB ID"),SearchQuery),
responses((status=200,body=NativeSearch),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn releases(
    State(s): State<AppState>,
    axum::Extension(caller): axum::Extension<crate::core::auth::Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<SearchQuery>,
) -> AppResult<Response> {
    let search = Search {
        title: id,
        library: q.library,
        revision: q.revision,
        source: q.source,
        season: q.season,
        episode: q.episode,
        edition: q.edition,
    };
    match interactive(&s, &caller, search).await? {
        Discovery::Found(result) => {
            Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(result)).into_response())
        }
        Discovery::Ineligible(block) => ineligible(block),
        Discovery::Busy => Ok(conflict_of(
            "Search busy",
            "Other Native searches are in progress. Try again shortly.",
        )),
        Discovery::Changed => Ok(conflict_of(
            "Search settings changed",
            "Reopen the title and search with the current settings.",
        )),
        Discovery::Disabled => Ok(conflict_of(
            "Not asked",
            &format!("{}.", super::processing::SYNC_OFF),
        )),
    }
}
