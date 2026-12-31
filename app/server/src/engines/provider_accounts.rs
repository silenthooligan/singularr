//! Configuration schema and transport advertised by the local acquisition worker.
use crate::core::error::AppError;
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
pub(crate) struct Account {
    route: String,
    adapter: String,
    origin: String,
    #[serde(default)]
    pub(crate) endpoint: String,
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

pub(crate) fn unavailable() -> AppError {
    AppError::Upstream("The provider worker's account service is unavailable.".into())
}

pub(crate) fn base() -> Result<Option<String>, AppError> {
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

pub(crate) fn route_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

#[cfg(unix)]
pub(crate) fn client() -> Result<reqwest::Client, AppError> {
    reqwest::Client::builder()
        .unix_socket("/run/singularr-provider-admin/accounts.sock")
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| unavailable())
}
#[cfg(not(unix))]
pub(crate) fn client() -> Result<reqwest::Client, AppError> {
    Err(unavailable())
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

pub(crate) async fn supported_collection(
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

pub(crate) async fn worker_routes() -> Result<Vec<Account>, AppError> {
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
