//! Requests fulfilled by Singularr (#66), the owner's side: Approve, Decline, Search again and
//! Retry of a portal request on a Native library, and the fulfillment that searches an approved
//! request at once and follows it to the media server's listing.
//!
//! - **The routes** are the owner's alone: `POST /api/v1/requests/intents/{id}/approve`,
//!   `/decline` (with its reason), `/search` (Search again) and `/retry` (the failed import
//!   examined again, else Search again). Each answers the request's state as both sides read it.
//! - The background worker is in `workflows::fulfillment`.
//! - **Approval** reads the title's metadata record first ([`known`]): the catalog takes the
//!   title with the record's name, year and ids, and a season or an episode the record does not
//!   list is refused (422), as a monitoring choice is.

use super::config::conflict_of;
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::schema::ProblemDoc;
use crate::requests::native::{self, Decision, Part, Refusal};
use crate::requests::targets::{self, TargetBinding, TargetChange};
pub use crate::workflows::fulfillment::{
    FULFILLER, Passed, RETRY_AFTER, SEARCH_STALE, approve_automatic, pass, spawn,
};
use crate::workflows::fulfillment::{known, read_parts, scopes, settle_one};
use crate::workflows::request_targets::{self, RequestTarget};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

/// What the owner may do with a request now.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeActions {
    approve: bool,
    decline: bool,
    search_again: bool,
    retry: bool,
}

/// A Native request as both sides read it, with the owner's actions.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeRequestView {
    intent_id: i64,
    /// `requested`, `approved`, `downloading`, `importing`, `available`, `declined` or `failed`.
    state: String,
    /// Why it was declined, or what holds or failed it.
    reason: Option<String>,
    /// The Native library its scope is monitored in.
    library: Option<String>,
    /// The movie edition the owner chose at approval, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    edition: Option<String>,
    actions: NativeActions,
}

async fn view(s: &AppState, id: i64) -> AppResult<Response> {
    let mut conn = s.pool.acquire().await?;
    let (state, reason) = native::state_of(&mut conn, id)
        .await?
        .ok_or_else(|| AppError::not_found("This request was not found."))?;
    let (library, edition) = native::row(&mut conn, id)
        .await?
        .map(|r| (r.library_id, r.approved_edition))
        .unwrap_or_default();
    let actions = NativeActions {
        approve: state == "requested",
        decline: state == "requested",
        search_again: matches!(state.as_str(), "approved" | "failed"),
        retry: state == "failed",
    };
    let body = NativeRequestView {
        intent_id: id,
        state,
        reason,
        library,
        edition,
        actions,
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response())
}

fn refused(r: &Refusal) -> Response {
    let (title, why) = r.words();
    let code = match r {
        Refusal::NotFound => {
            return AppError::not_found("This request was not found.").into_response();
        }
        // What the title's record does not list, as a monitoring choice is refused.
        Refusal::NotListed(_) => "singularr.not_listed",
        Refusal::TooMany => "singularr.invalid",
        _ => return conflict_of(title, &why),
    };
    let mut p = Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, title);
    p.detail = Some(why);
    p.into_response()
}

/// What a decision answers: the request's view, or why it was refused.
async fn decided(s: &AppState, id: i64, d: Decision) -> AppResult<Response> {
    match d {
        Decision::Made(_) => view(s, id).await,
        Decision::Refused(r) => Ok(refused(&r)),
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
struct ApprovalQuery {
    /// A configured edition key for a movie. Omit for any edition.
    edition: Option<String>,
    /// The label shown to the owner. A changed label requires a new choice.
    #[serde(rename = "editionLabel")]
    edition_label: Option<String>,
    /// An owner-verified Singularr library from the request destinations check.
    library: Option<String>,
    /// Required with a library. Refresh after a library edit.
    revision: Option<i64>,
}

/// Approve a Native request: its scope monitored in the Native library of its kind, the title
/// brought into the catalog with its metadata record's name, year and ids, and its search started
/// at once. A request the request rules have not read yet is read first. A season or an episode
/// the title's record does not list is refused, as is a request naming more than 100 seasons.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/approve", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent"), ApprovalQuery),
    responses((status = 200, body = NativeRequestView), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "Declined, decided already, not Native, or no Native library of its kind", body = ProblemDoc),
        (status = 422, description = "A season or an episode the title's record does not list, or more than 100 seasons", body = ProblemDoc),
        (status = 502, body = ProblemDoc)))]
