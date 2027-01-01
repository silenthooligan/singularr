//! Types shared by every layer and by the browser: pages, grants, journal events, API keys, the
//! health of the program and of each integration.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The largest page a list route returns.
pub const MAX_PER_PAGE: u32 = 200;
pub const DEFAULT_PER_PAGE: u32 = 50;

/// One page of a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// 1-based.
    pub page: u32,
    pub per_page: u32,
    /// Rows that match the filters, over all pages.
    pub total: i64,
}

impl<T> Page<T> {
    pub fn new(items: Vec<T>, paging: Paging, total: i64) -> Self {
        Page {
            items,
            page: paging.page,
            per_page: paging.per_page,
            total,
        }
    }

    pub fn pages(&self) -> u32 {
        if self.per_page == 0 {
            return 1;
        }
        ((self.total.max(0) as u64).div_ceil(self.per_page as u64)).max(1) as u32
    }
}

/// A whole list that is short enough to need no paging: the libraries, the API keys, the
/// metadata providers. It has the same `items` and `total` as a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Listing<T> {
    pub items: Vec<T>,
    /// The number of items.
    pub total: i64,
}

impl<T> Listing<T> {
    pub fn new(items: Vec<T>) -> Self {
        let total = items.len() as i64;
        Listing { items, total }
    }
}

/// A checked page request: `page` from 1, `per_page` from 1 to [`MAX_PER_PAGE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paging {
    pub page: u32,
    pub per_page: u32,
}

impl Paging {
    pub fn new(page: Option<u32>, per_page: Option<u32>) -> Self {
        Paging {
            page: page.unwrap_or(1).max(1),
            per_page: per_page.unwrap_or(DEFAULT_PER_PAGE).clamp(1, MAX_PER_PAGE),
        }
    }

    pub fn limit(self) -> i64 {
        self.per_page as i64
    }

    pub fn offset(self) -> i64 {
        (self.page as i64 - 1) * self.per_page as i64
    }
}

/// A part of what Singularr does that a key may be granted: everything the owner does in it. A
/// key reads whatever its grants; a grant adds the changes and the acts of its area.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    /// Every area, now and later. It is never narrowed.
    All,
    /// Full control: every area, and what is else the owner's: moving libraries over, connecting
    /// services, the request site's viewers and mail, importing by hand, confirming a replacement.
    /// It is never narrowed, and never part of `all`: a key made with `all` keeps what it had.
    Full,
    /// Searches, grabs, imports and removals through the managers.
    Acquire,
    /// Sends, the worker's actions, the processing controller's flows and runs, the queue, the
    /// processing rules.
    Processing,
    /// The folder scans, the home movies' annotations, a job or an integration's read now.
    Library,
    /// The settings, the integrations' access, quality profiles, lists and rules, naming,
    /// notifications.
    Settings,
    /// Play statistics: who played what, when, where and how.
    Stats,
    /// The files of the libraries Singularr manages: automatic search, renaming, deleting and restoring,
    /// subtitles, and what leaves by the owner's rules.
    Files,
    /// The viewers' requests: deciding them, their reports and the policies.
    Requests,
}

impl Area {
    /// The areas a route needs: every one but `all` and `full`.
    pub const EACH: [Area; 7] = [
        Area::Acquire,
        Area::Processing,
        Area::Library,
        Area::Settings,
        Area::Stats,
        Area::Files,
        Area::Requests,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Area::All => "all",
            Area::Full => "full",
            Area::Acquire => "acquire",
            Area::Processing => "processing",
            Area::Library => "library",
            Area::Settings => "settings",
            Area::Stats => "stats",
            Area::Files => "files",
            Area::Requests => "requests",
        }
    }

    pub fn parse(s: &str) -> Option<Area> {
        [Area::All, Area::Full]
            .into_iter()
            .chain(Area::EACH)
            .find(|a| a.as_str().eq_ignore_ascii_case(s.trim()))
    }

    /// Whether it stands for every area, and so takes no list of actions.
    pub fn every(self) -> bool {
        matches!(self, Area::All | Area::Full)
    }
}

/// The id under which a grant names Singularr's own changes, as it names an integration's actions
/// by the integration's id: `{"singularr": ["settings"]}`. The markers' scope names Singularr so
/// too.
pub const SINGULARR: &str = "singularr";

