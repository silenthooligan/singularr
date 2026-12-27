//! Library scope only. Title evidence and placement receipts belong to their own views.
use super::{routes::ApiQuery, state::AppState};
use crate::{
    acquire::readiness::{Context, LibraryReadinessReport},
    catalog::defined,
    core::{
        auth::Caller,
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
};
use axum::{
    Extension, Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use utoipa::IntoParams;

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct Query {
    /// Select one definition, including a missing or retired one.
    library: Option<String>,
    /// Compare the revision a client last saw. Requires a definition ID.
    revision: Option<i64>,
}

/// Current library identity and readiness for this caller. Reading this report
/// neither contacts a service nor authorizes a command. Each step stands alone.
#[utoipa::path(get,path="/api/v1/libraries/readiness",tag="catalog",params(Query),
    responses((status=200,body=LibraryReadinessReport),(status=400,body=ProblemDoc),
              (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
pub(super) async fn library_readiness(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<Query>,
) -> AppResult<Response> {
    if q.revision.is_some_and(|r| r <= 0 || q.library.is_none())
        || q.library
            .as_deref()
            .is_some_and(|id| id.is_empty() || id.len() > 160 || id.chars().any(char::is_control))
    {
        return Err(AppError::bad_request(
            "Choose a library and a positive revision.",
        ));
    }
    let inventory = defined::inventory(&s.pool).await?;
    let policy = s.policy.current();
    let ctx = Context {
        config: &s.config,
        engines: &s.engines,
        caller: &caller,
        policy: &policy.policy,
    };
    let report = ctx.report(&inventory, q.library.as_deref(), q.revision);
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(report)).into_response())
}