async fn approve(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiQuery(query): ApiQuery<ApprovalQuery>,
) -> AppResult<Response> {
    let Some(mut intent) = native::intent(&s.pool, id).await? else {
        return Ok(refused(&Refusal::NotFound));
    };
    // This route must not finish intake on a request for the Connected worker.
    if intent.seerr_user_id.is_some() {
        return Ok(refused(&Refusal::NotNative));
    }
    let edition = if let Some(key) = query.edition {
        if intent.kind != "movie" {
            return Err(AppError::bad_request("Only a movie can have an edition."));
        }
        let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
            .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
        let choice = editions.list.get(&key).ok_or_else(|| {
            AppError::bad_request("Choose an edition from the current movie edition list.")
        })?;
        if query.edition_label.as_deref() != Some(choice.label.as_str()) {
            return Err(AppError::bad_request(
                "The movie edition changed. Reopen the request and choose an edition again.",
            ));
        }
        Some(choice.label.clone())
    } else if query.edition_label.is_some() {
        return Err(AppError::bad_request(
            "Choose an edition from the current list.",
        ));
    } else {
        None
    };
    let selection = match (query.library, query.revision) {
        (None, None) => None,
        (Some(id), Some(revision)) if !id.is_empty() && id.len() <= 160 && revision > 0 => {
            Some((id, revision))
        }
        _ => {
            return Err(AppError::bad_request(
                "Choose a library with its current positive revision.",
            ));
        }
    };
    if intent.state == "new" {
        crate::requests::intents::process_one(&s.pool, &s.journal, &s.requests.rules, &intent)
            .await?;
        intent = native::intent(&s.pool, id)
            .await?
            .ok_or_else(|| AppError::not_found("This request was not found."))?;
    }
    // Only a request waiting for the owner reads its title's record (TMDB may take seconds, so
    // before the transaction); any other is refused as it stands.
    let waiting = {
        let mut conn = s.pool.acquire().await?;
        native::state_of(&mut conn, id).await?
    }
    .is_some_and(|(state, _)| state == "requested");
    let record = if waiting {
        known(&s, &intent).await?
    } else {
        native::Record::default()
    };
    let policy = s.policy.current();
    let choice = if waiting {
        match request_targets::approval(&s, &caller, &intent, selection).await? {
            Ok(choice) => choice,
            Err(reason) => return Ok(conflict_of("Request destination unavailable", reason)),
        }
    } else {
        None
    };
    let mut tx = s.journal.begin(&s.pool).await?;
    let d = native::approve_edition_in(
        &mut tx,
        id,
        &caller.actor(),
        &record,
        edition.as_deref(),
        choice.as_ref(),
    )
    .await?;
    if choice.is_some() && policy.hash != s.policy.current().hash {
        return Ok(refused(&Refusal::ChooseLibrary));
    }
    tx.commit().await?;
    decided(&s, id, d).await
}

/// The reason a request is declined with: both sides read it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DeclineBody {
    reason: String,
}

/// Decline a request waiting for the owner, with its reason, which the viewer reads too.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/decline", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent")),
    request_body = DeclineBody,
    responses((status = 200, body = NativeRequestView), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, body = ProblemDoc)))]
async fn decline(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<DeclineBody>,
) -> AppResult<Response> {
    if !native::household_message(&body.reason) {
        return Err(AppError::bad_request(
            "Give the viewer a reason without account, service or file details.",
        ));
    }
    let reason = native::clean_reason(&body.reason)
        .ok_or_else(|| AppError::bad_request("Reason required"))?;
    let mut tx = s.journal.begin(&s.pool).await?;
    let d = native::decline_in(&mut tx, id, &reason, &caller.actor()).await?;
    tx.commit().await?;
    decided(&s, id, d).await
}

/// Search again: an approved or failed request is searched again at once, under the same
/// request.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/search", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent")),
    responses((status = 200, body = NativeRequestView), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, body = ProblemDoc)))]
async fn search_again(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    let mut tx = s.journal.begin(&s.pool).await?;
    let d = native::ask_search_in(&mut tx, id, &caller.actor(), &s.policy.current()).await?;
    tx.commit().await?;
    decided(&s, id, d).await
}

/// Retry a failed request under the same request: its failed import examined again from the
/// start, else its search again.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/retry", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent")),
    responses((status = 200, body = NativeRequestView), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, body = ProblemDoc)))]
