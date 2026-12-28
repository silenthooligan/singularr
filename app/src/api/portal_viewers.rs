//! Owner administration of access to the Plex Requests portal, and of the removals the request
//! site's passes hold (accounts the site no longer lists keep their portal access until then).
mod cutover;
use super::{
    pages::model::{Attention, RemovalHold},
    routes::{ApiJson, ApiPath},
    state::AppState,
};
use crate::requests::approvals::{self, ApprovalChange, ApprovalReceipt, ApprovalSettings};
use crate::requests::policy::{RequestDecision, RequestSimulation};
use crate::requests::store::{PolicyChange, PortalPolicy};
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
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use cutover::{CutoverImpact, CutoverReport, CutoverRoute};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ViewerAccess {
    /// Decimal Plex account ID. Strings preserve the full database ID in browser clients.
    plex_account_id: String,
    display_name: String,
    allowed: bool,
    /// `native` for owner-managed access, `seerr` for synced access or `plex` for a verified share.
    source: String,
    /// Access can be retained locally while requests still route to Seerr.
    seerr_linked: bool,
    /// Their requests are approved at once.
    auto_approve: bool,
}

impl From<PortalViewer> for ViewerAccess {
    fn from(viewer: PortalViewer) -> Self {
        Self {
            plex_account_id: viewer.plex_account_id.to_string(),
            display_name: viewer.display_name,
            allowed: viewer.allowed,
            source: viewer.source,
            seerr_linked: viewer.seerr_linked,
            auto_approve: viewer.auto_approve,
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChangeAccess {
    allowed: bool,
    /// Optional label for this viewer. The verified Plex account ID controls admission.
    display_name: Option<String>,
    /// Approve their requests at once; unchanged when absent.
    #[serde(default)]
    auto_approve: Option<bool>,
    /// Keep an existing Seerr viewer independently, with manual approval. Fail if access changed.
    #[serde(default)]
    only_if_synced: bool,
    /// Change only an existing local viewer's approval. Never creates a grant or removes a block.
    #[serde(default)]
    only_approval: bool,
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
    (status=200, body=ViewerAccess), (status=400, body=ProblemDoc), (status=401, body=ProblemDoc), (status=403, body=ProblemDoc),
    (status=409, body=ProblemDoc)))]
async fn update(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(change): ApiJson<ChangeAccess>,
) -> AppResult<Response> {
    // Another site's page cannot make this change: `api::origin` refuses it first.
    caller.owner_only("Viewer portal access")?;
    if change.only_approval {
        let Some(value) = change.auto_approve.filter(|_| {
            id > 0 && change.allowed && change.display_name.is_none() && !change.only_if_synced
        }) else {
            return Err(AppError::bad_request(
                "Choose only the approval for an allowed account.",
            ));
        };
        let Some(viewer) = store::change_individual_approval(&state.pool, id, value).await? else {
            return Ok(super::config::conflict_of(
                "Approval unchanged",
                "The viewer, request service or policy changed. Refresh People before trying again.",
            ));
        };
        return Ok(reply(ViewerAccess::from(viewer)));
    }
    if change.only_if_synced {
        if id <= 0
            || !change.allowed
            || change.auto_approve.is_some()
            || change.display_name.is_some()
        {
            return Err(AppError::bad_request(
                "Keep access applies only to a synced Plex account with manual approval.",
            ));
        }
        let Some(viewer) = store::retain_synced_viewer(&state.pool, id).await? else {
            return Ok(super::config::conflict_of(
                "Viewer access changed",
                "Refresh viewers and review access again.",
            ));
        };
        return Ok(reply(ViewerAccess::from(viewer)));
    }
    let name = label(id, change.display_name.as_deref())?;
    let mut viewer = store::set_portal_viewer(&state.pool, id, &name, change.allowed).await?;
    if let Some(on) = change.auto_approve {
        store::set_auto_approve(&state.pool, id, on).await?;
    }
    if let Some(current) = store::portal_viewers(&state.pool)
        .await?
        .into_iter()
        .find(|v| v.plex_account_id == id)
    {
        viewer = current;
    }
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
    ApiJson(asked): ApiJson<ApplyRemovals>,
) -> AppResult<Response> {
    // Another site's page cannot apply removals: `api::origin` refuses it first.
    caller.owner_only("Request and account removals")?;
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
        hold_until: None,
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

/// Review who can sign in and where new requests go.
#[utoipa::path(get, path="/api/v1/requests/viewers/policy", tag="requests", responses(
    (status=200, body=PortalPolicy), (status=401, body=ProblemDoc), (status=403, body=ProblemDoc)))]
async fn policy(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Viewer portal access")?;
    let server = state.engines.plex_server().map(|s| s.id());
    Ok(reply(store::portal_policy(&state.pool, server).await?))
}

