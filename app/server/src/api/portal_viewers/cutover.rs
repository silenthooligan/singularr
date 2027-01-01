//! Read-only evidence for the owner. No viewer records, credentials or
//! external requests to the configured portal. A saved address cannot prove
//! that the viewer service is reachable or using the same callback URL.
use super::*;
use crate::requests::policy::{RequestAction, RequestPolicy, RequestQuality};
use crate::requests::targets::{self, TargetBinding};
use crate::workflows::request_targets::{self, RequestTarget};

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct CutoverReport {
    pub portal: PortalPolicy,
    /// A locally valid HTTPS origin. Test the actual return from Plex separately.
    pub portal_origin: Option<String>,
    /// Permission to attempt a new linked submission if linked mode is selected.
    /// No remote account validation is performed in a preview.
    pub forwarding_permitted: bool,
    pub policy_revision: i64,
    pub groups: usize,
    pub exceptions: usize,
    pub routes: Vec<CutoverRoute>,
    pub impact: CutoverImpact,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct CutoverRoute {
    kind: String,
    quality: RequestQuality,
    /// At least one saved rule allows this format, including unassigned groups.
    offered: bool,
    /// True when new requests use this saved destination.
    explicit: bool,
    /// A saved selection is ignored while household rules are off.
    inactive_binding: bool,
    /// A single compatible HD library can also be selected implicitly.
    ready: bool,
    library: Option<String>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub(super) struct CutoverImpact {
    /// Accounts that would route through Seerr in linked mode, including
    /// individually retained viewers. Blocked accounts are excluded.
    linked: i64,
    individual: i64,
    automatic: i64,
    blocked: i64,
    sessions: i64,
    /// Last mirrored Seerr queue. An empty mirror is not proof of an empty queue.
    mirrored_open: i64,
    /// Open confirmed requests not yet present in the mirrored queue.
    awaiting_sync: i64,
    /// Local submissions with no definitive answer from the old service.
    unconfirmed: i64,
    local_open: i64,
    transfer: Option<i64>,
    /// A later edit prevents restoring the previous rules through the receipt.
    can_restore_rules: bool,
    reservations: i64,
    /// Of those, the requests Seerr had not filled and Singularr has not taken over yet.
    imported_open: i64,
    verified_mail: i64,
    mail_attention: i64,
    open_issues: i64,
    watchlists: i64,
}

fn origin(address: Option<&str>, workspace: Option<&str>) -> Option<String> {
    let url = reqwest::Url::parse(address?).ok()?;
    let host = url.host_str()?.trim_end_matches('.');
    if url.scheme() != "https"
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| {
                let ip = ip.to_canonical();
                ip.is_loopback() || ip.is_unspecified()
            })
        || workspace
            .and_then(|s| reqwest::Url::parse(s).ok())
            .is_some_and(|s| {
                s.origin() == url.origin()
                    || s.host_str()
                        .is_some_and(|h| h.trim_end_matches('.') == host)
            })
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

fn offered(policy: &RequestPolicy, enabled: bool, movie: bool, four: bool) -> bool {
    if !enabled {
        return !four;
    }
    // Unspecified HD actions inherit manual review. 4K starts disabled.
    if !four
        && (if movie {
            policy.defaults.movies.is_none()
        } else {
            policy.defaults.seasons.is_none() || policy.defaults.episodes.is_none()
        })
    {
        return true;
    }
    std::iter::once(&policy.defaults)
        .chain(policy.groups.iter().map(|g| &g.rules))
        .chain(policy.viewers.iter().map(|v| &v.rules))
        .any(|r| {
            let allows = |a| matches!(a, Some(RequestAction::Automatic | RequestAction::Review));
            match (movie, four) {
                (true, true) => allows(r.movies_4k),
                (true, false) => allows(r.movies),
                (false, true) => allows(r.seasons_4k) || allows(r.episodes_4k),
                (false, false) => allows(r.seasons) || allows(r.episodes),
            }
        })
}

fn route(b: &TargetBinding, list: &[RequestTarget], settings: &ApprovalSettings) -> CutoverRoute {
    let quality = if b.is_4k {
        RequestQuality::FourK
    } else {
        RequestQuality::Hd
    };
    let mut same = list
        .iter()
        .filter(|t| t.kind == b.kind && t.quality == Some(quality));
    let active = b.library.as_ref().filter(|_| settings.enabled);
    let chosen = if let Some(id) = active {
        same.find(|t| {
            &t.library == id
                && Some(t.revision) == b.library_revision
                && Some(t.profile_hash.as_str()) == b.profile_hash.as_deref()
        })
    } else {
        // Automatic is the only library of its kind, whatever qualities it takes.
        let first = same.next();
        let only = list
            .iter()
            .filter(|t| t.kind == b.kind)
            .all(|t| first.is_some_and(|f| f.library == t.library));
        first.filter(|_| only && !b.is_4k)
    };
    CutoverRoute {
        kind: b.kind.clone(),
        quality,
        explicit: active.is_some(),
        inactive_binding: b.library.is_some() && active.is_none(),
        offered: offered(
            &settings.policy,
            settings.enabled,
            b.kind == "movie",
            b.is_4k,
        ),
        ready: chosen.is_some_and(|t| t.ready && t.quality == Some(quality)),
        library: chosen.map(|t| t.name.clone()),
    }
}

/// Preview a move to Singularr or a return to linked accounts. Read current
/// local evidence. No traffic, sign-in or queued work changes. A real viewer
/// must still test sign-in and delivery on the intended installation.
#[utoipa::path(get,path="/api/v1/requests/cutover",tag="requests",responses(
    (status=200,body=CutoverReport),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),
    (status=409,body=ProblemDoc)))]