/// Singularr's own change that saves the installation's settings.
pub const SAVE_SETTINGS: Need<'static> = Need::change(Area::Settings, "settings");

/// One grant of a key: an area whole, or the area's reads and only the actions listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub area: Area,
    /// Only these actions, by integration id: `{"tdarr": ["pause"]}`; Singularr's own changes
    /// under `singularr`: `{"singularr": ["settings"]}`. Left out: everything in the area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<BTreeMap<String, Vec<String>>>,
}

impl Grant {
    /// Everything in an area.
    pub fn whole(area: Area) -> Grant {
        Grant {
            area,
            actions: None,
        }
    }

    /// The area's reads and only these actions, by integration id.
    pub fn only(area: Area, actions: &[(&str, &[&str])]) -> Grant {
        Grant {
            area,
            actions: Some(
                actions
                    .iter()
                    .map(|(id, list)| {
                        (id.to_string(), list.iter().map(|a| a.to_string()).collect())
                    })
                    .collect(),
            ),
        }
    }

    /// Whether this grant covers a need.
    pub fn covers(&self, need: &Need) -> bool {
        if self.area.every() {
            return true;
        }
        if self.area != need.area {
            return false;
        }
        match (&self.actions, need.does) {
            (None, _) | (Some(_), None) => true,
            (Some(only), Some((integration, action))) => only
                .get(integration)
                .is_some_and(|listed| listed.iter().any(|a| a == action)),
        }
    }
}

/// Whether a list of grants covers a need: one grant of it does.
pub fn covers(grants: &[Grant], need: &Need) -> bool {
    grants.iter().any(|g| g.covers(need))
}

/// Grants as they are stored: each area once, in the order of [`Area`]; `full` alone when it is
/// there, else `all` alone; a whole area over a narrowed one; the actions of one area merged, each list sorted and
/// without repeats; an integration with no action left out.
pub fn normalized(grants: Vec<Grant>) -> Vec<Grant> {
    for whole in [Area::Full, Area::All] {
        if grants.iter().any(|g| g.area == whole) {
            return vec![Grant::whole(whole)];
        }
    }
    let mut by_area: BTreeMap<Area, Option<BTreeMap<String, Vec<String>>>> = BTreeMap::new();
    for Grant { area, actions } in grants {
        match by_area.get_mut(&area) {
            None => {
                by_area.insert(area, actions);
            }
            Some(slot) => match actions {
                // A whole grant of the area wins over a narrowed one.
                None => *slot = None,
                Some(more) => {
                    if let Some(have) = slot {
                        for (id, list) in more {
                            have.entry(id).or_default().extend(list);
                        }
                    }
                }
            },
        }
    }
    by_area
        .into_iter()
        .map(|(area, actions)| Grant {
            area,
            actions: actions.map(|map| {
                let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for (id, list) in map {
                    let list = list.into_iter().map(|a| a.trim().to_string());
                    out.entry(id.trim().to_string()).or_default().extend(list);
                }
                out.into_iter()
                    .filter_map(|(id, mut list)| {
                        list.retain(|a| !a.is_empty());
                        list.sort();
                        list.dedup();
                        (!list.is_empty()).then_some((id, list))
                    })
                    .collect()
            }),
        })
        .collect()
}

/// What a route needs of a caller beyond reading: a read of an area that is not every key's,
/// Singularr's own change in an area, or an action of an integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Need<'a> {
    pub area: Area,
    /// What it does: an integration's action (`("tdarr", "pause")`) or Singularr's own change
    /// (`("singularr", "flows")`). `None`: a read of the area.
    pub does: Option<(&'a str, &'a str)>,
}

impl<'a> Need<'a> {
    /// A read of an area: a key that holds the area, whole or narrowed.
    pub const fn read(area: Area) -> Need<'static> {
        Need { area, does: None }
    }

    /// Singularr's own change in an area: `Need::change(Area::Processing, "flows")`.
    pub const fn change(area: Area, change: &'a str) -> Need<'a> {
        Need {
            area,
            does: Some((SINGULARR, change)),
        }
    }

    /// An action of an integration: `Need::act(Area::Processing, "tdarr", "pause")`.
    pub const fn act(area: Area, integration: &'a str, action: &'a str) -> Need<'a> {
        Need {
            area,
            does: Some((integration, action)),
        }
    }
}

