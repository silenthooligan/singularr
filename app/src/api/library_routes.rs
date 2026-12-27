//! Route rehearsal for one current library revision.
use super::{
    config::conflict_of,
    routes::{ApiPath, ApiQuery},
    state::AppState,
};
use crate::{
    core::{
        auth::Caller,
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
    workflows::routes::{self, Checked, Request, RouteEvidence},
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
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[into_params(parameter_in=Query,rename_all="camelCase")]
pub(super) struct RouteQuery {
    revision: i64,
    /// Inspect a delivery in this library. Owner only.
    import_id: Option<i64>,
    /// Include cached observations for optional external processors.
    processing: Option<bool>,
    /// File size. For a new title folder, allow the importer an additional 1 GiB.
    required_bytes: Option<u64>,
}

/// Rehearse one library's Native routes from recorded evidence. Requires library,
/// settings and acquire read access. Processing also needs processing read access.
/// No check starts a download, scans a folder or probes a service.
#[utoipa::path(get,path="/api/v1/libraries/{id}/routes",tag="catalog",
    params(("id"=String,Path),RouteQuery),
    responses((status=200,body=RouteEvidence),(status=400,body=ProblemDoc),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),
    (status=404,body=ProblemDoc),(status=409,body=ProblemDoc)))]
pub(super) async fn library_routes(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<RouteQuery>,
) -> AppResult<Response> {
    if q.required_bytes == Some(0) {
        return Err(AppError::bad_request("Choose a positive file size."));
    }
    if q.revision <= 0 || q.import_id.is_some_and(|i| i <= 0) {
        return Err(AppError::bad_request(
            "Choose a positive revision and delivery ID.",
        ));
    }
    let request = Request {
        id,
        revision: q.revision,
        required_bytes: q.required_bytes,
        import: q.import_id,
        processing: q.processing.unwrap_or(false),
    };
    Ok(match routes::check(&s, &caller, request).await? {
        Checked::Report(report) => {
            ([(header::CACHE_CONTROL, "private, no-store")], Json(report)).into_response()
        }
        Checked::Changed => conflict_of(
            "Evidence changed",
            "Reopen the library or delivery and check again.",
        ),
    })
}
