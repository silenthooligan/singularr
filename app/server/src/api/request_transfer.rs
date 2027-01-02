//! Owner-only migration. Only `source` calls the site, and it reads alone: what the accounts of
//! a connected Seerr may do. No route changes a viewer grant, switches a manager or schedules
//! work against an earlier request.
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
    requests::{
        migration::{SeerrDefaults, SeerrExport, SeerrMember, SeerrQuota},
        store::transfer::{
            self, ApplySeerr, Ending, ImportedRequest, OpenRequestsMoved, SeerrPreviewInput,
            TransferBack, TransferError, TransferGuard, TransferPreview, TransferReceipt,
        },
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
use singularr_sdk::kinds::{SiteHousehold, SiteQuota};
use utoipa::{IntoParams, OpenApi, ToSchema};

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

/// Someone with an account on the connected Seerr, by the name it shows.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
struct SeerrPerson {
    /// Seerr's own number, as in the export.
    user: i64,
    name: String,
}

/// The requests Singularr has read from it.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
struct SeerrRequests {
    total: i64,
    /// Not filled yet: waiting, approved or on their way.
    open: i64,
}

/// What a connected Seerr works by, ready for a preview.
#[derive(Serialize, ToSchema)]
struct SeerrSource {
    export: SeerrExport,
    people: Vec<SeerrPerson>,
    requests: SeerrRequests,
}

fn limit(q: SiteQuota) -> SeerrQuota {
    SeerrQuota {
        quota_limit: q.limit,
        quota_days: q.days,
    }
}

fn export(site: SiteHousehold) -> SeerrExport {
    SeerrExport {
        version: 1,
        default_permissions: site.default_permissions,
        default_quotas: SeerrDefaults {
            movie: limit(site.movies),
            tv: limit(site.shows),
        },
        users: site
            .members
            .into_iter()
            .map(|m| SeerrMember {
                id: m.seerr_user_id,
                plex_id: m.plex_id,
                permissions: m.permissions,
                movie_quota_limit: m.movie_limit,
                movie_quota_days: m.movie_days,
                tv_quota_limit: m.tv_limit,
                tv_quota_days: m.tv_days,
                blocked: false,
                notifications: m.notifications,
                watchlist: m.watchlist,
            })
            .collect(),
        bridge: None,
        use_defaults: false,
        replace: Vec::new(),
        approve_admins: false,
    }
}

/// What the connected Seerr works by: what a new account may do, what each account may do and
/// how many requests it holds. Read from it now and never saved; the preview takes `export`.
#[utoipa::path(get,path="/api/v1/requests/migrations/seerr/source",tag="requests",
    responses((status=200,body=SeerrSource),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),
        (status=404,description="No Seerr is connected",body=ProblemDoc),
        (status=502,description="Seerr does not answer",body=ProblemDoc)))]
async fn source(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    let site = s
        .engines
        .request_site("plex")
        .ok_or_else(|| AppError::not_found("Connect Seerr first."))?;
    let household = site.household().await.map_err(|_| {
        AppError::Upstream(
            "Seerr did not say what its accounts may do. Check its connection and try again."
                .into(),
        )
    })?;
    let people = sqlx::query_as(
        "SELECT seerr_user_id AS \"user\", display_name AS name FROM seerr_users
         WHERE site = 'plex' ORDER BY lower(display_name), seerr_user_id",
    )
    .fetch_all(&s.pool)
    .await?;
    let requests = sqlx::query_as(
        "SELECT count(*) AS total,
            count(*) FILTER (WHERE status IN ('pending','approved','processing')) AS open
         FROM requests WHERE site = 'plex'",
    )
    .fetch_one(&s.pool)
    .await?;
    let view = SeerrSource {
        export: export(household),
        people,
        requests,
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)).into_response())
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

/// Make the requests Seerr had not filled Singularr's own, for the people who asked, once it takes
/// new requests. Only what a Singularr library follows goes on. Nothing is added or downloaded.
#[utoipa::path(post,path="/api/v1/requests/migrations/seerr/{id}/open",tag="requests",request_body=TransferGuard,
    params(("id"=i64,Path,description="Transfer number")),
    responses((status=200,body=OpenRequestsMoved),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn go_on(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(guard): ApiJson<TransferGuard>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    answer(transfer::go_on(&s.pool, &s.journal, &caller.actor(), id, &guard).await)
}

/// Give the requests back to Seerr: the ones that moved and are not filled yet are Seerr's again, and
/// the rules from before the transfer come back in a new revision. That conflicts if a later policy
/// edit would be lost; `keepRules` leaves the rules as they are now.
#[utoipa::path(post,path="/api/v1/requests/migrations/seerr/{id}/rollback",tag="requests",request_body=TransferBack,
    params(("id"=i64,Path,description="Transfer number")),
    responses((status=200,body=TransferReceipt),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn rollback(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(back): ApiJson<TransferBack>,
) -> AppResult<Response> {
    caller.owner_only("Seerr transfer")?;
    let guard = TransferGuard {
        revision: back.revision,
        confirm: back.confirm,
    };
    let ending = Ending::Back {
        keep_rules: back.keep_rules,
    };
    answer(transfer::close(&s.pool, &s.journal, &caller.actor(), id, &guard, ending).await)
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
    answer(
        transfer::close(
            &s.pool,
            &s.journal,
            &caller.actor(),
            id,
            &guard,
            Ending::Keep,
        )
        .await,
    )
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/migrations/seerr/source", get(source))
        .route("/requests/migrations/seerr/preview", post(preview))
        .route("/requests/migrations/seerr/apply", post(apply))
        .route("/requests/migrations/seerr/{id}", get(receipt))
        .route("/requests/migrations/seerr/{id}/history", get(history))
        .route(
            "/requests/migrations/seerr/{id}/history/{request}/release",
            post(release),
        )
        .route("/requests/migrations/seerr/{id}/open", post(go_on))
        .route("/requests/migrations/seerr/{id}/rollback", post(rollback))
        .route("/requests/migrations/seerr/{id}/retire", post(retire))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        source, preview, apply, receipt, history, release, go_on, rollback, retire
    ),
    components(schemas(
        SeerrSource,
        SeerrPreviewInput,
        ApplySeerr,
        TransferPreview,
        TransferReceipt,
        ImportedRequest,
        OpenRequestsMoved,
        TransferBack,
        TransferGuard
    ))
)]
struct TransferApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    TransferApi::openapi()
}
