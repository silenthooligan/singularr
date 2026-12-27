//! The operator's local worker owns provider accounts. Only public metadata leaves its control socket.
use super::routes::{ApiJson, ApiPath};
use crate::core::{error::AppError, schema::ProblemDoc};
use crate::engines::provider_accounts::{
    Account, base, client, route_ok, unavailable, worker_routes,
};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Edit {
    revision: i64,
    #[schema(write_only)]
    #[serde(skip_serializing_if = "Option::is_none")]
    cookie: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clear_cookie: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    freeleech_only: Option<bool>,
}

fn response(code: StatusCode, value: impl Serialize) -> Response {
    (
        code,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(value),
    )
        .into_response()
}

#[utoipa::path(get,path="/api/v1/indexer-accounts",tag="settings",responses((status=200,body=[Account]),(status=502,body=ProblemDoc)))]
pub(super) async fn list() -> Result<Response, AppError> {
    Ok(response(StatusCode::OK, worker_routes().await?))
}

async fn change(
    pool: &sqlx::PgPool,
    id: String,
    edit: Edit,
    test: bool,
) -> Result<Response, AppError> {
    // A save or a test reaches the acquisition worker, which signs in to the tracker: nothing
    // goes while the workspace is held after a restore.
    if let Some(hold) = crate::core::hold::held(pool).await? {
        return Err(AppError::Held(hold.refusal()));
    }
    let base = base()?.ok_or_else(unavailable)?;
    if !route_ok(&id) {
        return Err(AppError::bad_request("Unknown provider route."));
    }
    if edit
        .cookie
        .as_ref()
        .is_some_and(|v| v.len() > 8192 || v.chars().any(char::is_control))
    {
        return Err(AppError::bad_request("Invalid session cookie."));
    }
    let mut account = None;
    if test || edit.cookie.is_some() {
        let source: Option<String> =
            sqlx::query_scalar("SELECT id::text FROM native_indexers WHERE endpoint=$1")
                .bind(format!("{base}/{id}"))
                .fetch_optional(pool)
                .await?;
        if let Some(id) = source {
            account = match crate::acquire::inbox::reserve(pool, &id, false, false).await {
                Ok(key) => key,
                Err(e) => {
                    return match e {
                        singularr_sdk::error::OutboundError::Status { status: 429, .. } => {
                            Ok(response(
                                StatusCode::TOO_MANY_REQUESTS,
                                serde_json::json!({"detail":"Tracker account allowance is exhausted or cooling down."}),
                            ))
                        }
                        _ => Err(unavailable()),
                    };
                }
            };
        }
    }
    let suffix = if test { "/test" } else { "" };
    let method = if test { Method::POST } else { Method::PUT };
    let res = client()?
        .request(method, format!("http://localhost/accounts/{id}{suffix}"))
        .json(&edit)
        .send()
        .await
        .map_err(|_| unavailable())?;
    let status = res.status();
    if status.is_success() {
        let mut row: Account = res.json().await.map_err(|_| unavailable())?;
        row.endpoint = format!("{base}/{id}");
        return Ok(response(StatusCode::OK, row));
    }
    if status.as_u16() == 429
        && let Some(key) = account
    {
        let retry = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok());
        crate::acquire::inbox::cooldown(pool, &key, retry)
            .await
            .map_err(|_| unavailable())?;
    }
    let message = match status.as_u16() {
        400 => "Enter a session cookie as name=value pairs separated by semicolons.",
        404 => "This provider has no editable tracker account.",
        409 => "The tracker account changed. Reopen the editor before saving.",
        422 => {
            "The tracker did not confirm this session. Sign in to the tracker and enter a current cookie."
        }
        429 => "The tracker rate limited the check. Try again later.",
        503 => "The acquisition VPN is unavailable.",
        _ => {
            "The worker could not verify the tracker account. Check the provider and VPN connection."
        }
    };
    Ok(response(
        status,
        serde_json::json!({"status":status.as_u16(),"detail":message}),
    ))
}

#[utoipa::path(put,path="/api/v1/indexer-accounts/{id}",tag="settings",request_body=Edit,params(("id"=String,Path)),responses((status=200,body=Account),(status=409,body=ProblemDoc),(status=422,body=ProblemDoc)))]
pub(super) async fn save(
    axum::extract::State(s): axum::extract::State<super::state::AppState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(edit): ApiJson<Edit>,
) -> Result<Response, AppError> {
    change(&s.pool, id, edit, false).await
}

#[utoipa::path(post,path="/api/v1/indexer-accounts/{id}/test",tag="settings",request_body=Edit,params(("id"=String,Path)),responses((status=200,body=Account),(status=409,body=ProblemDoc),(status=422,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn test(
    axum::extract::State(s): axum::extract::State<super::state::AppState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(edit): ApiJson<Edit>,
) -> Result<Response, AppError> {
    change(&s.pool, id, edit, true).await
}