async fn retry(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    let row = {
        let mut conn = s.pool.acquire().await?;
        let Some(row) = native::row(&mut conn, id).await? else {
            // Intake can fail before a decision starts any work.
            if native::state_of(&mut conn, id).await?.is_some() {
                return Ok(conflict_of(
                    "Not retried",
                    "This request has no search or import to retry.",
                ));
            }
            return Err(AppError::not_found("This request was not found."));
        };
        row
    };
    let changed = || conflict_of("Not retried", "This request has changed. Check its status.");
    if row.state != "failed" {
        return Ok(changed());
    }
    let Some(scopes) = scopes(&s, &row).await else {
        return Ok(conflict_of(
            "Not retried",
            "The season could not be read. Try again.",
        ));
    };
    let current = {
        let mut conn = s.pool.acquire().await?;
        read_parts(&mut conn, &row, &scopes).await?
    };
    if let Some((_, Some(import))) = native::failure(&current) {
        let actor = caller.actor();
        return match crate::import::retry_request(
            &s.pool, &s.journal, import, &actor, &row, &s.policy,
        )
        .await?
        {
            crate::import::Asked::Done(_) => {
                settle_one(&s, &row).await?;
                view(&s, id).await
            }
            crate::import::Asked::Missing => view(&s, id).await,
            crate::import::Asked::Refused(why) | crate::import::Asked::Forbidden(why) => {
                Ok(conflict_of("Not retried", why))
            }
        };
    }
    // A previous Retry may already have reopened the import while the
    // request still reads Failed. Only Search again can override active work.
    if current
        .iter()
        .any(|p| matches!(p, Part::Downloading | Part::Importing(_)))
        || (!current.is_empty() && current.iter().all(|p| *p == Part::Listed))
    {
        return Ok(changed());
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    if !native::lock_failed(tx.conn(), &row).await?
        || read_parts(tx.conn(), &row, &scopes).await? != current
    {
        return Ok(changed());
    }
    let d = native::ask_search_in(&mut tx, id, &caller.actor(), &s.policy.current()).await?;
    tx.commit().await?;
    decided(&s, id, d).await
}

/// Check movie and series library destinations using recorded evidence. No remote calls or reservations.
#[utoipa::path(get,path="/api/v1/requests/targets",tag="requests",responses(
    (status=200,body=[RequestTarget]),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),
    (status=404,body=ProblemDoc)))]
async fn request_targets(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Request targets")?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(request_targets::list(&s, &caller).await?),
    )
        .into_response())
}

/// Read the owner's four destination settings. A missing library means no saved selection.
#[utoipa::path(get,path="/api/v1/requests/targets/bindings",tag="requests",responses(
    (status=200,body=[TargetBinding]),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn target_bindings(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Request targets")?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(targets::bindings(&s.pool).await?),
    )
        .into_response())
}

/// Confirm one destination after checking the library and profile. Clearing holds pending
/// receipts. Neither action grants access, approves requests or changes a library.
#[utoipa::path(put,path="/api/v1/requests/targets/bindings",tag="requests",request_body=TargetChange,responses(
    (status=200,body=TargetBinding),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),
    (status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn bind_target(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(change): ApiJson<TargetChange>,
) -> AppResult<Response> {
    caller.owner_only("Request targets")?;
    if !matches!(change.kind.as_str(), "movie" | "show")
        || !change.confirm
        || change.revision < 1
        || change.clear == change.selection.is_some()
    {
        return Err(AppError::bad_request(
            "Confirm a movie or show destination and its revision. Select a checked library or explicitly clear the choice.",
        ));
    }
    let stale = || {
        conflict_of(
            "Request destination unavailable",
            "Check the current request destinations and review the selection.",
        )
    };
    if let Some(selection) = &change.selection {
        let Some(target) = request_targets::list(&s, &caller)
            .await?
            .into_iter()
            .find(|t| {
                t.kind == change.kind
                    && t.library == selection.library
                    && t.revision == selection.revision
                    && t.profile_hash == selection.profile_hash
                    && t.quality == Some(change.quality)
            })
        else {
            return Ok(stale());
        };
        if let Some(problem) = target.problems.first() {
            return Ok(conflict_of("Request destination unavailable", problem.next));
        }
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    let Some(saved) = targets::save(&mut tx, &caller.actor(), &change).await? else {
        return Ok(stale());
    };
    if saved
        .profile_hash
        .as_ref()
        .is_some_and(|h| h != &s.policy.current().hash)
    {
        return Ok(stale());
    }
    tx.commit().await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(saved)).into_response())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/targets", get(request_targets))
        .route(
            "/requests/targets/bindings",
            get(target_bindings).put(bind_target),
        )
        .route("/requests/intents/{id}/approve", post(approve))
        .route("/requests/intents/{id}/decline", post(decline))
        .route("/requests/intents/{id}/search", post(search_again))
        .route("/requests/intents/{id}/retry", post(retry))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        request_targets,
        target_bindings,
        bind_target,
        approve,
        decline,
        search_again,
        retry
    ),
    components(schemas(
        RequestTarget,
        TargetBinding,
        TargetChange,
        NativeRequestView,
        NativeActions,
        DeclineBody
    ))
)]
struct NativeRequestsApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    NativeRequestsApi::openapi()
}
