//! Owner-only migration. No route here calls a site, changes a viewer grant,
//! switches a manager or schedules work against an earlier request.
use super::{
    routes::{ApiJson, ApiPath, ApiQuery},
    state::AppState,
};
use crate::{
    core::{
        auth::Caller,
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
    requests::store::transfer::{
        self, ApplySeerr, ImportedRequest, SeerrPreviewInput, TransferError, TransferGuard,
        TransferPreview, TransferReceipt,
    },
};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi};

fn answer<T: Serialize>(result: Result<T, TransferError>) -> AppResult<Response> {
    match result {
        Ok(value) => Ok(([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()),
        Err(TransferError::Invalid(reason)) => Err(AppError::bad_request(reason)),
        Err(TransferError::Conflict(reason)) => {
            Ok(super::config::conflict_of("Check the transfer", reason))
        }
        Err(TransferError::Store(e)) => Err(e.into()),
    }
}

/// Compare a version 1 offline export with the current rules and the last synced Plex site.
/// Returns a revision-bound preview and all decisions requiring explicit review.
#[utoipa::path(post,path="/api/v1/requests/migrations/seerr/preview",tag="requests",request_body=SeerrPreviewInput,
    responses((status=200,body=TransferPreview),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn preview(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(input): ApiJson<SeerrPreviewInput>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(transfer::preview(&s.pool, &input).await)
}

/// Apply the exact preview once, keeping existing work with the previous manager.
/// Repeat the same confirmed request to recover its receipt.
#[utoipa::path(post,path="/api/v1/requests/migrations/seerr/apply",tag="requests",request_body=ApplySeerr,
    responses((status=200,body=TransferReceipt),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn apply(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(input): ApiJson<ApplySeerr>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(transfer::apply(&s.pool, &s.journal, &caller.actor(), input).await)
}

/// Read the saved mapping, provenance and revision used for rollback.
#[utoipa::path(get,path="/api/v1/requests/migrations/seerr/{id}",tag="requests",params(("id"=i64,Path,description="Transfer number")),
    responses((status=200,body=TransferReceipt),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn receipt(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(
        transfer::receipt(&s.pool, id)
            .await
            .and_then(|r| r.ok_or(TransferError::Conflict("Choose an existing transfer."))),
    )
}

#[derive(IntoParams, Deserialize)]
#[into_params(parameter_in=Query)]
struct HistoryPage {
    /// Last Seerr request number already read.
    after: Option<i64>,
}

/// Up to 100 historical records, with the original request and user numbers. These are never resubmitted.
#[utoipa::path(get,path="/api/v1/requests/migrations/seerr/{id}/history",tag="requests",params(("id"=i64,Path,description="Transfer number"),HistoryPage),
    responses((status=200,body=[ImportedRequest]),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn history(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiQuery(page): ApiQuery<HistoryPage>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(transfer::history(&s.pool, id, page.after.unwrap_or(0)).await)
}

/// Release one historical reservation after confirming the prior work finished or was retired.
/// Future decisions use the revised snapshot. This never cancels a job or deletes a file.
#[utoipa::path(post,path="/api/v1/requests/migrations/seerr/{id}/history/{request}/release",tag="requests",request_body=TransferGuard,
    params(("id"=i64,Path,description="Transfer number"),("request"=i64,Path,description="Original request number")),
    responses((status=200,body=TransferReceipt),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn release(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath((id, request)): ApiPath<(i64, i64)>,
    ApiJson(guard): ApiJson<TransferGuard>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(transfer::release(&s.pool, &s.journal, &caller.actor(), id, request, &guard).await)
}

/// Restore the previous policy in a new revision. Conflicts if a later policy edit would be lost.
#[utoipa::path(post,path="/api/v1/requests/migrations/seerr/{id}/rollback",tag="requests",request_body=TransferGuard,
    params(("id"=i64,Path,description="Transfer number")),
    responses((status=200,body=TransferReceipt),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn rollback(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(guard): ApiJson<TransferGuard>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(transfer::close(&s.pool, &s.journal, &caller.actor(), id, &guard, false).await)
}

/// Stop reserving imported work for future requests while preserving the current policy.
#[utoipa::path(post,path="/api/v1/requests/migrations/seerr/{id}/retire",tag="requests",request_body=TransferGuard,
    params(("id"=i64,Path,description="Transfer number")),
    responses((status=200,body=TransferReceipt),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn retire(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(guard): ApiJson<TransferGuard>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(transfer::close(&s.pool, &s.journal, &caller.actor(), id, &guard, true).await)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/migrations/seerr/preview", post(preview))
        .route("/requests/migrations/seerr/apply", post(apply))
        .route("/requests/migrations/seerr/{id}", get(receipt))
        .route("/requests/migrations/seerr/{id}/history", get(history))
        .route(
            "/requests/migrations/seerr/{id}/history/{request}/release",
            post(release),
        )
        .route("/requests/migrations/seerr/{id}/rollback", post(rollback))
        .route("/requests/migrations/seerr/{id}/retire", post(retire))
}

#[derive(OpenApi)]
#[openapi(
    paths(preview, apply, receipt, history, release, rollback, retire),
    components(schemas(
        SeerrPreviewInput,
        ApplySeerr,
        TransferPreview,
        TransferReceipt,
        ImportedRequest,
        TransferGuard
    ))
)]
struct TransferApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    TransferApi::openapi()
}
