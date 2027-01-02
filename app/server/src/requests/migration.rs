//! Offline import of a deliberately small Seerr export. No credentials, names,
//! email addresses, notification destinations or live service calls belong here.
//! Numeric flags follow Seerr server/lib/permissions.ts. The separate checks
//! mirror server/entity/MediaRequest.ts and User.getQuota in server/entity/User.ts.
use super::policy::{
    RequestAction as Action, RequestGroup, RequestPolicy, RequestQuota, RequestRuleset, ViewerRules,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

const ADMIN: u32 = 2;
const MANAGE_USERS: u32 = 8;
const MANAGE_REQUESTS: u32 = 16;
const REQUEST: u32 = 32;
const AUTO: u32 = 128;
const AUTO_MOVIES: u32 = 256;
const AUTO_SERIES: u32 = 512;
const UHD: u32 = 1024;
const UHD_MOVIES: u32 = 2048;
const UHD_SERIES: u32 = 4096;
const AUTO_UHD: u32 = 32768;
const AUTO_UHD_MOVIES: u32 = 65536;
const AUTO_UHD_SERIES: u32 = 131072;
const MOVIES: u32 = 262144;
const SERIES: u32 = 524288;
const ISSUE_FLAGS: u32 = 1048576 | 2097152 | 4194304;
const WATCHLIST_FLAGS: u32 = 8388608 | 16777216 | 33554432 | 134217728;
const REQUEST_FLAGS: u32 = REQUEST
    | MOVIES
    | SERIES
    | AUTO
    | AUTO_MOVIES
    | AUTO_SERIES
    | UHD
    | UHD_MOVIES
    | UHD_SERIES
    | AUTO_UHD
    | AUTO_UHD_MOVIES
    | AUTO_UHD_SERIES;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeerrQuota {
    pub quota_limit: u32,
    pub quota_days: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeerrDefaults {
    pub movie: SeerrQuota,
    pub tv: SeerrQuota,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeerrMember {
    /// Seerr's numeric user ID. Never use it as a Plex account number.
    pub id: i64,
    pub plex_id: Option<i64>,
    pub permissions: u32,
    pub movie_quota_limit: Option<u32>,
    pub movie_quota_days: Option<u16>,
    pub tv_quota_limit: Option<u32>,
    pub tv_quota_days: Option<u16>,
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub notifications: bool,
    #[serde(default)]
    pub watchlist: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeerrBridge {
    /// Zero means unlimited. Keep the legacy limit independently of rolling quotas.
    pub seasons_per_show: u16,
    /// List the Seerr user numbers explicitly exempt from the per-show limit.
    #[serde(default)]
    pub exempt_users: Vec<i64>,
    /// Approve eligible HD series requests after trimming, as a pending-request gate would.
    #[serde(default)]
    pub approve_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeerrExport {
    pub version: u16,
    pub default_permissions: u32,
    pub default_quotas: SeerrDefaults,
    pub users: Vec<SeerrMember>,
    pub bridge: Option<SeerrBridge>,
    /// Replace the household defaults for other admitted accounts too.
    #[serde(default)]
    pub use_defaults: bool,
    /// A deliberate list of existing personal settings to replace.
    #[serde(default)]
    pub replace: Vec<i64>,
    /// Approve what Seerr's administrators ask for at once, as Seerr does, 4K included. Without
    /// it their requests wait for the owner. Either way they get no right over Singularr.
    #[serde(default)]
    pub approve_admins: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Membership {
    New,
    Inherited,
    Individual,
    Shared,
    Blocked,
    Missing,
    Duplicate,
    Mismatch,
    ExistingPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrationMember {
    pub user: i64,
    pub account: Option<String>,
    pub membership: Membership,
    pub included: bool,
    pub group: Option<String>,
    pub unsupported_permissions: u32,
    pub issues: u32,
    pub watchlist: bool,
    pub notifications: bool,
    pub exempt: bool,
    /// Seerr's own permission check before the external season gate.
    pub seerr: RequestRuleset,
    /// Effective existing and proposed settings for this same identity.
    pub previous: RequestRuleset,
    pub proposed: RequestRuleset,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SeerrPlan {
    pub policy: RequestPolicy,
    pub members: Vec<MigrationMember>,
    pub warnings: BTreeSet<String>,
    pub blockers: BTreeSet<String>,
}

#[derive(Default)]
pub struct Accounts {
    pub mapped: BTreeMap<i64, Option<i64>>,
    pub sources: BTreeMap<i64, Membership>,
}

fn action(flags: u32, allowed: u32, automatic: u32) -> Action {
    if flags & ADMIN != 0 {
        Action::Automatic
    } else if flags & allowed == 0 {
        Action::Deny
    } else if flags & (automatic | MANAGE_REQUESTS) != 0 {
        Action::Automatic
    } else {
        Action::Review
    }
}
fn quota(
    default: &SeerrQuota,
    limit: Option<u32>,
    days: Option<u16>,
    bypass: bool,
) -> RequestQuota {
    let limit = if bypass {
        0
    } else {
        limit.unwrap_or(default.quota_limit)
    };
    let days = days.unwrap_or(default.quota_days);
    RequestQuota {
        limit,
        days: if days == 0 && limit == 0 { 7 } else { days },
    }
}

fn rules(export: &SeerrExport, user: Option<&SeerrMember>, exempt: bool) -> RequestRuleset {
    let flags = user.map_or(export.default_permissions, |u| u.permissions);
    let bypass = flags & (ADMIN | MANAGE_USERS) != 0;
    RequestRuleset {
        movies: Some(action(flags, REQUEST | MOVIES, AUTO | AUTO_MOVIES)),
        seasons: Some(action(flags, REQUEST | SERIES, AUTO | AUTO_SERIES)),
        movies_4k: Some(action(flags, UHD | UHD_MOVIES, AUTO_UHD | AUTO_UHD_MOVIES)),
        seasons_4k: Some(action(flags, UHD | UHD_SERIES, AUTO_UHD | AUTO_UHD_SERIES)),
        // Seerr has no separate exact episode grant.
        episodes: Some(Action::Deny),
        episodes_4k: Some(Action::Deny),
        movie_quota: Some(quota(
            &export.default_quotas.movie,
            user.and_then(|u| u.movie_quota_limit),
            user.and_then(|u| u.movie_quota_days),
            bypass,
        )),
        season_quota: Some(quota(
            &export.default_quotas.tv,
            user.and_then(|u| u.tv_quota_limit),
            user.and_then(|u| u.tv_quota_days),
            bypass,
        )),
        seasons_per_show_4k: Some(0),
        seasons_per_show: Some(
            if exempt || action(flags, REQUEST | SERIES, AUTO | AUTO_SERIES) != Action::Review {
                0
            } else {
                export.bridge.as_ref().map_or(0, |b| b.seasons_per_show)
            },
        ),
    }
}

fn restricted(
    mut rules: RequestRuleset,
    flags: u32,
    blocked: bool,
    automatic: bool,
    approve_admins: bool,
) -> RequestRuleset {
    if automatic && rules.seasons == Some(Action::Review) {
        rules.seasons = Some(Action::Automatic);
    }
    for action in [
        &mut rules.movies,
        &mut rules.seasons,
        &mut rules.movies_4k,
        &mut rules.seasons_4k,
    ] {
        if blocked {
            *action = Some(Action::Deny)
        } else if flags & ADMIN != 0 && !approve_admins {
            *action = Some(Action::Review)
        }
    }
    rules
}

fn resolve(policy: &RequestPolicy, person: Option<&ViewerRules>) -> RequestRuleset {
    let blank = RequestRuleset::default();
    let group = person
        .and_then(|v| v.group_id.as_deref())
        .and_then(|g| policy.groups.iter().find(|x| x.id == g))
        .map(|g| &g.rules)
        .unwrap_or(&blank);
    let p = person.map(|v| &v.rules).unwrap_or(&blank);
    let d = &policy.defaults;
    macro_rules! field {
        ($name:ident,$fallback:expr) => {
            p.$name.or(group.$name).or(d.$name).or(Some($fallback))
        };
    }
    let unlimited = RequestQuota { limit: 0, days: 7 };
    RequestRuleset {
        movies: field!(movies, Action::Review),
        seasons: field!(seasons, Action::Review),
        episodes: field!(episodes, Action::Review),
        movies_4k: field!(movies_4k, Action::Deny),
        seasons_4k: field!(seasons_4k, Action::Deny),
        episodes_4k: field!(episodes_4k, Action::Deny),
        movie_quota: field!(movie_quota, unlimited),
        season_quota: field!(season_quota, unlimited),
        seasons_per_show: field!(seasons_per_show, 2),
        seasons_per_show_4k: p
            .seasons_per_show_4k
            .or(p.seasons_per_show)
            .or(group.seasons_per_show_4k)
            .or(group.seasons_per_show)
            .or(d.seasons_per_show_4k)
            .or(d.seasons_per_show)
            .or(Some(2)),
    }
}

/// Resolve by the two immutable IDs. A name is never a fallback. Existing
/// personal overrides require explicit replacement even if the names agree.
pub fn preview(
    export: &SeerrExport,
    local: &RequestPolicy,
    accounts: &Accounts,
) -> Result<SeerrPlan, &'static str> {
    if export.version != 1 || export.users.is_empty() || export.users.len() > 10_000 {
        return Err("Use a version 1 export with 1 to 10,000 viewers.");
    }
    let mut plan = SeerrPlan {
        policy: local.clone(),
        members: Vec::new(),
        warnings: BTreeSet::new(),
        blockers: BTreeSet::new(),
    };
    let mut users = BTreeSet::new();
    let mut plex = BTreeSet::new();
    let mut duplicate = BTreeSet::new();
    for u in &export.users {
        if u.id <= 0 || !users.insert(u.id) {
            plan.blockers.insert("duplicateOrInvalidUser".into());
        }
        if let Some(id) = u.plex_id
            && !plex.insert(id)
        {
            duplicate.insert(id);
        }
    }
    let mut mirrored = BTreeMap::new();
    for (&id, &account) in &accounts.mapped {
        if let Some(account) = account
            && mirrored.insert(account, id).is_some()
        {
            duplicate.insert(account);
        }
    }
    if !duplicate.is_empty() {
        plan.blockers.insert("duplicatePlex".into());
    }
    let replace: BTreeSet<_> = export.replace.iter().copied().collect();
    if replace.len() != export.replace.len() || !replace.is_subset(&plex) {
        plan.blockers.insert("invalidReplacement".into());
    }
    let mut exemptions = BTreeSet::new();
    let automatic = export.bridge.as_ref().is_some_and(|b| b.approve_pending);
    if let Some(bridge) = &export.bridge {
        exemptions.extend(bridge.exempt_users.iter().copied());
        if bridge.seasons_per_show > 100
            || exemptions.len() != bridge.exempt_users.len()
            || !exemptions.is_subset(&users)
            || (automatic && bridge.seasons_per_show == 0)
        {
            plan.blockers
                .insert("invalidBridgeExemptionsOrLimit".into());
        }
        plan.warnings.insert("bridgeSeasonLimit".into());
        if automatic {
            plan.warnings.insert("approvePendingHdSeasons".into());
        }
    }
    if export.default_permissions & ADMIN != 0 && export.use_defaults {
        plan.blockers.insert("administratorDefaults".into());
    }
    if export.default_permissions & !REQUEST_FLAGS != 0 {
        plan.warnings.insert("otherDefaultPermissions".into());
    }
    let defaults = restricted(
        rules(export, None, false),
        export.default_permissions,
        false,
        automatic,
        false,
    );
    if export.use_defaults {
        plan.warnings.insert("replaceHouseholdDefaults".into());
        plan.policy.defaults = defaults.clone();
    }
    let group = "seerr-viewers";
    let current = local.groups.iter().find(|g| g.id == group);
    let shared = current.is_none_or(|g| g.rules == defaults)
        && (current.is_some()
            || (local.groups.len() < 100
                && !local
                    .groups
                    .iter()
                    .any(|g| g.name.eq_ignore_ascii_case("Seerr viewers"))
                && !local
                    .viewers
                    .iter()
                    .any(|v| v.group_id.as_deref() == Some(group))));
    let mut needs_group = false;
    let mut viewers: BTreeMap<_, _> = local
        .viewers
        .iter()
        .map(|v| (v.plex_account_id.clone(), v.clone()))
        .collect();
    for user in &export.users {
        let id = user.plex_id.filter(|v| *v > 0);
        let account = id.map(|v| v.to_string());
        let key = account.as_deref().unwrap_or_default();
        let mut membership = match id {
            None => Membership::Missing,
            Some(a) if duplicate.contains(&a) => Membership::Duplicate,
            Some(a)
                if accounts.mapped.get(&user.id).is_some_and(|v| *v != Some(a))
                    || mirrored.get(&a).is_some_and(|v| *v != user.id) =>
            {
                Membership::Mismatch
            }
            Some(a) => accounts.sources.get(&a).cloned().unwrap_or(Membership::New),
        };
        let blocked = membership == Membership::Blocked || user.blocked;
        if user.blocked
            && id.is_some()
            && !matches!(membership, Membership::Duplicate | Membership::Mismatch)
        {
            membership = Membership::Blocked;
        }
        if membership == Membership::Mismatch {
            plan.blockers.insert("identityMismatch".into());
        }
        if membership == Membership::Missing {
            plan.warnings.insert("skipUnlinked".into());
        }
        if membership == Membership::Inherited {
            plan.warnings
                .insert("retainInheritedAccessSeparately".into());
        }
        if matches!(membership, Membership::New | Membership::Shared) {
            plan.warnings.insert("verifyPlexAdmission".into());
        }
        if blocked {
            plan.warnings.insert("blockedViewer".into());
        }
        if user.permissions & ADMIN != 0 {
            plan.warnings.insert(
                if export.approve_admins {
                    "administratorsApproved"
                } else {
                    "administratorsRequireReview"
                }
                .into(),
            );
        }
        let unsupported = user.permissions & !REQUEST_FLAGS;
        if unsupported != 0 {
            plan.warnings.insert("unsupportedPermissions".into());
        }
        if user.watchlist || user.permissions & WATCHLIST_FLAGS != 0 {
            plan.warnings.insert("reviewWatchlists".into());
        }
        if user.notifications {
            plan.warnings.insert("verifyRecipientsAgain".into());
        }
        if user.permissions & ISSUE_FLAGS != 0 {
            plan.warnings.insert("reviewIssueAccess".into());
        }
        let exempt = exemptions.contains(&user.id);
        let mut seerr = rules(export, Some(user), exempt);
        let rules = restricted(
            seerr.clone(),
            user.permissions,
            blocked,
            automatic,
            export.approve_admins,
        );
        seerr.seasons_per_show = Some(0);
        let previous = resolve(local, viewers.get(key));
        let mut included = !matches!(
            membership,
            Membership::Missing | Membership::Duplicate | Membership::Mismatch
        );
        if included && viewers.contains_key(key) && !id.is_some_and(|a| replace.contains(&a)) {
            plan.warnings.insert("keepPersonalSettings".into());
            if !blocked {
                membership = Membership::ExistingPolicy
            } else if user.blocked
                && viewers.get(key).is_some_and(|v| {
                    let r = &v.rules;
                    [
                        r.movies,
                        r.movies_4k,
                        r.seasons,
                        r.seasons_4k,
                        r.episodes,
                        r.episodes_4k,
                    ]
                    .iter()
                    .any(|a| *a != Some(Action::Deny))
                })
            {
                plan.blockers.insert("blockedViewerHasLocalRules".into());
            }
            included = false;
        }
        let mut assignment = None;
        if included {
            // Share the common policy without granting group membership to exceptions.
            let personal =
                if shared && rules == defaults && !blocked && user.permissions & ADMIN == 0 {
                    assignment = Some(group.to_string());
                    needs_group = true;
                    RequestRuleset::default()
                } else {
                    rules
                };
            viewers.insert(
                key.to_string(),
                ViewerRules {
                    plex_account_id: key.to_string(),
                    group_id: assignment.clone(),
                    rules: personal,
                },
            );
        }
        plan.members.push(MigrationMember {
            user: user.id,
            account: account.clone(),
            membership,
            included,
            group: assignment,
            unsupported_permissions: unsupported,
            issues: user.permissions & ISSUE_FLAGS,
            watchlist: user.watchlist,
            notifications: user.notifications,
            exempt,
            seerr,
            previous,
            proposed: RequestRuleset::default(),
        });
    }
    if needs_group && current.is_none() {
        plan.policy.groups.push(RequestGroup {
            id: group.into(),
            name: "Seerr viewers".into(),
            rules: defaults,
        });
    }
    for m in &mut plan.members {
        m.proposed = resolve(
            &plan.policy,
            m.account.as_ref().and_then(|k| viewers.get(k)),
        );
    }
    plan.policy.viewers = viewers.into_values().collect();
    plan.warnings.insert("exactEpisodesOff".into());
    if !plan.members.iter().any(|m| m.included) {
        plan.blockers.insert("noMappedAccounts".into());
    }
    if plan.policy.validate().is_err() {
        plan.blockers.insert("unsupportedPolicy".into());
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn sample() -> SeerrExport {
        serde_json::from_value(json!({
            "version":1,"defaultPermissions":288,
            "defaultQuotas":{"movie":{"quotaLimit":0,"quotaDays":7},"tv":{"quotaLimit":5,"quotaDays":7}},
            "bridge":{"seasonsPerShow":2,"exemptUsers":[8]},
            "users":[
                {"id":7,"plexId":101,"permissions":288},
                {"id":8,"plexId":102,"permissions":2},
                {"id":9,"plexId":103,"permissions":(1048576|UHD_SERIES|AUTO_UHD_SERIES|MOVIES),"movieQuotaLimit":3,"tvQuotaLimit":0},
                {"id":10,"plexId":104,"permissions":288,"blocked":true}
            ]
        })).unwrap()
    }
    #[test]
    fn seerr_migration_blocks_must_survive_later_sign_in() {
        let mut input = sample();
        let local = preview(&input, &RequestPolicy::default(), &Accounts::default())
            .unwrap()
            .policy;
        input.users[0].blocked = true;
        let accounts = Accounts {
            sources: BTreeMap::from([(101, Membership::Blocked)]),
            ..Default::default()
        };
        let p = preview(&input, &local, &accounts).unwrap();
        assert!(p.blockers.contains("blockedViewerHasLocalRules"));
        input.replace = vec![101];
        let p = preview(&input, &local, &accounts).unwrap();
        assert!(p.blockers.is_empty());
        let scenario=serde_json::from_value(json!({"plexAccountId":"101","admission":"individual","media":"movie","quality":"hd","at":"2026-01-05T00:00:00Z"})).unwrap();
        assert_eq!(p.policy.decide(&scenario).unwrap().action, Action::Deny);
    }
    #[test]
    fn seerr_migration_trims_only_pending_hd_seasons() {
        let mut input = sample();
        input.bridge.as_mut().unwrap().approve_pending = true;
        input.users[0].permissions = REQUEST | UHD_SERIES;
        input.users[1].permissions = REQUEST;
        input.users[2].permissions = REQUEST | AUTO_SERIES;
        let p = preview(&input, &RequestPolicy::default(), &Accounts::default()).unwrap();
        for (account, quality, keep) in [
            ("101", "hd", vec![1, 2]),
            ("101", "4k", vec![1, 2, 3]),
            ("102", "hd", vec![1, 2, 3]),
            ("103", "hd", vec![1, 2, 3]),
        ] {
            let scenario=serde_json::from_value(json!({"plexAccountId":account,"admission":"individual","media":"seasons","quality":quality,"seasons":[1,2,3],"at":"2026-01-05T00:00:00Z"})).unwrap();
            assert_eq!(p.policy.decide(&scenario).unwrap().kept_seasons, keep);
        }
    }
    #[test]
    fn seerr_migration_can_reproduce_only_the_hd_series_gate() {
        let mut input = sample();
        input.bridge.as_mut().unwrap().approve_pending = true;
        input.users[0].permissions = REQUEST | UHD_SERIES;
        let p = preview(&input, &RequestPolicy::default(), &Accounts::default()).unwrap();
        assert!(p.warnings.contains("approvePendingHdSeasons"));
        assert_eq!(p.members[0].seerr.seasons, Some(Action::Review));
        assert_eq!(p.members[0].proposed.seasons, Some(Action::Automatic));
        assert_eq!(p.members[0].proposed.seasons_4k, Some(Action::Review));
        assert_eq!(p.members[0].proposed.movies, Some(Action::Review));
        assert_eq!(p.members[1].proposed.seasons, Some(Action::Review));
        assert_eq!(p.members[2].proposed.seasons, Some(Action::Deny));
        assert_eq!(p.members[3].proposed.seasons, Some(Action::Deny));
        input.bridge.as_mut().unwrap().seasons_per_show = 0;
        assert!(
            !preview(&input, &RequestPolicy::default(), &Accounts::default())
                .unwrap()
                .blockers
                .is_empty()
        );
    }
    #[test]
    fn seerr_migration_approves_administrators_only_when_asked() {
        let mut input = sample();
        input.approve_admins = true;
        let p = preview(&input, &RequestPolicy::default(), &Accounts::default()).unwrap();
        assert!(p.warnings.contains("administratorsApproved"));
        assert!(!p.warnings.contains("administratorsRequireReview"));
        let admin = &p.members[1].proposed;
        assert_eq!(admin.movies, Some(Action::Automatic));
        assert_eq!(admin.seasons_4k, Some(Action::Automatic));
        assert_eq!(admin.seasons_per_show, Some(0));
        // Nobody else gains by it, and a blocked administrator stays blocked.
        assert_eq!(p.members[0].proposed.seasons, Some(Action::Review));
        input.users[1].blocked = true;
        let p = preview(&input, &RequestPolicy::default(), &Accounts::default()).unwrap();
        assert_eq!(p.members[1].proposed.movies, Some(Action::Deny));
    }
    #[test]
    fn seerr_migration_maps_permissions_and_preserves_exceptions() {
        let plan = preview(&sample(), &RequestPolicy::default(), &Accounts::default()).unwrap();
        assert!(plan.blockers.is_empty());
        let [friend, admin, other, blocked] = plan.members.as_slice() else {
            panic!()
        };
        assert_eq!(friend.group.as_deref(), Some("seerr-viewers"));
        assert_eq!(friend.proposed.movies, Some(Action::Automatic));
        assert_eq!(friend.proposed.seasons, Some(Action::Review));
        assert_eq!(friend.proposed.seasons_per_show, Some(2));
        assert_eq!(friend.proposed.episodes, Some(Action::Deny));
        assert_eq!(friend.proposed.movies_4k, Some(Action::Deny));
        assert_eq!(admin.seerr.movies, Some(Action::Automatic));
        assert_eq!(admin.proposed.movies, Some(Action::Review));
        assert!(admin.exempt);
        assert_eq!(admin.proposed.seasons_per_show, Some(0));
        assert_eq!(other.proposed.movies, Some(Action::Review));
        assert_eq!(other.proposed.seasons, Some(Action::Deny));
        assert_eq!(other.proposed.seasons_4k, Some(Action::Automatic));
        assert_eq!(
            other.proposed.movie_quota,
            Some(RequestQuota { limit: 3, days: 7 })
        );
        assert_eq!(
            other.proposed.season_quota,
            Some(RequestQuota { limit: 0, days: 7 })
        );
        assert_eq!(other.issues, 1048576);
        assert_eq!(blocked.proposed.movies, Some(Action::Deny));
        assert_eq!(plan.policy.defaults, RequestRuleset::default());
    }
    #[test]
    fn seerr_migration_refuses_ambiguous_identity_credentials_and_unsafe_defaults() {
        let mut input = sample();
        let mut raw = serde_json::to_value(&input).unwrap();
        raw["users"][0]["apiKey"] = json!("not accepted");
        assert!(serde_json::from_value::<SeerrExport>(raw).is_err());
        let accounts = Accounts {
            mapped: BTreeMap::from([(7, Some(999))]),
            ..Default::default()
        };
        input.users[1].plex_id = Some(103);
        input.users[3].plex_id = None;
        input.use_defaults = true;
        input.default_permissions = ADMIN;
        let plan = preview(&input, &RequestPolicy::default(), &accounts).unwrap();
        for b in [
            "identityMismatch",
            "duplicatePlex",
            "administratorDefaults",
            "noMappedAccounts",
        ] {
            assert!(plan.blockers.contains(b), "{b}");
        }
        assert!(plan.warnings.contains("skipUnlinked"));
    }
    #[test]
    fn seerr_migration_does_not_give_request_rights_to_an_auto_approval_flag() {
        let mut input = sample();
        input.users[0].permissions = AUTO | AUTO_UHD | MANAGE_REQUESTS;
        let p = preview(&input, &RequestPolicy::default(), &Accounts::default()).unwrap();
        assert_eq!(p.members[0].proposed.movies, Some(Action::Deny));
        assert_eq!(p.members[0].proposed.seasons_4k, Some(Action::Deny));
        input.users[0].permissions = REQUEST;
        let kept = preview(&input, &p.policy, &Accounts::default()).unwrap();
        assert_eq!(kept.members[0].membership, Membership::ExistingPolicy);
        assert_eq!(kept.members[0].proposed.movies, Some(Action::Deny));
        input.replace = vec![101];
        assert_eq!(
            preview(&input, &p.policy, &Accounts::default())
                .unwrap()
                .members[0]
                .proposed
                .movies,
            Some(Action::Review)
        );
    }
}
