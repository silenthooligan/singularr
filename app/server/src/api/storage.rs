//! The owner workspace's read-only storage preflight for Native and Connected installations.
use super::routes::ApiQuery;
use super::state::AppState;
use crate::core::error::{AppError, AppResult};
use crate::core::schema::ProblemDoc;
use crate::core::storage::{
    self, MappingAssessment, StorageObservation, StoragePurpose, StorageReport, StorageRow,
    StorageStatus,
};
use axum::{
    Json, Router,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use utoipa::{IntoParams, OpenApi};

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[into_params(parameter_in=Query,rename_all="camelCase")]
struct PreflightQuery {
    /// Optional size of the proposed import, in bytes. Applied to library destinations.
    #[param(minimum = 1)]
    required_bytes: Option<u64>,
}

/// Inspect assigned folders without writing files or scheduling an import. Each result is
/// evidence from one process. Identical path names cannot establish that files are shared.
#[utoipa::path(get, path="/api/v1/storage/preflight",tag="system",params(PreflightQuery),
    responses((status=200,body=StorageReport),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn preflight(
    State(state): State<AppState>,
    axum::Extension(caller): axum::Extension<crate::core::auth::Caller>,
    ApiQuery(query): ApiQuery<PreflightQuery>,
) -> AppResult<Response> {
    if query.required_bytes == Some(0) {
        return Err(AppError::bad_request(
            "Use a positive import size in bytes.",
        ));
    }
    let path = state
        .settings
        .text("general.managementPath")
        .unwrap_or_else(|| state.config.management_path.to_owned());
    let folders: Vec<(String, Vec<String>)> =
        crate::catalog::folders::active(&state.pool, &crate::catalog::folders::FOLDER_KINDS)
            .await?
            .into_iter()
            .map(|l| (l.name, l.folders))
            .collect();
    let at = chrono::Utc::now();
    let (workspace, connected) = tokio::join!(
        storage::local_observations(&state.config, path == "native", &folders),
        crate::engines::storage::observations(&state.engines, &state.config.downloads, || async {
            matches!(
                tokio::time::timeout(std::time::Duration::from_secs(2), state.plex_is_current())
                    .await,
                Ok(Ok(true))
            )
        })
    );
    if matches!(caller, crate::core::auth::Caller::Owner { .. }) {
        state.engines.preflight.record(at, &workspace, &connected);
    }
    let report = storage::assess(path, query.required_bytes, workspace, connected);
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(report)).into_response())
}

pub fn router() -> Router<AppState> {
    Router::new().route("/storage/preflight", get(preflight))
}

#[derive(OpenApi)]
#[openapi(
    paths(preflight),
    components(schemas(
        StorageReport,
        StorageRow,
        StorageObservation,
        StoragePurpose,
        StorageStatus,
        MappingAssessment
    ))
)]
struct StorageApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    StorageApi::openapi()
}
