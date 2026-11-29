//! Owner administration of access to the Plex Requests portal.
use super::{
    routes::{ApiJson, ApiPath},
    state::AppState,
};
use crate::{
    core::{
        auth::Caller,
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
    requests::{model::PortalViewer, store},
};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ViewerAccess {
    /// Decimal Plex account ID. Strings preserve the full database ID in browser clients.
    plex_account_id: String,
    display_name: String,
    allowed: bool,
    /// `native` for owner-managed access or `seerr` for a synced account.
    source: String,
}

impl From<PortalViewer> for ViewerAccess {
    fn from(viewer: PortalViewer) -> Self {
        Self {
            plex_account_id: viewer.plex_account_id.to_string(),
            display_name: viewer.display_name,
            allowed: viewer.allowed,
            source: viewer.source,
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChangeAccess {
    allowed: bool,
    /// Optional label for this viewer. The verified Plex account ID controls admission.
    display_name: Option<String>,
}

fn label(id: i64, name: Option<&str>) -> AppResult<String> {
    if id <= 0 {
        return Err(AppError::bad_request("Enter a positive Plex account ID."));
    }
    let name = name.unwrap_or("").trim();
    if name.contains('@') || name.chars().any(char::is_control) || name.chars().count() > 120 {
        return Err(AppError::bad_request(
            "Use a display name up to 120 characters without an email address or control characters.",
        ));
    }
    Ok(if name.is_empty() {
        format!("Plex account {id}")
    } else {
        name.to_owned()
    })
}

/// The owner site can be served directly over HTTP or through its configured public address.
/// Browser fetch metadata also identifies a same-origin request behind a TLS-terminating proxy.
fn same_site_write(headers: &HeaderMap, owner_url: Option<&str>) -> bool {
    let fetch_site = headers.get("sec-fetch-site");
    if fetch_site.is_some_and(|v| v != "same-origin") {
        return false;
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if origin == "null" {
        return false;
    }
    let public_origin = owner_url
        .and_then(|url| reqwest::Url::parse(url).ok())
        .map(|url| url.origin().ascii_serialization());
    if public_origin.as_deref() == Some(origin) {
        return true;
    }
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    origin == format!("http://{host}")
        || (fetch_site.is_some() && origin == format!("https://{host}"))
}

fn reply<T: Serialize>(data: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

/// List the people admitted to the viewer portal and those whose access the owner revoked.
#[utoipa::path(get, path="/api/v1/requests/viewers", tag="requests", responses(
    (status=200, body=[ViewerAccess]), (status=401, body=ProblemDoc), (status=403, body=ProblemDoc)))]
async fn viewers(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Viewer portal access")?;
    let viewers = store::portal_viewers(&state.pool).await?;
    Ok(reply(
        viewers
            .into_iter()
            .map(ViewerAccess::from)
            .collect::<Vec<_>>(),
    ))
}

/// Allow or revoke viewer access for one verified Plex account. Revocation ends its active portal sessions.
#[utoipa::path(put, path="/api/v1/requests/viewers/{plex_account_id}", tag="requests",
    params(("plex_account_id"=i64, Path)), request_body=ChangeAccess, responses(
    (status=200, body=ViewerAccess), (status=400, body=ProblemDoc), (status=401, body=ProblemDoc), (status=403, body=ProblemDoc)))]
async fn update(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    headers: HeaderMap,
    ApiJson(change): ApiJson<ChangeAccess>,
) -> AppResult<Response> {
    caller.owner_only("Viewer portal access")?;
    if !same_site_write(&headers, state.config.workspace.url.as_deref()) {
        return Err(AppError::Forbidden(
            "Change viewer access from the owner workspace.".into(),
        ));
    }
    let name = label(id, change.display_name.as_deref())?;
    let viewer = store::set_portal_viewer(&state.pool, id, &name, change.allowed).await?;
    Ok(reply(ViewerAccess::from(viewer)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/viewers", get(viewers))
        .route("/requests/viewers/{plex_account_id}", put(update))
}

#[derive(OpenApi)]
#[openapi(
    paths(viewers, update),
    components(schemas(ViewerAccess, ChangeAccess))
)]
struct PortalViewersApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    PortalViewersApi::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_ids_and_labels_are_safe_to_display() {
        assert!(label(0, None).is_err());
        assert_eq!(
            label(i64::MAX, None).unwrap(),
            format!("Plex account {}", i64::MAX)
        );
        assert_eq!(label(1, Some(" Viewer ")).unwrap(), "Viewer");
        for name in ["a@example.org", "a\nb", &"x".repeat(121)] {
            assert!(label(1, Some(name)).is_err());
        }
    }

    #[test]
    fn writes_check_browser_origin_and_accept_authenticated_non_browser_clients() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "workspace.example".parse().unwrap());
        assert!(same_site_write(&h, None));
        h.insert(header::ORIGIN, "http://workspace.example".parse().unwrap());
        assert!(same_site_write(&h, None));
        h.insert(header::ORIGIN, "https://other.example".parse().unwrap());
        assert!(!same_site_write(&h, None));
        h.insert(header::ORIGIN, "https://workspace.example".parse().unwrap());
        assert!(same_site_write(&h, Some("https://workspace.example/")));
        h.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(!same_site_write(&h, Some("https://workspace.example/")));
    }
}