pub(super) async fn preview_cutover(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only("Request cutover")?;
    let server = state.engines.plex_server().map(|s| s.id());
    let portal = store::portal_policy(&state.pool, server).await?;
    let settings = approvals::settings(&state.pool).await?;
    let forwarding_permitted = crate::requests::connected::Delivery::new(
        &state.pool,
        &state.engines,
        state.config.sync.enabled,
    )
    .forwarding_permitted()
    .await?;
    let choices = targets::bindings(&state.pool).await?;
    let libraries = request_targets::list(&state, &caller).await?;
    let routes = choices
        .iter()
        .map(|b| route(b, &libraries, &settings))
        .collect();
    let impact: CutoverImpact = sqlx::query_as(concat!(
        include_str!("../../requests/connected/inbox.sql"),
        "\n",
        include_str!("cutover.sql")
    ))
    .bind(true)
    .bind(settings.revision)
    .bind(portal.revision)
    .fetch_one(&state.pool)
    .await?;
    let stable: bool = sqlx::query_scalar(
        "SELECT p.revision=$1 AND c.revision=$2 AND a.revision=$3 AND
            (SELECT array_agg(revision ORDER BY kind,is_4k) FROM request_targets)=$4
         FROM request_portal_policy p CROSS JOIN plex_connection c CROSS JOIN request_approval_current a",
    )
    .bind(portal.revision)
    .bind(portal.connection_revision)
    .bind(settings.revision)
    .bind(choices.iter().map(|c| c.revision).collect::<Vec<_>>())
    .fetch_one(&state.pool)
    .await?;
    if !stable
        || portal.household_rules != settings.enabled
        || libraries
            .iter()
            .any(|t| t.profile_hash != state.policy.current().hash)
    {
        return Ok(super::super::config::conflict_of(
            "Request settings changed",
            "Run the cutover check again.",
        ));
    }
    Ok(reply(CutoverReport {
        portal,
        portal_origin: origin(
            state.settings.text("portal.url").as_deref(),
            state.settings.text("general.url").as_deref(),
        ),
        forwarding_permitted,
        policy_revision: settings.revision,
        groups: settings.policy.groups.len(),
        exceptions: settings.policy.viewers.len(),
        routes,
        impact,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutover_does_not_offer_a_stale_pin_or_implicit_uhd() {
        let mut settings = ApprovalSettings {
            revision: 3,
            enabled: true,
            policy: RequestPolicy::default(),
        };
        let mut b = TargetBinding {
            kind: "movie".into(),
            is_4k: false,
            revision: 2,
            library: None,
            library_revision: None,
            profile_hash: None,
        };
        let target = |quality| RequestTarget {
            library: "film".into(),
            revision: 1,
            name: "Films".into(),
            kind: "movie".into(),
            profile: None,
            profile_hash: "hash".into(),
            quality: Some(quality),
            ready: true,
            problems: vec![],
        };
        let hd = route(&b, &[target(RequestQuality::Hd)], &settings);
        assert!(hd.ready && hd.offered && !hd.explicit);
        // One library that takes both stays the automatic one; a second library needs a choice.
        let both = [target(RequestQuality::Hd), target(RequestQuality::FourK)];
        assert!(route(&b, &both, &settings).ready);
        let mut second = target(RequestQuality::FourK);
        second.library = "film-4k".into();
        let two = [target(RequestQuality::Hd), second];
        assert!(!route(&b, &two, &settings).ready);
        b.library = Some("film".into());
        b.library_revision = Some(1);
        b.profile_hash = Some("hash".into());
        settings.enabled = false;
        let dormant = route(&b, &two, &settings);
        assert!(dormant.inactive_binding && !dormant.ready && !dormant.explicit && dormant.offered);
        let single = route(&b, &[target(RequestQuality::Hd)], &settings);
        assert!(single.inactive_binding && single.ready && !single.explicit);
        b.is_4k = true;
        let disabled = route(&b, &[target(RequestQuality::FourK)], &settings);
        assert!(!disabled.offered && !disabled.ready && !disabled.explicit);
        settings.enabled = true;
        b.library = None;
        b.library_revision = None;
        b.profile_hash = None;
        let selections = [target(RequestQuality::FourK)];
        assert!(!route(&b, &selections, &settings).offered);
        settings.policy.defaults.movies_4k = Some(RequestAction::Automatic);
        let uhd = route(&b, &selections, &settings);
        assert!(uhd.offered && !uhd.ready);
        b.library = Some("film".into());
        b.library_revision = Some(1);
        b.profile_hash = Some("old".into());
        assert!(!route(&b, &selections, &settings).ready);
        b.profile_hash = Some("hash".into());
        assert!(route(&b, &selections, &settings).ready);
    }

    #[test]
    fn only_a_separate_https_origin_is_a_portal_candidate() {
        let workspace = Some("https://owner.example.org");
        assert_eq!(
            origin(Some("https://requests.example.org/"), workspace).as_deref(),
            Some("https://requests.example.org")
        );
        for url in [
            "https://owner.example.org:8443",
            "https://OWNER.example.org.",
            "http://viewer.example.org",
            "https://invalid@viewer.example.org",
            "https://localhost",
            "https://127.1",
            "https://[::1]",
            "https://[::ffff:127.0.0.1]",
            "https://[::ffff:7f00:1]",
            "https://[::ffff:0:0]",
            "https://viewer.example.org/abc",
            "https://viewer.example.org/?private",
            "https://viewer.example.org/#private",
        ] {
            assert_eq!(origin(Some(url), workspace), None);
        }
    }
}