/// What a key can be granted in one area, for the API page and for the check of a new key:
/// Singularr's own changes and the actions of each integration in the area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GrantableArea {
    pub area: Area,
    /// `Processing`.
    pub label: String,
    /// What the area holds, in a few words.
    pub detail: String,
    /// What a grant of it can be narrowed to: Singularr (`singularr`) and each integration with
    /// an action in the area.
    pub integrations: Vec<GrantableIntegration>,
}

/// One integration's actions in an area, or Singularr's own changes (`singularr`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GrantableIntegration {
    /// `tdarr`, or `singularr`.
    pub id: String,
    pub name: String,
    pub actions: Vec<GrantableAction>,
}

/// One action a grant can be narrowed to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GrantableAction {
    /// `pause`.
    pub id: String,
    /// `Pause and resume nodes`.
    pub label: String,
}

/// The answer of `GET /api/v1/keys/grants`: every area a key can be granted, with what a grant of
/// it can be narrowed to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Grantable {
    pub areas: Vec<GrantableArea>,
}

/// Why grants cannot be given to a key, in one sentence for a 400: an action that is not one of
/// what its area offers.
pub fn check_grants(grants: &[Grant], grantable: &[GrantableArea]) -> Result<(), String> {
    for g in grants {
        let Some(actions) = &g.actions else {
            continue;
        };
        if g.area.every() {
            return Err(format!(
                "`{}` is every area and takes no `actions`.",
                g.area.as_str()
            ));
        }
        let area = grantable.iter().find(|a| a.area == g.area);
        for (id, listed) in actions {
            let id = id.trim();
            let Some(integration) = area.and_then(|a| a.integrations.iter().find(|i| i.id == id))
            else {
                return Err(format!("`{id}` has no action in `{}`.", g.area.as_str()));
            };
            if let Some(unknown) = listed
                .iter()
                .map(|a| a.trim())
                .find(|a| !integration.actions.iter().any(|x| x.id == *a))
            {
                return Err(format!(
                    "`{unknown}` is not an action of `{id}` in `{}`.",
                    g.area.as_str()
                ));
            }
        }
    }
    Ok(())
}

/// One journal entry. Every change Singularr sees or makes is one of these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema, sqlx::FromRow)]
pub struct Event {
    /// Monotonic: a larger id was committed later.
    pub id: i64,
    pub at: DateTime<Utc>,
    /// For example `copy_replaced` or `download_stuck`.
    pub kind: String,
    /// `title`, `copy`, `download`, `engine`, `policy`, `key`, `request`, `album` or `tape`.
    pub subject_type: String,
    pub subject_id: String,
    /// Who did it: `sync:radarr`, `policy`, `user:<email>`, `key:<id>:<name>`.
    pub actor: String,
    /// The event that led to this one, when there is one.
    pub cause: Option<i64>,
    #[schema(value_type = Object)]
    pub body: serde_json::Value,
}

/// Filters of `GET /api/v1/events`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EventQuery {
    /// One kind, or several separated by commas.
    pub kind: Option<String>,
    pub subject_type: Option<String>,
    pub subject_id: Option<String>,
    /// Shorthand for a subject: `copy:12`, `download:<hash>`, `engine:radarr`. `title:7`
    /// means the same as `title=7`.
    pub subject: Option<String>,
    /// Events about this title: the title itself, its copies and its downloads.
    pub title: Option<i64>,
    pub actor: Option<String>,
    /// Only events with an id above this one.
    pub after: Option<i64>,
    /// Only events with an id below this one.
    pub before: Option<i64>,
    /// `asc` for oldest first. The default is newest first.
    pub order: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ApiKeyInfo {
    pub id: i64,
    pub name: String,
    /// The first characters of the key, enough to tell keys apart. Never the secret.
    pub prefix: String,
    /// What it may do beyond reading. Empty: it reads.
    pub grants: Vec<Grant>,
    /// False for a key made before grants without `read`: it is refused every route.
    pub reads: bool,
    /// False when the stored grants do not read as grants (an area of a later version, a hand
    /// edit, `all` with actions): the key is refused every route; the owner revokes it.
    pub grants_valid: bool,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// A key to make. It reads; `grants` say what more it may do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewApiKey {
    pub name: String,
    /// What it may do beyond reading: areas, whole or narrowed to listed actions. Left out or
    /// empty: it reads.
    #[serde(default)]
    pub grants: Vec<Grant>,
}