/// Change portal admission and routing. Existing sessions must sign in again.
#[utoipa::path(put, path="/api/v1/requests/viewers/policy", tag="requests",
    request_body=PolicyChange, responses(
    (status=200, body=PortalPolicy), (status=400, body=ProblemDoc), (status=401, body=ProblemDoc),
    (status=403, body=ProblemDoc), (status=409, body=ProblemDoc)))]
async fn save_policy(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(change): ApiJson<PolicyChange>,
) -> AppResult<Response> {
    caller.owner_only("Viewer portal access")?;
    let server = state.engines.plex_server();
    if change.auto_enroll {
        if !change.singularr_only || change.machine.as_deref().is_none_or(str::is_empty) {
            return Err(AppError::bad_request(
                "Choose Singularr and a synced Plex server to admit shared viewers.",
            ));
        }
        let identity = match server {
            Some(s) => s.identity().await.ok().and_then(|i| i.machine_id),
            None => None,
        };
        if identity != change.machine {
            return Ok(super::config::conflict_of(
                "Cannot verify this Plex server",
                "Check the connection and sync its libraries before trying again.",
            ));
        }
    }
    let id = server.map(|s| s.id());
    if !store::change_portal_policy(&state.pool, id, &change).await? {
        return Ok(super::config::conflict_of(
            "Viewer settings changed",
            "Refresh viewers and review the server again.",
        ));
    }
    Ok(reply(store::portal_policy(&state.pool, id).await?))
}

/// Read the current household approval rules, groups and viewer overrides.
#[utoipa::path(get, path="/api/v1/requests/policies",tag="requests",responses(
    (status=200,body=ApprovalSettings),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn approval_settings(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Request policies")?;
    Ok(reply(approvals::settings(&state.pool).await?))
}

/// Replace approval rules for future Singularr requests. Never grants access or switches manager.
#[utoipa::path(put, path="/api/v1/requests/policies",tag="requests", request_body=ApprovalChange,
    responses((status=200,body=ApprovalSettings),(status=400,body=ProblemDoc),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn save_approval_settings(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(change): ApiJson<ApprovalChange>,
) -> AppResult<Response> {
    caller.owner_only("Request policies")?;
    change.policy.validate().map_err(AppError::bad_request)?;
    match approvals::save(&state.pool, &state.journal, &caller.actor(), change).await? {
        Some(saved) => Ok(reply(saved)),
        None => Ok(super::config::conflict_of(
            "Review request policies",
            "Refresh the current revision and confirm any change to active rules.",
        )),
    }
}

/// Explain one saved policy decision with the original limits and current approval eligibility.
#[utoipa::path(get, path="/api/v1/requests/policies/decisions/{id}",tag="requests",
    params(("id"=i64,Path)),responses((status=200,body=ApprovalReceipt),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc)))]
async fn approval_receipt(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    caller.owner_only("Request policies")?;
    let decision = approvals::receipt(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found("No policy decision was recorded for this request."))?;
    Ok(reply(decision))
}

/// Test a draft against hypothetical viewer access, reservations and usage. Never applies a decision.
#[utoipa::path(post,path="/api/v1/requests/policies/simulate",tag="requests",
    request_body=RequestSimulation,responses(
        (status=200,body=RequestDecision),(status=400,body=ProblemDoc),
        (status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn simulate_policy(
    Extension(caller): Extension<Caller>,
    ApiJson(draft): ApiJson<RequestSimulation>,
) -> AppResult<Response> {
    caller.owner_only("Request policy preview")?;
    let decision = draft
        .policy
        .decide(&draft.scenario)
        .map_err(AppError::bad_request)?;
    Ok(reply(decision))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/requests/policies",
            get(approval_settings).put(save_approval_settings),
        )
        .route("/requests/cutover", get(cutover::preview_cutover))
        .route("/requests/policies/decisions/{id}", get(approval_receipt))
        .route("/requests/policies/simulate", post(simulate_policy))
        .route("/requests/viewers", get(viewers))
        .route("/requests/viewers/policy", get(policy).put(save_policy))
        .route("/requests/viewers/{plex_account_id}", put(update))
        .route("/requests/removals", post(apply_removals))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        viewers,
        update,
        policy,
        save_policy,
        cutover::preview_cutover,
        approval_settings,
        save_approval_settings,
        approval_receipt,
        simulate_policy,
        apply_removals
    ),
    components(schemas(
        ViewerAccess,
        CutoverReport,
        CutoverImpact,
        CutoverRoute,
        ChangeAccess,
        PolicyChange,
        ApprovalReceipt,
        ApprovalChange,
        ApprovalSettings,
        RequestSimulation,
        RequestDecision,
        PortalPolicy,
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
}
