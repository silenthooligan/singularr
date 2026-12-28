//! Versioned request events for integrations. The owner alone can manage
//! verified email destinations and inspect the actual message before sending.
use super::{
    routes::{ApiJson, ApiPath, ApiQuery},
    state::AppState,
};
use crate::requests::store::watchlists::{self, WatchlistChange, WatchlistPermission};
use crate::{
    core::{
        auth::Caller,
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
    requests::store::updates::{
        self, Invite, RequestIssue, RequestLetter, RequestRecipient, RequestUpdate,
    },
};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};

fn reply<T: Serialize>(data: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
struct Feed {
    /// Last processed cursor. Omit on first read.
    after: Option<i64>,
    /// Owner only. Add transient email retry eligibility without changing the automation feed.
    include_replay: Option<bool>,
}

/// Read up to 100 changes in cursor order. Persist the last cursor only after
/// processing the batch. No viewer name, message body, code or channel is exposed.
#[utoipa::path(get,path="/api/v1/requests/updates",tag="requests",params(Feed),
    responses((status=200,body=[RequestUpdate]),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn feed(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<Feed>,
) -> AppResult<Response> {
    let after = q.after.unwrap_or_default();
    if after < 0 {
        return Err(AppError::bad_request("Use a nonnegative cursor."));
    }
    let replay = q.include_replay.unwrap_or(false);
    if replay {
        caller.owner_only("Request mail")?;
    }
    Ok(reply(updates::feed_for(&s.pool, after, replay).await?))
}

/// Preview the exact subject and plain text without attempting delivery.
#[utoipa::path(get,path="/api/v1/requests/updates/{id}/preview",tag="requests",
    params(("id"=i64,Path,description="Update cursor")),responses((status=200,body=RequestLetter),(status=401,body=ProblemDoc),
    (status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn preview(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    caller.owner_only("Request mail")?;
    Ok(match updates::one(&s.pool, id).await? {
        Some(u) => reply(u.letter()),
        None => super::config::conflict_of(
            "Check the update",
            "This request update is no longer available.",
        ),
    })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Replay {
    attempts: i32,
    confirm: bool,
}

/// Requeue a definitively refused message if it is still current. The request itself never runs again.
#[utoipa::path(post,path="/api/v1/requests/updates/{id}/replay",tag="requests",request_body=Replay,
    params(("id"=i64,Path,description="Update cursor")),responses((status=200,body=bool),(status=400,body=ProblemDoc),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn replay(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(change): ApiJson<Replay>,
) -> AppResult<Response> {
    caller.owner_only("Request mail")?;
    if change.confirm
        && updates::replay(&s.pool, &s.journal, &caller.actor(), id, change.attempts).await?
    {
        return Ok(reply(true));
    }
    Ok(super::config::conflict_of(
        "Check delivery",
        "Only the latest refused email with a current recipient can be retried.",
    ))
}

/// Inspect verification and subscription status. Addresses and codes stay private.
#[utoipa::path(get,path="/api/v1/requests/recipients",tag="requests",responses(
    (status=200,body=[RequestRecipient]),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn recipients(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Request mail")?;
    Ok(reply(updates::recipients(&s.pool).await?))
}

/// Send one verification code to a dedicated saved email channel. The signed-in
/// recipient must confirm the code in the portal and select which updates to receive.
#[utoipa::path(post,path="/api/v1/requests/recipients/{account}/invite",tag="requests",request_body=Invite,
    params(("account"=i64,Path,description="Plex account number")),responses((status=200,body=bool),
    (status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn invite(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(account): ApiPath<i64>,
    ApiJson(invite): ApiJson<Invite>,
) -> AppResult<Response> {
    caller.owner_only("Request mail")?;
    if s.notify
        .invite_request_recipient(&caller.actor(), account, &invite)
        .await?
    {
        return Ok(reply(true));
    }
    Ok(super::config::conflict_of(
        "Check the recipient",
        "Use an active viewer and an enabled email channel with one address and no subscriptions. Remove a previous invitation before trying again.",
    ))
}

/// Remove this invitation or verified recipient and cancel any outstanding email.
#[utoipa::path(delete,path="/api/v1/requests/recipients/{id}",tag="requests",
    params(("id"=i64,Path,description="Recipient number")),responses((status=200,body=bool),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn remove(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    caller.owner_only("Request mail")?;
    Ok(reply(
        updates::remove(&s.pool, &s.journal, &caller.actor(), id).await?,
    ))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
struct IssueQuery {
    /// Last open issue ID returned by the previous page.
    after: Option<i64>,
}
/// List up to 100 open reports. Viewer identities are visible to the owner only.
#[utoipa::path(get,path="/api/v1/requests/issues",tag="requests",params(IssueQuery), responses(
    (status=200,body=Vec<RequestIssue>),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn issues(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<IssueQuery>,
) -> AppResult<Response> {
    caller.owner_only("Request issues")?;
    Ok(reply(
        updates::issues(&s.pool, q.after.unwrap_or_default()).await?,
    ))
}
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Resolution {
    request_id: i64,
    confirm: bool,
}
/// Close one viewer report without changing a request, a file or an engine.
#[utoipa::path(post,path="/api/v1/requests/issues/{id}/resolve",tag="requests",params(("id"=i64,Path)),
    request_body=Resolution,responses((status=200,body=bool),(status=400,body=ProblemDoc),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn resolve(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(change): ApiJson<Resolution>,
) -> AppResult<Response> {
    caller.owner_only("Request issues")?;
    if change.confirm
        && updates::resolve(&s.pool, &s.journal, &caller.actor(), id, change.request_id).await?
    {
        return Ok(reply(true));
    }
    Ok(super::config::conflict_of(
        "Report changed",
        "Refresh Issues and select the open report to resolve.",
    ))
}
/// List owner permissions and refresh health. The viewer's titles and token stay private.
#[utoipa::path(get,path="/api/v1/requests/watchlists",tag="requests",responses(
 (status=200,body=Vec<WatchlistPermission>),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn subscriptions(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Watchlist access")?;
    Ok(reply(watchlists::permissions(&s.pool).await?))
}
/// Allow a viewer to opt in. Changing a permission clears existing consent and past matches.
#[utoipa::path(put,path="/api/v1/requests/watchlists/{account}",tag="requests",params(("account"=i64,Path)),
    request_body=WatchlistChange,responses((status=200,body=bool),(status=400,body=ProblemDoc),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn permission(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(account): ApiPath<i64>,
    ApiJson(c): ApiJson<WatchlistChange>,
) -> AppResult<Response> {
    caller.owner_only("Watchlist access")?;
    if watchlists::change(&s.pool, &s.journal, &caller.actor(), account, &c).await? {
        return Ok(reply(true));
    }
    Ok(super::config::conflict_of(
        "Permission unchanged",
        "Refresh People and choose an admitted Singularr viewer.",
    ))
}
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/watchlists", get(subscriptions))
        .route("/requests/watchlists/{account}", put(permission))
        .route("/requests/issues", get(issues))
        .route("/requests/issues/{id}/resolve", post(resolve))
        .route("/requests/updates", get(feed))
        .route("/requests/updates/{id}/preview", get(preview))
        .route("/requests/updates/{id}/replay", post(replay))
        .route("/requests/recipients", get(recipients))
        .route("/requests/recipients/{account}/invite", post(invite))
        .route("/requests/recipients/{id}", delete(remove))
}
#[derive(OpenApi)]
#[openapi(
    paths(
        subscriptions,
        permission,
        issues,
        resolve,
        feed,
        preview,
        replay,
        recipients,
        invite,
        remove
    ),
    components(schemas(
        WatchlistChange,
        WatchlistPermission,
        RequestIssue,
        Resolution,
        RequestUpdate,
        RequestLetter,
        RequestRecipient,
        Replay,
        Invite
    ))
)]
struct UpdatesApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    UpdatesApi::openapi()
}
