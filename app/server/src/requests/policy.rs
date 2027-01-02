//! Household policy decisions. No sessions, database access, outbound calls or wall clock.
//! Preview supplies fictional facts. A worker must derive admission, reservations, usage and
//! the decision time itself under the viewer lock. A policy can never admit a viewer.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use utoipa::ToSchema;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum RequestAction {
    Review,
    Automatic,
    Deny,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum RequestMedia {
    Movie,
    Seasons,
    Episode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
pub enum RequestQuality {
    #[serde(rename = "hd")]
    Hd,
    #[serde(rename = "4k")]
    FourK,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ViewerAdmission {
    Individual,
    PlexShare,
    Blocked,
    Unverified,
    Seerr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestQuota {
    /// Zero means unlimited. A quota counts movies or newly reserved seasons.
    #[schema(maximum = 10000)]
    pub limit: u32,
    /// Rolling days of 24 hours each.
    #[schema(minimum = 1, maximum = 365)]
    pub days: u16,
}

/// Omitted fields inherit. A 4K action is independent of the HD action.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestRuleset {
    pub movies: Option<RequestAction>,
    pub seasons: Option<RequestAction>,
    pub episodes: Option<RequestAction>,
    pub movies_4k: Option<RequestAction>,
    pub seasons_4k: Option<RequestAction>,
    pub episodes_4k: Option<RequestAction>,
    pub movie_quota: Option<RequestQuota>,
    pub season_quota: Option<RequestQuota>,
    /// Zero explicitly removes the per-show limit, independently of rolling quotas.
    #[schema(maximum = 100)]
    pub seasons_per_show: Option<u16>,
    /// Override the per-show cap for 4K on this layer. Omission uses its regular cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(maximum = 100)]
    pub seasons_per_show_4k: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestGroup {
    /// Stable ASCII identifier. Renaming a group leaves its assignments intact.
    pub id: String,
    pub name: String,
    pub rules: RequestRuleset,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewerRules {
    /// Canonical positive decimal ID, never a display name or a Seerr user number.
    pub plex_account_id: String,
    /// A viewer has at most one group. Individual fields take precedence.
    pub group_id: Option<String>,
    pub rules: RequestRuleset,
}

/// Defaults apply to newly admitted viewers as well as those without a personal assignment.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestPolicy {
    pub defaults: RequestRuleset,
    #[serde(default)]
    pub groups: Vec<RequestGroup>,
    #[serde(default)]
    pub viewers: Vec<ViewerRules>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaCharge {
    pub at: DateTime<Utc>,
    #[schema(minimum = 1, maximum = 100)]
    pub units: u16,
}

/// Facts for one authenticated account. All quantities are scoped to that account.
/// In a simulation these are examples, never evidence of permission to act.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestScenario {
    pub plex_account_id: String,
    pub admission: ViewerAdmission,
    pub media: RequestMedia,
    pub quality: RequestQuality,
    /// Empty for a movie. For an episode, exactly one season, including zero for a special.
    #[serde(default)]
    pub seasons: Vec<i32>,
    pub episode_number: Option<i32>,
    /// Already held seasons of this show for the requested quality.
    #[serde(default)]
    pub held_seasons: Vec<i32>,
    /// Earlier movie charges for movies or season charges for TV, across titles and qualities.
    #[serde(default)]
    pub usage: Vec<QuotaCharge>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestSimulation {
    pub policy: RequestPolicy,
    pub scenario: RequestScenario,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolicySource {
    BuiltIn,
    Default,
    Group,
    Viewer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum RequestVerdict {
    Automatic,
    Review,
    Decline,
    /// Outside this policy. This does not guarantee support or forwarding by Seerr.
    External,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolicyReason {
    Blocked,
    AdmissionRequired,
    SeerrManaged,
    Disabled,
    AlreadyHeld,
    ImportedReservation,
    SeasonLimit,
    RollingLimit,
    SameSeason,
    ManualReview,
    EditionReview,
    AutomaticApproval,
}

/// Counters describe the rolling window immediately before the request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestDecision {
    pub verdict: RequestVerdict,
    pub reasons: Vec<PolicyReason>,
    pub action: RequestAction,
    pub action_source: PolicySource,
    pub group_id: Option<String>,
    pub quota: RequestQuota,
    pub quota_source: PolicySource,
    pub seasons_per_show: u16,
    pub season_limit_source: PolicySource,
    pub used: u32,
    /// Null for an unlimited quota. Includes only charges still active at the decision time.
    pub remaining_before: Option<u32>,
    pub remaining_after: Option<u32>,
    /// First expiry including the projected charge. Does not release the per-show reservation.
    pub next_expiry: Option<DateTime<Utc>>,
    pub charge: u32,
    pub held_seasons: Vec<i32>,
    pub kept_seasons: Vec<i32>,
    pub declined_seasons: Vec<i32>,
    pub episode_number: Option<i32>,
}

fn valid_account(id: &str) -> bool {
    id.parse::<i64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
}

impl RequestRuleset {
    fn validate(&self) -> Result<(), &'static str> {
        if self.seasons_per_show.is_some_and(|n| n > 100)
            || self.seasons_per_show_4k.is_some_and(|n| n > 100)
        {
            return Err("Choose a season limit between 0 and 100.");
        }
        for q in [self.movie_quota, self.season_quota].into_iter().flatten() {
            if !(1..=365).contains(&q.days) || q.limit > 10_000 {
                return Err("Use 1 to 365 days and a quota from 0 to 10,000.");
            }
        }
        Ok(())
    }
    fn action(&self, media: RequestMedia, quality: RequestQuality) -> Option<RequestAction> {
        match (media, quality) {
            (RequestMedia::Movie, RequestQuality::Hd) => self.movies,
            (RequestMedia::Seasons, RequestQuality::Hd) => self.seasons,
            (RequestMedia::Episode, RequestQuality::Hd) => self.episodes,
            (RequestMedia::Movie, RequestQuality::FourK) => self.movies_4k,
            (RequestMedia::Seasons, RequestQuality::FourK) => self.seasons_4k,
            (RequestMedia::Episode, RequestQuality::FourK) => self.episodes_4k,
        }
    }
}

/// Who may ask for a 4K copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FourKReach {
    Everyone,
    /// Only a group or a person with rules of their own.
    Some,
    Nobody,
}

impl RequestRuleset {
    fn offers_4k(&self) -> bool {
        [self.movies_4k, self.seasons_4k, self.episodes_4k]
            .into_iter()
            .flatten()
            .any(|a| a != RequestAction::Deny)
    }
}

impl RequestPolicy {
    /// Who may ask for 4K. A choice nobody made denies it.
    pub fn four_k(&self) -> FourKReach {
        if self.defaults.offers_4k() {
            return FourKReach::Everyone;
        }
        let some = self.groups.iter().any(|g| g.rules.offers_4k())
            || self.viewers.iter().any(|v| v.rules.offers_4k());
        if some {
            FourKReach::Some
        } else {
            FourKReach::Nobody
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.groups.len() > 100 || self.viewers.len() > 10_000 {
            return Err("A policy supports up to 100 groups and 10,000 viewer settings.");
        }
        self.defaults.validate()?;
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for g in &self.groups {
            if g.id.is_empty()
                || g.id.len() > 64
                || !g
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                || !ids.insert(g.id.as_str())
            {
                return Err(
                    "Use a unique group ID of up to 64 letters, digits, underscores or hyphens.",
                );
            }
            if g.name.trim().is_empty()
                || g.name.trim() != g.name
                || g.name.chars().count() > 80
                || g.name.chars().any(char::is_control)
                || !names.insert(g.name.to_lowercase())
            {
                return Err(
                    "Use a unique group name of 1 to 80 characters without surrounding spaces.",
                );
            }
            g.rules.validate()?;
        }
        let mut viewers = BTreeSet::new();
        for v in &self.viewers {
            if !valid_account(&v.plex_account_id) || !viewers.insert(v.plex_account_id.as_str()) {
                return Err("Each viewer needs one unique, positive Plex account ID.");
            }
            if v.group_id.as_deref().is_some_and(|key| !ids.contains(key)) {
                return Err("Assign the viewer to an existing group or remove the assignment.");
            }
            v.rules.validate()?;
        }
        Ok(())
    }
}

impl RequestScenario {
    fn validate(&self) -> Result<(), &'static str> {
        if !valid_account(&self.plex_account_id) {
            return Err("Use a positive Plex account ID.");
        }
        let valid_scope = match self.media {
            RequestMedia::Movie => {
                self.seasons.is_empty()
                    && self.held_seasons.is_empty()
                    && self.episode_number.is_none()
            }
            RequestMedia::Seasons => {
                !self.seasons.is_empty()
                    && !self.seasons.contains(&0)
                    && self.episode_number.is_none()
            }
            RequestMedia::Episode => {
                self.seasons.len() == 1
                    && self
                        .episode_number
                        .is_some_and(|n| (1..=100_000).contains(&n))
            }
        };
        if !valid_scope
            || self.seasons.len() > 100
            || self
                .seasons
                .iter()
                .chain(&self.held_seasons)
                .any(|n| !(0..=10_000).contains(n))
        {
            return Err(
                "Check the media type, seasons and episode number. Request specials one episode at a time.",
            );
        }
        if self.usage.iter().any(|c| {
            !(1..=100).contains(&c.units)
                || c.at > self.at
                || (self.media == RequestMedia::Movie && c.units != 1)
        }) {
            return Err("Use earlier charges of one movie or 1 to 100 seasons.");
        }
        Ok(())
    }
}

struct Layers<'a> {
    personal: Option<&'a RequestRuleset>,
    group: Option<&'a RequestRuleset>,
    defaults: &'a RequestRuleset,
}

impl Layers<'_> {
    fn lookup<T>(
        &self,
        pick: impl Fn(&RequestRuleset) -> Option<T>,
        fallback: T,
    ) -> (T, PolicySource) {
        for (rules, source) in [
            (self.personal, PolicySource::Viewer),
            (self.group, PolicySource::Group),
            (Some(self.defaults), PolicySource::Default),
        ] {
            if let Some(value) = rules.and_then(&pick) {
                return (value, source);
            }
        }
        (fallback, PolicySource::BuiltIn)
    }
}

impl RequestPolicy {
    /// Resolve every field independently. Admission is a prerequisite even for exceptions.
    pub fn decide(&self, s: &RequestScenario) -> Result<RequestDecision, &'static str> {
        self.validate()?;
        s.validate()?;
        let viewer = self
            .viewers
            .iter()
            .find(|v| v.plex_account_id == s.plex_account_id);
        let group_id = viewer.and_then(|v| v.group_id.clone());
        let group = group_id
            .as_ref()
            .and_then(|key| self.groups.iter().find(|g| g.id == *key));
        let layers = Layers {
            personal: viewer.map(|v| &v.rules),
            group: group.map(|g| &g.rules),
            defaults: &self.defaults,
        };
        let movie = s.media == RequestMedia::Movie;
        let (action, action_source) = layers.lookup(
            |r| r.action(s.media, s.quality),
            if s.quality == RequestQuality::Hd {
                RequestAction::Review
            } else {
                RequestAction::Deny
            },
        );
        let (quota, quota_source) = layers.lookup(
            |r| if movie { r.movie_quota } else { r.season_quota },
            RequestQuota { limit: 0, days: 7 },
        );
        let (seasons_per_show, season_limit_source) = layers.lookup(
            |r| {
                if s.quality == RequestQuality::FourK {
                    r.seasons_per_show_4k.or(r.seasons_per_show)
                } else {
                    r.seasons_per_show
                }
            },
            2,
        );
        let mut used = 0u32;
        let mut next_expiry = None;
        for c in &s.usage {
            let expires =
                c.at.checked_add_signed(Duration::days(i64::from(quota.days)))
                    .ok_or("Choose a date within the supported quota window.")?;
            if expires > s.at {
                used = used
                    .checked_add(u32::from(c.units))
                    .ok_or("Usage exceeds the supported range.")?;
                next_expiry =
                    Some(next_expiry.map_or(expires, |prev: DateTime<Utc>| prev.min(expires)));
            }
        }
        let remaining = (quota.limit != 0).then(|| quota.limit.saturating_sub(used));
        let held: BTreeSet<_> = s.held_seasons.iter().copied().collect();
        let asked: BTreeSet<_> = s.seasons.iter().copied().collect();
        let mut d = RequestDecision {
            verdict: RequestVerdict::Decline,
            reasons: Vec::new(),
            action,
            action_source,
            group_id,
            quota,
            quota_source,
            seasons_per_show,
            season_limit_source,
            used,
            remaining_before: remaining,
            remaining_after: remaining,
            next_expiry,
            charge: 0,
            held_seasons: held.iter().copied().collect(),
            kept_seasons: Vec::new(),
            declined_seasons: asked.iter().copied().collect(),
            episode_number: s.episode_number,
        };
        match s.admission {
            ViewerAdmission::Blocked => d.reasons.push(PolicyReason::Blocked),
            ViewerAdmission::Unverified => d.reasons.push(PolicyReason::AdmissionRequired),
            ViewerAdmission::Seerr => {
                d.verdict = RequestVerdict::External;
                d.declined_seasons.clear();
                d.reasons.push(PolicyReason::SeerrManaged)
            }
            _ if action == RequestAction::Deny => d.reasons.push(PolicyReason::Disabled),
            ViewerAdmission::Individual | ViewerAdmission::PlexShare => {}
        }
        if !d.reasons.is_empty() {
            return Ok(d);
        }
        if movie {
            if remaining == Some(0) {
                d.reasons.push(PolicyReason::RollingLimit);
                return Ok(d);
            }
            d.charge = 1;
        } else if s.media == RequestMedia::Episode && held.contains(&s.seasons[0]) {
            // A second episode of the same reserved season costs no additional season.
            d.kept_seasons = std::mem::take(&mut d.declined_seasons);
            d.reasons.push(PolicyReason::SameSeason);
        } else {
            let available: Vec<_> = asked.difference(&held).copied().collect();
            if available.len() < asked.len() {
                d.reasons.push(PolicyReason::AlreadyHeld)
            }
            let seats = if seasons_per_show == 0 {
                usize::MAX
            } else {
                usize::from(seasons_per_show).saturating_sub(held.len())
            };
            let credits = remaining.map_or(usize::MAX, |n| n as usize);
            if available.len() > seats {
                d.reasons.push(PolicyReason::SeasonLimit)
            }
            if available.len() > credits {
                d.reasons.push(PolicyReason::RollingLimit)
            }
            d.kept_seasons = available.into_iter().take(seats.min(credits)).collect();
            if d.kept_seasons.is_empty() {
                return Ok(d);
            }
            d.declined_seasons
                .retain(|n| d.kept_seasons.binary_search(n).is_err());
            d.charge = d.kept_seasons.len() as u32;
        }
        d.remaining_after = remaining.map(|n| n.saturating_sub(d.charge));
        if d.charge > 0 && d.next_expiry.is_none() {
            d.next_expiry = Some(
                s.at.checked_add_signed(Duration::days(i64::from(quota.days)))
                    .ok_or("Choose a date within the supported quota window.")?,
            );
        }
        d.verdict = match action {
            RequestAction::Automatic => {
                d.reasons.push(PolicyReason::AutomaticApproval);
                RequestVerdict::Automatic
            }
            RequestAction::Review => {
                d.reasons.push(PolicyReason::ManualReview);
                RequestVerdict::Review
            }
            RequestAction::Deny => unreachable!("denied before reservation"),
        };
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scenario() -> RequestScenario {
        serde_json::from_value(
            json!({"plexAccountId":"101","admission":"plexShare","media":"seasons",
            "quality":"hd","seasons":[5,2,3,2,1,4],"at":"2026-01-08T10:00:00Z"}),
        )
        .unwrap()
    }

    fn policy() -> RequestPolicy {
        serde_json::from_value(
            json!({"defaults":{"movies":"automatic","seasons":"automatic",
            "episodes":"review","seasonsPerShow":2}}),
        )
        .unwrap()
    }

    #[test]
    fn five_seasons_are_trimmed_then_declined_when_the_show_is_full() {
        let mut s = scenario();
        let p = policy();
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Automatic);
        assert_eq!(d.kept_seasons, [1, 2]);
        assert_eq!(d.declined_seasons, [3, 4, 5]);
        assert_eq!(d.charge, 2);
        assert_eq!(
            d.reasons,
            [PolicyReason::SeasonLimit, PolicyReason::AutomaticApproval]
        );
        s.held_seasons = vec![1, 1];
        let d = p.decide(&s).unwrap();
        assert_eq!(d.kept_seasons, [2]);
        assert_eq!(d.declined_seasons, [1, 3, 4, 5]);
        assert_eq!(d.reasons[0], PolicyReason::AlreadyHeld);
        s.held_seasons = vec![2, 1];
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Decline);
        assert_eq!(d.charge, 0);
        assert_eq!(d.declined_seasons, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn resolved_fields_have_distinct_sources_and_never_grant_admission() {
        let p:RequestPolicy=serde_json::from_value(json!({
          "defaults":{"seasons":"review","seasonsPerShow":1,"seasonQuota":{"limit":5,"days":7}},
          "groups":[{"id":"trusted","name":"Trusted","rules":{"seasons":"automatic","seasonsPerShow":2}}],
          "viewers":[{"plexAccountId":"101","groupId":"trusted","rules":{"seasonsPerShow":0}}]
        })).unwrap();
        let mut s = scenario();
        let d = p.decide(&s).unwrap();
        assert_eq!(d.charge, 5);
        assert_eq!(d.remaining_after, Some(0));
        assert_eq!(d.next_expiry, Some(s.at + Duration::days(7)));
        assert_eq!(d.action_source, PolicySource::Group);
        assert_eq!(d.quota_source, PolicySource::Default);
        assert_eq!(d.season_limit_source, PolicySource::Viewer);
        for (admission, reason) in [
            (ViewerAdmission::Blocked, PolicyReason::Blocked),
            (ViewerAdmission::Unverified, PolicyReason::AdmissionRequired),
            (ViewerAdmission::Seerr, PolicyReason::SeerrManaged),
        ] {
            s.admission = admission;
            let d = p.decide(&s).unwrap();
            assert_eq!(d.charge, 0);
            assert!(d.kept_seasons.is_empty());
            assert_eq!(d.reasons, [reason]);
            assert_eq!(
                d.verdict,
                if admission == ViewerAdmission::Seerr {
                    RequestVerdict::External
                } else {
                    RequestVerdict::Decline
                }
            );
        }
        s.plex_account_id = "102".into();
        s.admission = ViewerAdmission::Individual;
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Review);
        assert_eq!(d.kept_seasons, [1]);
    }

    #[test]
    fn who_may_ask_for_4k_counts_everyone_then_people_with_their_own_rules() {
        let mut p = policy();
        p.defaults.movies = Some(RequestAction::Automatic);
        assert_eq!(p.four_k(), FourKReach::Nobody);
        p.defaults.movies_4k = Some(RequestAction::Deny);
        assert_eq!(p.four_k(), FourKReach::Nobody);
        p.viewers.push(ViewerRules {
            plex_account_id: "77".into(),
            group_id: None,
            rules: RequestRuleset {
                movies_4k: Some(RequestAction::Automatic),
                ..Default::default()
            },
        });
        assert_eq!(p.four_k(), FourKReach::Some);
        p.defaults.episodes_4k = Some(RequestAction::Review);
        assert_eq!(p.four_k(), FourKReach::Everyone);
    }

    #[test]
    fn four_k_and_episode_choices_do_not_inherit_hd_or_full_season_approval() {
        let mut s = scenario();
        let mut p = policy();
        s.quality = RequestQuality::FourK;
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Decline);
        assert_eq!(d.action_source, PolicySource::BuiltIn);
        p.defaults.seasons_4k = Some(RequestAction::Automatic);
        assert_eq!(p.decide(&s).unwrap().verdict, RequestVerdict::Automatic);
        s.media = RequestMedia::Episode;
        s.seasons = vec![0];
        s.episode_number = Some(4);
        assert_eq!(p.decide(&s).unwrap().verdict, RequestVerdict::Decline);
        s.quality = RequestQuality::Hd;
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Review);
        assert_eq!(d.episode_number, Some(4));
        assert_eq!(d.kept_seasons, [0]);
        assert_eq!(d.charge, 1);
    }

    #[test]
    fn rolling_window_is_exclusive_at_expiry_and_never_double_charges_an_episode() {
        let mut s = scenario();
        let mut p = policy();
        p.defaults.season_quota = Some(RequestQuota { limit: 3, days: 7 });
        s.usage = vec![
            QuotaCharge {
                at: s.at - Duration::days(7),
                units: 4,
            },
            QuotaCharge {
                at: s.at - Duration::days(7) + Duration::seconds(1),
                units: 2,
            },
        ];
        let d = p.decide(&s).unwrap();
        assert_eq!(d.used, 2);
        assert_eq!(d.kept_seasons, [1]);
        assert_eq!(d.remaining_before, Some(1));
        assert_eq!(d.next_expiry, Some(s.at + Duration::seconds(1)));
        assert!(d.reasons.contains(&PolicyReason::RollingLimit));
        s.usage.push(QuotaCharge { at: s.at, units: 1 });
        assert_eq!(p.decide(&s).unwrap().verdict, RequestVerdict::Decline);
        s.held_seasons = vec![1, 2];
        s.media = RequestMedia::Episode;
        s.seasons = vec![1];
        s.episode_number = Some(7);
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Review);
        assert_eq!(d.charge, 0);
        assert_eq!(d.reasons[0], PolicyReason::SameSeason);
    }

    #[test]
    fn movies_have_their_own_limits_and_new_default_rules_start_with_review() {
        let mut s = scenario();
        s.media = RequestMedia::Movie;
        s.seasons.clear();
        assert_eq!(
            RequestPolicy::default().decide(&s).unwrap().verdict,
            RequestVerdict::Review
        );
        let mut p = policy();
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Automatic);
        assert_eq!(d.remaining_after, None);
        p.defaults.movie_quota = Some(RequestQuota { limit: 1, days: 7 });
        s.usage.push(QuotaCharge { at: s.at, units: 1 });
        let d = p.decide(&s).unwrap();
        assert_eq!(d.verdict, RequestVerdict::Decline);
        assert_eq!(d.reasons, [PolicyReason::RollingLimit]);
        s.at += Duration::days(7);
        assert_eq!(p.decide(&s).unwrap().verdict, RequestVerdict::Automatic);
        s.quality = RequestQuality::FourK;
        assert_eq!(p.decide(&s).unwrap().verdict, RequestVerdict::Decline);
    }

    #[test]
    fn invalid_assignments_and_ambiguous_scope_fail_closed() {
        let mut s = scenario();
        let mut p = policy();
        s.episode_number = Some(1);
        assert!(p.decide(&s).is_err());
        s.episode_number = None;
        s.seasons = vec![0];
        assert!(p.decide(&s).is_err());
        s.seasons = vec![1];
        s.usage.push(QuotaCharge {
            at: s.at + Duration::seconds(1),
            units: 1,
        });
        assert!(p.decide(&s).is_err());
        let mut v = ViewerRules {
            plex_account_id: "101".into(),
            group_id: Some("missing".into()),
            rules: RequestRuleset::default(),
        };
        p.viewers.push(v.clone());
        assert!(p.validate().is_err());
        v.group_id = None;
        p.viewers = vec![v.clone(), v.clone()];
        assert!(p.validate().is_err());
        v.plex_account_id = "0101".into();
        p.viewers = vec![v];
        assert!(p.validate().is_err());
        assert!(
            serde_json::from_value::<RequestPolicy>(json!({"defaults":{"movie":"automatic"}}))
                .is_err()
        );
    }
}