/// The answer to creating a key. `secret` is shown this once and is not stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CreatedApiKey {
    pub key: ApiKeyInfo,
    pub secret: String,
}

/// Who the current caller is, for the web app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Whoami {
    /// `owner` or `key`.
    pub kind: String,
    pub name: String,
    /// What the caller may do beyond reading. The owner holds `all`.
    pub grants: Vec<Grant>,
}

/// One engine and how its last sync went.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EngineStatus {
    /// The integration id.
    pub engine: String,
    /// `radarr`, `sonarr`, a download client's (`qbittorrent`, `transmission`, `deluge`,
    /// `sabnzbd`, `nzbget`), `seerr`, `plex`, `jellyfin`, `emby`, `tdarr`, `hush` or
    /// `tautulli`.
    pub kind: String,
    pub library: Option<String>,
    /// False when its URL or key is not set; it is then not asked at all.
    pub configured: bool,
    /// The last call to it succeeded.
    pub ok: bool,
    pub version: Option<String>,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_ok_at: Option<DateTime<Utc>>,
    /// Why the last call failed. Left out of the public health route.
    pub last_error: Option<String>,
    /// The round trip of the last call that succeeded, in milliseconds.
    pub latency_ms: Option<i32>,
    /// The last 20 round-trip times, oldest first.
    pub latency_ms_history: Vec<i32>,
    /// What the last passes counted: titles, files, queue items, torrents.
    #[schema(value_type = Object)]
    pub counts: serde_json::Value,
    /// Failed calls in a row.
    pub failures: i32,
}

/// The answer of `GET /api/v1/health`. A caller that is not signed in reads states and numbers
/// alone: no version, no policy, and of each integration no version, library or counted word.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Health {
    /// `ok` when the database answers and every configured engine answered its last call,
    /// otherwise `degraded`.
    pub status: String,
    /// This build's version. Signed in only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub database: bool,
    /// False when `SINGULARR_SYNC_ENABLED` is off: the catalog is served but not refreshed.
    pub sync_enabled: bool,
    /// The policy in force. Signed in only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,
    /// Where the policy in force comes from. Signed in only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_source: Option<String>,
    pub engines: Vec<EngineStatus>,
}

