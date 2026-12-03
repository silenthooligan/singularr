//! The operator's local worker owns provider accounts. Only public metadata leaves its control socket.
use super::routes::{ApiJson, ApiPath};
use crate::core::{error::AppError, schema::ProblemDoc};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use utoipa::ToSchema;

#[derive(Deserialize, Serialize, ToSchema)]
struct SearchChoice {
    value: String,
    label: String,
}
#[derive(Deserialize, Serialize, ToSchema)]
struct SearchField {
    key: String,
    label: String,
    choices: Vec<SearchChoice>,
}

#[derive(Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Account {
    route: String,
    adapter: String,
    origin: String,
    #[serde(default)]
    endpoint: String,
    revision: i64,
    authentication: String,
    #[serde(default)]
    supports_recent: bool,
    #[serde(default)]
    supports_announce: bool,
    #[serde(default)]
    search_fields: Vec<SearchField>,
    credential_set: bool,
    inherited: bool,
    freeleech_only: bool,
}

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

fn unavailable() -> AppError {
    AppError::Upstream("The provider worker's account service is unavailable.".into())
}

fn base() -> Result<Option<String>, AppError> {
    let Ok(value) = std::env::var("SINGULARR_PROVIDER_FEEDS_URL") else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    let url = reqwest::Url::parse(&value).map_err(|_| unavailable())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(unavailable());
    }
    Ok(Some(url.as_str().trim_end_matches('/').to_owned()))
}

fn route_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

#[cfg(unix)]
fn client() -> Result<reqwest::Client, AppError> {
    reqwest::Client::builder()
        .unix_socket("/run/singularr-provider-admin/accounts.sock")
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| unavailable())
}
#[cfg(not(unix))]
fn client() -> Result<reqwest::Client, AppError> {
    Err(unavailable())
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

pub(crate) async fn validate_preferences(
    endpoint: &str,
    prefs: &singularr_sdk::indexers::IndexerPreferences,
    old: Option<&singularr_sdk::indexers::IndexerPreferences>,
) -> Result<(), AppError> {
    let managed = base()?.is_some_and(|base| endpoint.starts_with(&format!("{base}/")));
    if managed && (!prefs.movie_categories.is_empty() || !prefs.episode_categories.is_empty()) {
        return Err(AppError::bad_request(
            "Choose the provider's own category setting for a managed worker.",
        ));
    }
    if prefs.provider_options.is_empty() {
        return Ok(());
    }
    if !managed {
        return Err(AppError::bad_request(
            "Provider search options require a managed worker.",
        ));
    }
    if old.is_some_and(|saved| saved.provider_options == prefs.provider_options) {
        return Ok(());
    }
    let rows = worker_routes().await?;
    let row = rows
        .iter()
        .find(|r| r.endpoint == endpoint)
        .ok_or_else(unavailable)?;
    for (key, value) in &prefs.provider_options {
        let valid = row
            .search_fields
            .iter()
            .find(|f| f.key == *key)
            .is_some_and(|f| {
                if f.choices.is_empty() {
                    !value.is_empty()
                        && value.len() <= 80
                        && value.as_bytes()[0].is_ascii_alphanumeric()
                        && value
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b" ._~-".contains(&c))
                } else {
                    f.choices.iter().any(|c| c.value == *value)
                }
            });
        if !valid {
            return Err(AppError::bad_request(
                "Unknown provider search option or invalid choice.",
            ));
        }
    }
    Ok(())
}

pub(super) async fn supported_collection(
    endpoint: &str,
    method: &str,
) -> Result<Option<bool>, AppError> {
    let Some(base) = base()? else { return Ok(None) };
    if !endpoint.starts_with(&format!("{base}/")) {
        return Ok(None);
    }
    Ok(Some(worker_routes().await?.iter().any(|r| {
        r.endpoint == endpoint
            && if method == "announce" {
                r.supports_announce
            } else {
                r.supports_recent
            }
    })))
}

async fn worker_routes() -> Result<Vec<Account>, AppError> {
    let mut rows: Vec<Account> = Vec::new();
    if let Some(base) = base()? {
        let res = client()?
            .get("http://localhost/accounts")
            .send()
            .await
            .map_err(|_| unavailable())?;
        rows = res
            .error_for_status()
            .map_err(|_| unavailable())?
            .json()
            .await
            .map_err(|_| unavailable())?;
        for row in &mut rows {
            if !route_ok(&row.route) {
                return Err(unavailable());
            }
            row.endpoint = format!("{base}/{}", row.route);
        }
    }
    Ok(rows)
}

async fn change(
    pool: &sqlx::PgPool,
    id: String,
    edit: Edit,
    test: bool,
) -> Result<Response, AppError> {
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
    if test || edit.cookie.is_some() {
        let source: Option<String> =
            sqlx::query_scalar("SELECT id::text FROM native_indexers WHERE endpoint=$1")
                .bind(format!("{base}/{id}"))
                .fetch_optional(pool)
                .await?;
        if let Some(id) = source
            && let Err(e) = crate::acquire::inbox::reserve(pool, &id, false).await
        {
            return match e {
                singularr_sdk::error::OutboundError::Status { status: 429, .. } => Ok(response(
                    StatusCode::TOO_MANY_REQUESTS,
                    serde_json::json!({"detail":"Tracker account allowance is exhausted or cooling down."}),
                )),
                _ => Err(unavailable()),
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

#[utoipa::path(post,path="/api/v1/indexer-accounts/{id}/test",tag="settings",request_body=Edit,params(("id"=String,Path)),responses((status=200,body=Account),(status=422,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn test(
    axum::extract::State(s): axum::extract::State<super::state::AppState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(edit): ApiJson<Edit>,
) -> Result<Response, AppError> {
    change(&s.pool, id, edit, true).await
}
