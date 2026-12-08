//! Owner administration of access to the Plex Requests portal, and of the removals the request
//! site's passes hold (accounts the site no longer lists keep their portal access until then).
use super::{
    pages::model::{Attention, RemovalHold},
    routes::{ApiJson, ApiPath},
    state::AppState,
};
use crate::{
    core::{
        auth::Caller,
        config::IntegrationType,
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
    requests::{model::PortalViewer, store, sync},
};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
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
pub(super) fn same_site_write(headers: &HeaderMap, owner_url: Option<&str>) -> bool {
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

/// What the owner's apply removed.
#[derive(Serialize, ToSchema)]
struct RemovalsApplied {
    /// Requests removed from the mirror, each with its journal event.
    requests: usize,
    /// Accounts removed: their portal sessions ended with them.
    accounts: usize,
}

/// Remove's body: the holds the bell's item names.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct ApplyRemovals {
    /// The item's `holds`, one per pass at most.
    holds: Vec<RemovalHold>,
}

/// The holds a Remove names: at least one, each pass once.
fn named_holds(holds: Vec<RemovalHold>) -> AppResult<Vec<sync::NamedHold>> {
    let mut named: Vec<sync::NamedHold> = Vec::new();
    for h in holds {
        let known = [store::REQUESTS, store::ACCOUNTS].contains(&h.pass.as_str());
        if !known || h.count < 1 || named.iter().any(|n| n.pass == h.pass) {
            return Err(AppError::bad_request(
                "Send the holds as the bell lists them: requests or accounts, each once.",
            ));
        }
        named.push(sync::NamedHold {
            pass: h.pass,
            count: h.count,
            since: h.since,
            set_since: h.set_since,
        });
    }
    if named.is_empty() {
        return Err(AppError::bad_request(
            "Send the holds to apply, as the bell lists them.",
        ));
    }
    Ok(named)
}

/// Apply now the removals the bell's item names: the requests and the accounts the request
/// site's last complete reads no longer listed, while the listing was far shorter than what is
/// stored or held an entry it could not read. Each hold named is applied only if it still holds
/// as many rows since the same times (holding began, the rows held were first lacked together);
/// else nothing changes (409). A hold the item does not name stays. A removed account's portal
/// sessions end with it. A sync that is writing these rows, or a portal sign-in of an account
/// removed, makes it wait two seconds at most (then 409).
#[utoipa::path(post, path="/api/v1/requests/removals", tag="requests", request_body=ApplyRemovals,
    responses(
    (status=200, body=RemovalsApplied), (status=400, body=ProblemDoc), (status=401, body=ProblemDoc),
    (status=403, body=ProblemDoc), (status=409, body=ProblemDoc)))]
async fn apply_removals(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiJson(asked): ApiJson<ApplyRemovals>,
) -> AppResult<Response> {
    caller.owner_only("Request and account removals")?;
    if !same_site_write(&headers, state.config.workspace.url.as_deref()) {
        return Err(AppError::Forbidden(
            "Apply removals from the owner workspace.".into(),
        ));
    }
    let named = named_holds(asked.holds)?;
    match sync::apply_held(
        &state.pool,
        &state.journal,
        crate::engines::model::SITE,
        &caller.actor(),
        &named,
    )
    .await
    {
        Ok(applied) => Ok(reply(RemovalsApplied {
            requests: applied.requests,
            accounts: applied.accounts,
        })),
        Err(sync::ApplyError::Changed) => Ok(super::config::conflict_of(
            "Removals changed",
            "What is on hold changed since this page was read. Reload to see it.",
        )),
        Err(sync::ApplyError::Busy) => Ok(super::config::conflict_of(
            "In use",
            "A sync or a portal sign-in is using these rows. Try again in a moment.",
        )),
        Err(sync::ApplyError::Db(e)) => Err(e.into()),
    }
}

/// How long removals wait on hold before the bell names them: six reads at the default
/// interval, past the three a real shrink of the site needs to be applied by itself.
const REMOVALS_PERSIST: i64 = 30 * 60;

/// The bell's item for removals on hold that persist: one for the request site, with what each
/// pass holds (`holds`), which the action that applies them sends back
/// (`POST /api/v1/requests/removals`).
pub async fn attention(state: &AppState) -> AppResult<Vec<Attention>> {
    let held: Vec<store::HeldRemovals> = store::held_removals(&state.pool, REMOVALS_PERSIST)
        .await?
        .into_iter()
        .filter(|h| h.site == crate::engines::model::SITE)
        .collect();
    let Some(since) = held.iter().map(|h| h.since).min() else {
        return Ok(Vec::new());
    };
    let count = |what: &str| {
        held.iter()
            .filter(|h| h.what == what)
            .map(|h| h.count)
            .sum::<i64>()
    };
    let parts: Vec<String> = [
        (store::ACCOUNTS, "account", "accounts"),
        (store::REQUESTS, "request", "requests"),
    ]
    .into_iter()
    .filter(|(what, _, _)| count(what) > 0)
    .map(|(what, one, many)| crate::core::units::counted(count(what), one, many))
    .collect();
    let name = state
        .config
        .integrations
        .iter()
        .find(|i| i.kind == IntegrationType::Seerr)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| "Seerr".to_string());
    Ok(vec![Attention {
        id: "removals-requests".to_string(),
        kind: "removals".to_string(),
        title: name,
        detail: format!("{} no longer listed", parts.join(" and ")),
        tone: "warn".to_string(),
        since: Some(since),
        act: None,
        page: None,
        holds: held
            .iter()
            .map(|h| RemovalHold {
                pass: h.what.clone(),
                count: h.count,
                since: h.since,
                set_since: h.set_since,
            })
            .collect(),
    }])
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/viewers", get(viewers))
        .route("/requests/viewers/{plex_account_id}", put(update))
        .route("/requests/removals", post(apply_removals))
}

#[derive(OpenApi)]
#[openapi(
    paths(viewers, update, apply_removals),
    components(schemas(
        ViewerAccess,
        ChangeAccess,
        ApplyRemovals,
        RemovalHold,
        RemovalsApplied
    ))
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