impl Health {
    /// What a caller that is not signed in reads: the states and the numbers. Never why a call
    /// failed, and no version, policy, library or word an integration counted (a media server's
    /// name or platform).
    pub fn states_and_numbers(mut self) -> Health {
        self.version = None;
        self.policy_hash = None;
        self.policy_source = None;
        for e in &mut self.engines {
            e.version = None;
            e.library = None;
            e.last_error = None;
            if let Some(counts) = e.counts.as_object_mut() {
                counts.retain(|_, v| v.is_number());
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_is_clamped() {
        let p = Paging::new(Some(0), Some(5000));
        assert_eq!((p.page, p.per_page), (1, MAX_PER_PAGE));
        let p = Paging::new(Some(3), Some(25));
        assert_eq!((p.limit(), p.offset()), (25, 50));
        let page: Page<u8> = Page::new(vec![], p, 51);
        assert_eq!(page.pages(), 3);
    }

    #[test]
    fn areas_read_back() {
        assert_eq!(Area::parse(" Processing "), Some(Area::Processing));
        assert_eq!(Area::parse("all"), Some(Area::All));
        assert_eq!(Area::parse("Full"), Some(Area::Full));
        assert_eq!(serde_json::to_string(&Area::Full).unwrap(), "\"full\"");
        assert!(!Area::EACH.contains(&Area::Full));
        assert_eq!(Area::parse("admin"), None);
        assert_eq!(serde_json::to_string(&Area::Stats).unwrap(), "\"stats\"");
    }

    #[test]
    fn a_grant_covers_its_area_whole_or_its_listed_actions() {
        let pause = Need::act(Area::Processing, "tdarr", "pause");
        let limits = Need::act(Area::Processing, "tdarr", "limits");
        let flows = Need::change(Area::Processing, "flows");
        let grab = Need::act(Area::Acquire, "radarr", "grab");
        let whole = Grant::whole(Area::Processing);
        assert!(whole.covers(&pause) && whole.covers(&flows) && !whole.covers(&grab));
        assert!(whole.covers(&Need::read(Area::Processing)));
        let narrowed = Grant::only(Area::Processing, &[("tdarr", &["pause"])]);
        assert!(narrowed.covers(&pause));
        assert!(!narrowed.covers(&limits) && !narrowed.covers(&flows));
        // A narrowed area keeps its reads.
        assert!(narrowed.covers(&Need::read(Area::Processing)));
        assert!(!narrowed.covers(&Need::read(Area::Acquire)));
        let own = Grant::only(Area::Settings, &[(SINGULARR, &["settings"])]);
        assert!(own.covers(&SAVE_SETTINGS));
        assert!(!own.covers(&Need::change(Area::Settings, "access")));
        let all = Grant::whole(Area::All);
        assert!(
            [pause, limits, flows, grab, SAVE_SETTINGS]
                .iter()
                .all(|n| all.covers(n) && Grant::whole(Area::Full).covers(n))
        );
        assert!(covers(
            &[narrowed.clone(), Grant::whole(Area::Acquire)],
            &grab
        ));
        assert!(!covers(&[], &Need::read(Area::Stats)));
    }

    #[test]
    fn grants_are_stored_merged_and_sorted() {
        let merged = normalized(vec![
            Grant::only(Area::Settings, &[(SINGULARR, &["settings"])]),
            Grant::only(Area::Processing, &[("tdarr", &["pause", " limits"])]),
            Grant::only(Area::Processing, &[("tdarr", &["pause"]), ("hush", &[])]),
            Grant::whole(Area::Library),
            Grant::only(Area::Library, &[(SINGULARR, &["scans"])]),
        ]);
        assert_eq!(
            merged,
            vec![
                Grant::only(Area::Processing, &[("tdarr", &["limits", "pause"])]),
                Grant::whole(Area::Library),
                Grant::only(Area::Settings, &[(SINGULARR, &["settings"])]),
            ]
        );
        assert_eq!(
            normalized(vec![Grant::whole(Area::Stats), Grant::whole(Area::All)]),
            vec![Grant::whole(Area::All)]
        );
        assert_eq!(
            normalized(vec![
                Grant::whole(Area::All),
                Grant::whole(Area::Full),
                Grant::whole(Area::Stats)
            ]),
            vec![Grant::whole(Area::Full)]
        );
        // The wire form: `actions` only when the grant is narrowed.
        assert_eq!(
            serde_json::to_value(&merged[1]).unwrap(),
            serde_json::json!({"area": "library"})
        );
        let read: Grant =
            serde_json::from_str(r#"{"area": "processing", "actions": {"tdarr": ["pause"]}}"#)
                .unwrap();
        assert!(read.covers(&Need::act(Area::Processing, "tdarr", "pause")));
        assert!(serde_json::from_str::<Grant>(r#"{"area": "admin"}"#).is_err());
        assert!(serde_json::from_str::<NewApiKey>(r#"{"name": "x", "scopes": ["read"]}"#).is_err());
        let bare: NewApiKey = serde_json::from_str(r#"{"name": "x"}"#).unwrap();
        assert!(bare.grants.is_empty());
    }

    #[test]
    fn a_grant_names_only_what_the_area_offers() {
        let offered = vec![GrantableArea {
            area: Area::Processing,
            label: "Processing".into(),
            detail: String::new(),
            integrations: vec![GrantableIntegration {
                id: "tdarr".into(),
                name: "Tdarr".into(),
                actions: vec![GrantableAction {
                    id: "pause".into(),
                    label: "Pause and resume nodes".into(),
                }],
            }],
        }];
        let ok = [Grant::only(Area::Processing, &[("tdarr", &["pause"])])];
        assert_eq!(check_grants(&ok, &offered), Ok(()));
        assert_eq!(check_grants(&[Grant::whole(Area::Stats)], &offered), Ok(()));
        for bad in [
            Grant::only(Area::Processing, &[("tdarr", &["shutdown"])]),
            Grant::only(Area::Processing, &[("radarr", &["grab"])]),
            Grant::only(Area::Acquire, &[("tdarr", &["pause"])]),
            Grant::only(Area::All, &[]),
            Grant::only(Area::Full, &[]),
        ] {
            assert!(
                check_grants(std::slice::from_ref(&bad), &offered).is_err(),
                "{bad:?}"
            );
        }
    }
}
