//! What a key needs for each route beyond reading: one table ([`GATES`]), one check after the
//! read check ([`gate`]), and the same table in the OpenAPI document ([`annotate`]).
//!
//! Everything the owner can do in the interface a key can do through the API when the owner
//! granted it (`core::model::Grant`): an area whole, or the area's reads and only the actions it
//! lists. A caller may do a thing when it is the owner, or a key whose grants cover that thing
//! (`Caller::may`). The integration's own access still decides an act: an action at `read` is sent
//! by nobody, the owner neither.
//!
//! - A route that is not a plain read is in [`GATES`] with its area and what it does: a read of the
//!   area (`Read`), Singularr's own change (`Change`, checked here whole), or an integration's
//!   action (`Act`): the route names the integration (its path, its body, or what it reads: the
//!   title's manager, the download's) and checks the integration and the action with
//!   `Caller::may` where it checks the integration's access.
//! - A route that reads with a POST is in [`PLAIN`]. The keys' routes are the owner's alone
//!   ([`OWNER_ONLY`]): a key never makes, widens or revokes a key. So are the owner's account and
//!   sessions. The sign-in's own steps ([`SIGN_IN`]) come before any caller: no key reaches them.
//! - A key on any other route that is not a GET is refused: a route left out of the table is out of
//!   every key's reach, and the test of the table names it.

use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::AppError;
use crate::core::model::{
    Area, GrantableAction, GrantableArea, GrantableIntegration, Need, SINGULARR,
};
use axum::extract::{MatchedPath, Request};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// What a route of [`GATES`] does in its area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does {
    /// A read a key needs the area for: an act's record, the interactive search, the play
    /// statistics.
    Read,
    /// Singularr's own change in the area: one of [`CHANGES`]. [`gate`] checks it whole.
    Change(&'static str),
    /// An integration's actions: the route checks the integration it acts on and each action.
    /// An empty list: the act's own action (the acts' routes).
    Act(&'static [&'static str]),
}

/// One route that needs more than a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    /// `get`, `post`, `put`, `patch` or `delete`.
    pub method: &'static str,
    /// Under `/api/v1`, as the router names it: `/titles/{id}/grab`.
    pub path: &'static str,
    /// A key needs one of these. An act's routes: the act's own area.
    pub areas: &'static [Area],
    pub does: Does,
}

const fn gate_of(
    method: &'static str,
    path: &'static str,
    area: &'static [Area],
    does: Does,
) -> Gate {
    Gate {
        method,
        path,
        areas: area,
        does,
    }
}

const ACQUIRE: &[Area] = &[Area::Acquire];
const PROCESSING: &[Area] = &[Area::Processing];
const LIBRARY: &[Area] = &[Area::Library];
const SETTINGS: &[Area] = &[Area::Settings];
const STATS: &[Area] = &[Area::Stats];
const FILES: &[Area] = &[Area::Files];
const REQUESTS: &[Area] = &[Area::Requests];
/// An act's routes: the act is a manager's search, grab, import or removal (acquire), or any other
/// act (processing).
const ACTS: &[Area] = &[Area::Acquire, Area::Processing];

/// Every route that is not a plain read, with its area and what it does.
pub const GATES: &[Gate] = &[
    // Acquire: the managers' interactive search and acts.
    gate_of("get", "/release-inbox", ACQUIRE, Does::Read),
    gate_of("get", "/release-inbox/sources", SETTINGS, Does::Read),
    gate_of(
        "put",
        "/release-inbox/sources/{id}",
        SETTINGS,
        Does::Change("indexers"),
    ),
    gate_of("get", "/release-inbox/changes", ACQUIRE, Does::Read),
    gate_of("get", "/integrations/{id}/collection", SETTINGS, Does::Read),
    gate_of(
        "put",
        "/integrations/{id}/collection",
        SETTINGS,
        Does::Change("indexers"),
    ),
    gate_of("get", "/indexers", SETTINGS, Does::Read),
    gate_of(
        "post",
        "/indexers/{id}/test",
        SETTINGS,
        Does::Change("indexers"),
    ),
    gate_of("get", "/indexer-accounts", SETTINGS, Does::Read),
    gate_of(
        "put",
        "/indexer-accounts/{id}",
        SETTINGS,
        Does::Change("indexers"),
    ),
    gate_of(
        "post",
        "/indexer-accounts/{id}/test",
        SETTINGS,
        Does::Change("indexers"),
    ),
    gate_of("get", "/indexers/{id}/capabilities", SETTINGS, Does::Read),
    gate_of("post", "/indexers", SETTINGS, Does::Change("indexers")),
    gate_of("put", "/indexers/{id}", SETTINGS, Does::Change("indexers")),
    gate_of(
        "delete",
        "/indexers/{id}",
        SETTINGS,
        Does::Change("indexers"),
    ),
    gate_of("get", "/titles/{id}/native-releases", ACQUIRE, Does::Read),
    // Failed downloads of Native grabs: the list is acquire's read; Allow again is the grab's.
    gate_of("get", "/titles/{id}/failed-releases", ACQUIRE, Does::Read),
    gate_of(
        "post",
        "/titles/{id}/failed-releases/{failure}/allow",
        ACQUIRE,
        Does::Act(&["grab"]),
    ),
    gate_of("get", "/titles/{id}/releases", ACQUIRE, Does::Read),
    gate_of("post", "/titles/{id}/grab", ACQUIRE, Does::Act(&["grab"])),
    gate_of(
        "post",
        "/titles/{id}/native-grab",
        ACQUIRE,
        Does::Act(&["grab"]),
    ),
    gate_of(
        "post",
        "/titles/{id}/native-search",
        ACQUIRE,
        Does::Act(&["grab"]),
    ),
    gate_of(
        "get",
        "/titles/{id}/native-search/{run}",
        ACQUIRE,
        Does::Read,
    ),
    gate_of(
        "post",
        "/titles/{id}/search",
        ACQUIRE,
        Does::Act(&["search"]),
    ),
    gate_of("post", "/search", ACQUIRE, Does::Act(&["search"])),
    gate_of(
        "get",
        "/activity/queue/{id}/import-options",
        ACQUIRE,
        Does::Read,
    ),
    gate_of(
        "post",
        "/activity/queue/{id}/import",
        ACQUIRE,
        Does::Act(&["import"]),
    ),
    gate_of(
        "delete",
        "/activity/queue/{id}",
        ACQUIRE,
        Does::Act(&["remove"]),
    ),
    // Native import: Singularr's own changes of an import; none writes a file.
    gate_of(
        "post",
        "/imports/{id}/retry",
        ACQUIRE,
        Does::Change("imports"),
    ),
    gate_of(
        "post",
        "/imports/{id}/cancel",
        ACQUIRE,
        Does::Change("imports"),
    ),
    gate_of(
        "post",
        "/imports/{id}/use-current",
        ACQUIRE,
        Does::Change("imports"),
    ),
    // Native import, part 3: Scan again asks Plex to scan the folder (its act `scan`); Check again
    // only reads Plex.
    gate_of("post", "/imports/{id}/scan", ACQUIRE, Does::Act(&["scan"])),
    gate_of(
        "post",
        "/imports/{id}/check",
        ACQUIRE,
        Does::Change("imports"),
    ),
    // Native monitoring: a title's choices and states are acquire's reads; a change and Remove
    // from library are Singularr's own and send nothing.
    gate_of("get", "/titles/{id}/monitoring", ACQUIRE, Does::Read),
    gate_of(
        "put",
        "/titles/{id}/monitoring",
        ACQUIRE,
        Does::Change("monitoring"),
    ),
    gate_of(
        "delete",
        "/titles/{id}/monitoring",
        ACQUIRE,
        Does::Change("monitoring"),
    ),
    // A title's own quality profile and folder in a Native library: Singularr's own too.
    gate_of(
        "put",
        "/titles/{id}/profile",
        ACQUIRE,
        Does::Change("monitoring"),
    ),
    // The editions of a movie a Native library wants.
    gate_of(
        "put",
        "/titles/{id}/monitoring/editions",
        ACQUIRE,
        Does::Change("monitoring"),
    ),
    // A title's own tags, which the protections go by.
    gate_of("get", "/titles/{id}/tags", ACQUIRE, Does::Read),
    gate_of(
        "put",
        "/titles/{id}/tags",
        ACQUIRE,
        Does::Change("monitoring"),
    ),
    // The acts of the outbox: of the act's own area, integration and action.
    gate_of("get", "/acts/{id}", ACTS, Does::Read),
    gate_of("post", "/acts/{id}/cancel", ACTS, Does::Act(&[])),
    gate_of("post", "/acts/{id}/not-sent", ACTS, Does::Act(&[])),
    gate_of("post", "/acts/{id}/done", ACTS, Does::Act(&[])),
    gate_of(
        "post",
        "/processing/demand",
        PROCESSING,
        Does::Change("demand"),
    ),
    // Processing: a send to a bridge (a run of the controller's worker needs `runs`).
    gate_of("post", "/processing/runs", PROCESSING, Does::Act(&["send"])),
    gate_of(
        "post",
        "/processing/runs/{id}/retry",
        PROCESSING,
        Does::Change("runs"),
    ),
    gate_of(
        "post",
        "/processing/runs/{id}/cancel",
        PROCESSING,
        Does::Change("runs"),
    ),
    gate_of(
        "post",
        "/processing/runs/{id}/remove-files",
        PROCESSING,
        Does::Change("runs"),
    ),
    gate_of(
        "patch",
        "/processing/queue",
        PROCESSING,
        Does::Change("queue"),
    ),
    // The worker's actions.
    gate_of(
        "post",
        "/processing/workers/{service}/nodes/{node}/limits",
        PROCESSING,
        Does::Act(&["limits"]),
    ),
    gate_of(
        "post",
        "/processing/workers/{service}/nodes/{node}/pause",
        PROCESSING,
        Does::Act(&["pause"]),
    ),
    gate_of(
        "post",
        "/processing/workers/{service}/nodes/{node}/workers/{worker}/cancel",
        PROCESSING,
        Does::Act(&["cancel"]),
    ),
    gate_of(
        "post",
        "/processing/workers/{service}/requeue",
        PROCESSING,
        Does::Act(&["requeue"]),
    ),
    gate_of(
        "post",
        "/processing/workers/{service}/libraries/{library}/scan",
        PROCESSING,
        Does::Act(&["scan"]),
    ),
    gate_of(
        "post",
        "/processing/workers/{service}/libraries/{library}/watch",
        PROCESSING,
        Does::Act(&["watch"]),
    ),
    gate_of(
        "post",
        "/processing/workers/{service}/libraries/{library}/flow",
        PROCESSING,
        Does::Act(&["flow"]),
    ),
    // The processing controller's flows: saved in Singularr, written to Tdarr.
    gate_of(
        "put",
        "/processing/flows/{key}",
        PROCESSING,
        Does::Change("flows"),
    ),
    gate_of(
        "post",
        "/processing/flows/import",
        PROCESSING,
        Does::Change("flows"),
    ),
    gate_of(
        "delete",
        "/processing/flows/{key}",
        PROCESSING,
        Does::Change("flows"),
    ),
    gate_of(
        "post",
        "/processing/flows/{key}/adopt",
        PROCESSING,
        Does::Change("flows"),
    ),
    gate_of(
        "post",
        "/processing/flows/{key}/apply",
        PROCESSING,
        Does::Act(&["flow-write", "library-write"]),
    ),
    gate_of(
        "post",
        "/processing/flows/{key}/restore",
        PROCESSING,
        Does::Act(&[
            "flow-write",
            "library-write",
            "flow-remove",
            "library-remove",
        ]),
    ),
    // The processing rules.
    gate_of(
        "post",
        "/processing/rules",
        PROCESSING,
        Does::Change("rules"),
    ),
    gate_of(
        "put",
        "/processing/rules/{id}",
        PROCESSING,
        Does::Change("rules"),
    ),
    gate_of(
        "delete",
        "/processing/rules/{id}",
        PROCESSING,
        Does::Change("rules"),
    ),
    gate_of(
        "post",
        "/processing/rules/{id}/run",
        PROCESSING,
        Does::Act(&["send"]),
    ),
    gate_of(
        "post",
        "/processing/rules/{id}/log/{entry}/retry",
        PROCESSING,
        Does::Change("runs"),
    ),
    // Protected from processing: Singularr's own mark on a title.
    gate_of(
        "put",
        "/processing/protections/{title}",
        PROCESSING,
        Does::Change("protections"),
    ),
    gate_of(
        "delete",
        "/processing/protections/{title}",
        PROCESSING,
        Does::Change("protections"),
    ),
    // Library: the folder scans, the home movies, a job or an integration's read now.
    gate_of("get", "/storage/preflight", LIBRARY, Does::Read),
    gate_of("get", "/library/subtitles", LIBRARY, Does::Read),
    gate_of("get", "/library/posters/{kind}/{tmdb}", LIBRARY, Does::Read),
    gate_of("post", "/music/scan", LIBRARY, Does::Change("scans")),
    gate_of("post", "/home-movies/scan", LIBRARY, Does::Change("scans")),
    gate_of(
        "patch",
        "/home-movies/{id}",
        LIBRARY,
        Does::Change("home-movies"),
    ),
    gate_of("post", "/jobs/{id}/run", LIBRARY, Does::Change("jobs")),
    gate_of(
        "post",
        "/integrations/{id}/sync",
        LIBRARY,
        Does::Change("jobs"),
    ),
    gate_of("post", "/guides/check", LIBRARY, Does::Change("jobs")),
    // Settings.
    gate_of("post", "/libraries", LIBRARY, Does::Change("configuration")),
    gate_of(
        "get",
        "/libraries/folders",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "get",
        "/libraries/options",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of("get", "/libraries/readiness", LIBRARY, Does::Read),
    gate_of("get", "/libraries/{id}", LIBRARY, Does::Read),
    gate_of(
        "patch",
        "/libraries/{id}",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "delete",
        "/libraries/{id}",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "get",
        "/libraries/{id}/archive",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "post",
        "/libraries/{id}/restore",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "put",
        "/libraries/sidebar",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of("get", "/libraries/{id}/routes", LIBRARY, Does::Read),
    gate_of("get", "/libraries/{id}/configuration", LIBRARY, Does::Read),
    gate_of(
        "post",
        "/libraries/{id}/apply-scan",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "get",
        "/libraries/{id}/title-folders",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "put",
        "/libraries/{id}/title-folders",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of(
        "patch",
        "/libraries/{id}/configuration",
        LIBRARY,
        Does::Change("configuration"),
    ),
    gate_of("get", "/integrations/{id}/indexers", SETTINGS, Does::Read),
    gate_of("patch", "/settings", SETTINGS, Does::Change("settings")),
    gate_of(
        "patch",
        "/integrations/{id}",
        SETTINGS,
        Does::Change("access"),
    ),
    gate_of(
        "post",
        "/profiles/guide-import",
        SETTINGS,
        Does::Change("profiles"),
    ),
    gate_of("post", "/profiles", SETTINGS, Does::Change("profiles")),
    gate_of("put", "/profiles/{id}", SETTINGS, Does::Change("profiles")),
    gate_of(
        "delete",
        "/profiles/{id}",
        SETTINGS,
        Does::Change("profiles"),
    ),
    gate_of(
        "post",
        "/profiles/{id}/duplicate",
        SETTINGS,
        Does::Change("profiles"),
    ),
    gate_of("post", "/lists", SETTINGS, Does::Change("profiles")),
    gate_of("put", "/lists/{id}", SETTINGS, Does::Change("profiles")),
    gate_of("delete", "/lists/{id}", SETTINGS, Does::Change("profiles")),
    gate_of(
        "post",
        "/advanced-rules",
        SETTINGS,
        Does::Change("profiles"),
    ),
    gate_of(
        "put",
        "/advanced-rules/{id}",
        SETTINGS,
        Does::Change("profiles"),
    ),
    gate_of(
        "delete",
        "/advanced-rules/{id}",
        SETTINGS,
        Does::Change("profiles"),
    ),
    gate_of("post", "/policy/import", SETTINGS, Does::Change("profiles")),
    gate_of(
        "post",
        "/policy/versions/{version}/restore",
        SETTINGS,
        Does::Change("profiles"),
    ),
    gate_of("put", "/naming/{kind}", SETTINGS, Does::Change("naming")),
    gate_of("get", "/requests/updates", SETTINGS, Does::Read),
    gate_of(
        "post",
        "/notifications/channels",
        SETTINGS,
        Does::Change("notifications"),
    ),
    gate_of(
        "patch",
        "/notifications/channels/{id}",
        SETTINGS,
        Does::Change("notifications"),
    ),
    gate_of(
        "delete",
        "/notifications/channels/{id}",
        SETTINGS,
        Does::Change("notifications"),
    ),
    gate_of(
        "post",
        "/notifications/channels/{id}/test",
        SETTINGS,
        Does::Change("notifications"),
    ),
    gate_of(
        "post",
        "/notifications/test",
        SETTINGS,
        Does::Change("notifications"),
    ),
    // Play statistics.
    gate_of("get", "/stats/overview", STATS, Does::Read),
    gate_of("get", "/stats/plays", STATS, Does::Read),
    gate_of("get", "/stats/people", STATS, Does::Read),
    gate_of("get", "/stats/people/{id}", STATS, Does::Read),
    gate_of("get", "/stats/libraries", STATS, Does::Read),
    gate_of("get", "/stats/players", STATS, Does::Read),
    gate_of("get", "/stats/graphs", STATS, Does::Read),
    gate_of("get", "/stats/options", STATS, Does::Read),
    // Who watches what now: a person, a player, a title, live.
    gate_of("get", "/server/sessions", STATS, Does::Read),
    gate_of("get", "/server/sessions/{id}/poster", STATS, Does::Read),
    // Library files: automatic search, the files, subtitles and what leaves. What a change does to a file
    // also needs the placement worker's own permission.
    gate_of("get", "/acquire/backlog", FILES, Does::Read),
    gate_of("get", "/acquire/series-backlog", FILES, Does::Read),
    gate_of("get", "/acquire/schedules", FILES, Does::Read),
    gate_of(
        "put",
        "/acquire/schedules/{library}",
        FILES,
        Does::Change("automation"),
    ),
    gate_of(
        "get",
        "/acquire/schedules/{library}/results",
        FILES,
        Does::Read,
    ),
    gate_of(
        "get",
        "/acquire/schedules/{library}/replacements",
        FILES,
        Does::Read,
    ),
    gate_of(
        "post",
        "/acquire/replacements/{act}/undo",
        FILES,
        Does::Change("files"),
    ),
    gate_of(
        "get",
        "/acquire/libraries/{library}/files",
        FILES,
        Does::Read,
    ),
    gate_of(
        "get",
        "/acquire/libraries/{library}/files/changes",
        FILES,
        Does::Read,
    ),
    gate_of(
        "post",
        "/acquire/libraries/{library}/files/changes",
        FILES,
        Does::Change("files"),
    ),
    gate_of(
        "post",
        "/acquire/file-changes/{id}/undo",
        FILES,
        Does::Change("files"),
    ),
    gate_of(
        "post",
        "/acquire/subtitles/{id}/remove",
        FILES,
        Does::Change("subtitles"),
    ),
    gate_of("get", "/acquire/subtitles/schedules", FILES, Does::Read),
    gate_of(
        "put",
        "/acquire/subtitles/schedules/{library}",
        FILES,
        Does::Change("automation"),
    ),
    gate_of(
        "get",
        "/acquire/subtitles/schedules/{library}/results",
        FILES,
        Does::Read,
    ),
    gate_of(
        "post",
        "/acquire/subtitles/search",
        FILES,
        Does::Change("subtitles"),
    ),
    gate_of(
        "post",
        "/acquire/subtitles/take",
        FILES,
        Does::Change("subtitles"),
    ),
    gate_of(
        "post",
        "/acquire/subtitles/make",
        FILES,
        Does::Change("subtitles"),
    ),
    gate_of(
        "post",
        "/acquire/subtitles/translate",
        FILES,
        Does::Change("subtitles"),
    ),
    gate_of("get", "/acquire/retention", FILES, Does::Read),
    gate_of(
        "put",
        "/acquire/retention/{library}",
        FILES,
        Does::Change("automation"),
    ),
    gate_of(
        "get",
        "/acquire/retention/{library}/titles",
        FILES,
        Does::Read,
    ),
    gate_of(
        "post",
        "/acquire/retention/{library}/keep",
        FILES,
        Does::Change("cleanup"),
    ),
    gate_of(
        "post",
        "/acquire/retention/{library}/release",
        FILES,
        Does::Change("cleanup"),
    ),
    gate_of("get", "/acquire/title-lists", FILES, Does::Read),
    gate_of(
        "put",
        "/acquire/title-lists/{library}",
        FILES,
        Does::Change("automation"),
    ),
    gate_of(
        "get",
        "/acquire/title-lists/{library}/titles",
        FILES,
        Does::Read,
    ),
    gate_of("get", "/acquire/title-exclusions", FILES, Does::Read),
    gate_of(
        "put",
        "/acquire/title-exclusions/{id}",
        FILES,
        Does::Change("automation"),
    ),
    gate_of(
        "delete",
        "/acquire/title-exclusions/{id}",
        FILES,
        Does::Change("automation"),
    ),
    gate_of(
        "post",
        "/acquire/title-exclusions/import",
        FILES,
        Does::Change("automation"),
    ),
    // Requests: the owner's decisions, the viewers' reports and the policies.
    gate_of("get", "/requests/issues", REQUESTS, Does::Read),
    gate_of(
        "post",
        "/requests/issues/{id}/resolve",
        REQUESTS,
        Does::Change("reports"),
    ),
    gate_of("get", "/requests/targets", REQUESTS, Does::Read),
    gate_of("get", "/requests/targets/bindings", REQUESTS, Does::Read),
    gate_of(
        "put",
        "/requests/targets/bindings",
        REQUESTS,
        Does::Change("policies"),
    ),
    gate_of("get", "/requests/policies", REQUESTS, Does::Read),
    gate_of(
        "get",
        "/requests/policies/decisions/{id}",
        REQUESTS,
        Does::Read,
    ),
    gate_of(
        "put",
        "/requests/policies",
        REQUESTS,
        Does::Change("policies"),
    ),
    gate_of("post", "/requests/policies/simulate", REQUESTS, Does::Read),
    gate_of(
        "get",
        "/requests/intents/{id}/episode",
        REQUESTS,
        Does::Read,
    ),
    gate_of(
        "post",
        "/requests/intents/{id}/episode/approve",
        REQUESTS,
        Does::Change("decisions"),
    ),
    gate_of(
        "post",
        "/requests/intents/{id}/episode/import",
        REQUESTS,
        Does::Change("decisions"),
    ),
    gate_of(
        "post",
        "/requests/intents/{id}/episode/verify",
        REQUESTS,
        Does::Change("decisions"),
    ),
    gate_of(
        "post",
        "/requests/intents/{id}/approve",
        REQUESTS,
        Does::Change("decisions"),
    ),
    gate_of(
        "post",
        "/requests/intents/{id}/decline",
        REQUESTS,
        Does::Change("decisions"),
    ),
    gate_of(
        "post",
        "/requests/intents/{id}/search",
        REQUESTS,
        Does::Change("decisions"),
    ),
    gate_of(
        "post",
        "/requests/intents/{id}/retry",
        REQUESTS,
        Does::Change("decisions"),
    ),
];

/// The routes that read with a POST: every key may call them.
pub const PLAIN: &[(&str, &str)] = &[
    ("post", "/releases/parse"),
    ("post", "/releases/score"),
    ("post", "/releases/shadow/parse"),
    ("post", "/policy/simulate"),
    ("post", "/profiles/preview"),
    ("post", "/naming/preview"),
    ("post", "/processing/rules/preview"),
    ("post", "/processing/plans"),
    ("post", "/integrations/{id}/test"),
];

/// Installation setup and API key administration are the owner's alone. Who the owners are is
/// the configuration's (`SINGULARR_OWNER_EMAILS`): no route changes it.
pub const OWNER_ONLY: &[(&str, &str)] = &[
    ("post", "/acquire/decisions/{id}/replay"),
    ("get", "/activity/deliveries"),
    ("get", "/home-movies/{id}/facts"),
    ("post", "/home-movies/{id}/process"),
    ("post", "/imports"),
    ("get", "/imports/folder"),
    ("post", "/imports/folder"),
    ("get", "/imports/methods"),
    ("get", "/imports/{id}/match"),
    ("post", "/imports/{id}/match"),
    ("post", "/imports/{id}/upgrade"),
    (
        "get",
        "/metadata/titles/{kind}/{tmdb}/artwork/{role}/{revision}",
    ),
    ("get", "/processing/rules/movie-observations"),
    ("get", "/processing/rules/movie-review"),
    ("get", "/journal/{id}/movie-duration"),
    ("get", "/journal/{id}/movie-history"),
    ("get", "/journal/{id}/movie-recycle-bin"),
    ("get", "/requests/updates/{id}/preview"),
    ("post", "/requests/updates/{id}/replay"),
    ("get", "/requests/watchlists"),
    ("put", "/requests/watchlists/{account}"),
    ("get", "/requests/letters"),
    ("put", "/requests/letters"),
    ("post", "/requests/letters/preview"),
    ("post", "/requests/letters/test"),
    ("get", "/requests/recipients"),
    ("post", "/requests/recipients/{account}/invite"),
    ("delete", "/requests/recipients/{id}"),
    ("get", "/requests/migrations/seerr/source"),
    ("post", "/requests/migrations/seerr/preview"),
    ("post", "/requests/migrations/seerr/apply"),
    ("get", "/requests/migrations/seerr/{id}"),
    ("get", "/requests/migrations/seerr/{id}/history"),
    (
        "post",
        "/requests/migrations/seerr/{id}/history/{request}/release",
    ),
    ("post", "/requests/migrations/seerr/{id}/open"),
    ("post", "/requests/migrations/seerr/{id}/rollback"),
    ("post", "/requests/migrations/seerr/{id}/retire"),
    ("get", "/requests/cutover"),
    ("get", "/requests/viewers"),
    ("get", "/requests/viewers/policy"),
    ("put", "/requests/viewers/policy"),
    ("put", "/requests/viewers/{plex_account_id}"),
    ("post", "/notifications/deliveries/{id}/replay"),
    ("get", "/notifications/devices/key"),
    ("post", "/notifications/devices"),
    ("post", "/requests/removals"),
    ("post", "/manager-folders/{id}/browse"),
    ("post", "/manager-folders/{id}/save"),
    ("get", "/takeovers"),
    ("get", "/takeovers/{id}"),
    ("get", "/takeovers/{id}/plan"),
    ("post", "/takeovers/{id}/pause"),
    ("post", "/takeovers/{id}/profiles"),
    ("post", "/takeovers/{id}/resume"),
    ("get", "/takeovers/{id}/scores"),
    ("get", "/takeovers/{id}/work"),
    ("get", "/manager-connections/{id}"),
    ("put", "/manager-connections/{id}"),
    ("get", "/service-connections/{id}"),
    ("put", "/service-connections/{id}"),
    ("delete", "/service-connections/{id}"),
    ("post", "/service-connections/find"),
    ("get", "/integrations/plex/connection"),
    ("put", "/integrations/plex/connection"),
    ("delete", "/integrations/plex/connection"),
    ("get", "/setup/impact"),
    ("get", "/setup/comparison"),
    ("post", "/setup/monitoring-transfer"),
    ("get", "/setup"),
    ("get", "/setup/managers"),
    ("patch", "/setup"),
    ("post", "/settings/credential"),
    ("get", "/keys"),
    ("post", "/keys"),
    ("get", "/keys/grants"),
    ("delete", "/keys/{id}"),
    ("post", "/signout"),
    ("get", "/account"),
    ("put", "/account/password"),
    ("get", "/account/sessions"),
    ("delete", "/account/sessions/{id}"),
    ("post", "/account/second-factor"),
    ("delete", "/account/second-factor"),
    ("post", "/account/second-factor/confirm"),
    ("post", "/account/recovery-codes"),
    // The hold after a restore: its view and its resume.
    ("get", "/hold"),
    ("post", "/hold/resume"),
];

/// The routes of [`OWNER_ONLY`] that no key passes, full control or not ([`Caller::signed_in`]): a
/// key never makes or revokes a key, reaches the owner's sign-in, reads a stored password, turns
/// notices on for a browser or ends the hold after a restore, which refuses every key.
pub fn signed_in_only(method: &str, path: &str) -> bool {
    match path {
        "/keys" | "/keys/{id}" | "/hold/resume" => method != "get",
        "/settings/credential" | "/signout" => true,
        _ => path.starts_with("/account") || path.starts_with("/notifications/devices"),
    }
}

/// The steps that start the owner's session (`singularr_platform::signin`): before any caller,
/// so outside the read check and this one. Each takes a secret, is throttled and carries the
/// CSRF cookie's value.
pub const SIGN_IN: &[(&str, &str)] = &[
    ("post", "/signin"),
    ("post", "/signin/setup"),
    ("post", "/signin/reset"),
];

/// Singularr's own changes, area by area, that a grant can be narrowed to (`singularr: [...]`).
pub const CHANGES: &[(Area, &str, &str)] = &[
    (Area::Acquire, "imports", "Retry, cancel and update imports"),
    (
        Area::Acquire,
        "monitoring",
        "Choose what Native libraries want, which adds titles to the catalog; removing a library's choices removes the titles only they held",
    ),
    (Area::Processing, "demand", "Report title demand"),
    (Area::Processing, "flows", "Change processing flows"),
    (Area::Processing, "rules", "Change processing rules"),
    (Area::Processing, "runs", "Start, retry and cancel runs"),
    (Area::Processing, "queue", "Change the queue"),
    (
        Area::Processing,
        "protections",
        "Protect titles from processing and clear their protection",
    ),
    (
        Area::Library,
        "configuration",
        "Configure libraries; archiving one removes the titles only its choices held",
    ),
    (Area::Library, "scans", "Scan folders"),
    (Area::Library, "home-movies", "Annotate home movies"),
    (Area::Library, "jobs", "Run jobs"),
    (Area::Settings, "settings", "Change settings"),
    (
        Area::Settings,
        "indexers",
        "Manage indexers and what they collect",
    ),
    (Area::Settings, "access", "Change integration access"),
    (Area::Settings, "profiles", "Change quality profiles"),
    (Area::Settings, "naming", "Change naming"),
    (Area::Settings, "notifications", "Change notifications"),
    (
        Area::Files,
        "automation",
        "Change when a library searches, upgrades, finds subtitles and removes titles",
    ),
    (
        Area::Files,
        "files",
        "Rename, delete and restore library files, and bring back originals",
    ),
    (
        Area::Files,
        "subtitles",
        "Find, download, make, translate and remove subtitles",
    ),
    (
        Area::Files,
        "cleanup",
        "Keep titles that would leave, or stop keeping them",
    ),
    (
        Area::Requests,
        "decisions",
        "Approve, decline, search and retry requests",
    ),
    (Area::Requests, "reports", "Resolve viewer reports"),
    (
        Area::Requests,
        "policies",
        "Change request policies and destinations",
    ),
];

/// The areas as the API page names them, with what each holds.
const AREAS: &[(Area, &str, &str)] = &[
    (Area::Acquire, "Acquire", "Search, grab, import and remove"),
    (
        Area::Processing,
        "Processing",
        "Send, worker actions, flows, runs and the queue",
    ),
    (
        Area::Library,
        "Library",
        "Folder scans, home movies and jobs",
    ),
    (
        Area::Settings,
        "Settings",
        "Settings, integration access, profiles, naming and notifications",
    ),
    (Area::Stats, "Statistics", "Play statistics"),
    (
        Area::Files,
        "Library files",
        "Automatic search, library files, subtitles and cleanup",
    ),
    (
        Area::Requests,
        "Requests",
        "Request decisions, viewer reports and policies",
    ),
];

pub use crate::acquire::acts::{ACQUIRE_ACTIONS, area_of_act};

/// The area of an integration's action: a manager's search, grab, import or removal is
/// acquire's, and so are a download client's grab and removal, the placement worker's `place` and a media
/// server's `scan`.
fn area_of_action(state: &AppState, integration: &str, action: &str) -> Area {
    let client_grab = [crate::acquire::grabs::GRAB, crate::acquire::cleanup::REMOVE]
        .contains(&action)
        && state.config.downloads.iter().any(|c| c.id == integration);
    // The placement worker's `place`: an import's, Acquire's.
    let placement =
        integration == crate::engines::access::PLACEMENT && action == crate::engines::access::PLACE;
    // A media server's `scan`: an import's Scan again, Acquire's.
    let server_scan =
        action == crate::engines::plex::SCAN && state.engines.library_server(integration).is_some();
    if (state.engines.arr(integration).is_some() && ACQUIRE_ACTIONS.contains(&action))
        || client_grab
        || placement
        || server_scan
    {
        Area::Acquire
    } else {
        Area::Processing
    }
}

/// What a key can be granted here, area by area: Singularr's own changes and the actions of each
/// configured integration in the area.
pub fn grantable(state: &AppState) -> Vec<GrantableArea> {
    AREAS
        .iter()
        .map(|(area, label, detail)| {
            let mut integrations = Vec::new();
            let own: Vec<GrantableAction> = CHANGES
                .iter()
                .filter(|(a, _, _)| a == area)
                .map(|(_, id, label)| GrantableAction {
                    id: id.to_string(),
                    label: label.to_string(),
                })
                .collect();
            if !own.is_empty() {
                integrations.push(GrantableIntegration {
                    id: SINGULARR.to_string(),
                    name: "Singularr".to_string(),
                    actions: own,
                });
            }
            for i in &state.config.integrations {
                let access = state.engines.access.of(&i.id);
                let actions: Vec<GrantableAction> = access
                    .actions
                    .iter()
                    // The scheduled job acts on the viewer's behalf. A key
                    // cannot submit or settle requests by managing this action.
                    .filter(|a| {
                        !(i.kind == crate::core::config::IntegrationType::Seerr
                            && a.id == "request")
                    })
                    .filter(|a| area_of_action(state, &i.id, a.id) == *area)
                    .map(|a| GrantableAction {
                        id: a.id.to_string(),
                        label: a.label.to_string(),
                    })
                    .collect();
                if !actions.is_empty() {
                    integrations.push(GrantableIntegration {
                        id: i.id.clone(),
                        name: i.name.clone(),
                        actions,
                    });
                }
            }
            // The placement worker, when its socket is configured: its `place` is Acquire's.
            if let Some(worker) = crate::engines::access::placement(&state.config)
                && area_of_action(state, &worker.id, crate::engines::access::PLACE) == *area
            {
                integrations.push(GrantableIntegration {
                    id: worker.id.clone(),
                    name: worker.name.clone(),
                    actions: worker
                        .actions
                        .iter()
                        // Only the owner can run a recording. Keys may place downloads.
                        .filter(|a| a.id == crate::engines::access::PLACE)
                        .map(|a| GrantableAction {
                            id: a.id.to_string(),
                            label: a.label.to_string(),
                        })
                        .collect(),
                });
            }
            GrantableArea {
                area: *area,
                label: label.to_string(),
                detail: detail.to_string(),
                integrations,
            }
        })
        .collect()
}

/// The gate of a route, by its method and its path under `/api/v1`.
pub fn gate_for(method: &str, path: &str) -> Option<&'static Gate> {
    GATES.iter().find(|g| g.method == method && g.path == path)
}

/// Whether a caller may call a route, before its handler runs. `path` is the router's (under
/// `/api/v1`); `None` when the request names no route: the fallback answers a read, and a key's
/// change is refused (a route the check cannot name is never open to a key).
pub fn decide(caller: &Caller, method: &str, path: Option<&str>) -> Result<(), AppError> {
    let method = if method == "head" { "get" } else { method };
    let Some(path) = path else {
        return match caller {
            Caller::Key { .. } if method != "get" => Err(AppError::Forbidden(
                "No key may call a route the check cannot name.".to_string(),
            )),
            _ => Ok(()),
        };
    };
    if let Some(g) = gate_for(method, path) {
        if !g.areas.iter().any(|a| caller.allows(Need::read(*a))) {
            let names: Vec<String> = g
                .areas
                .iter()
                .map(|a| format!("`{}`", a.as_str()))
                .collect();
            return Err(AppError::Forbidden(format!(
                "This key has no {} grant.",
                names.join(" or ")
            )));
        }
        if let Does::Change(change) = g.does {
            caller.may(Need::change(g.areas[0], change))?;
        }
        return Ok(());
    }
    if OWNER_ONLY.contains(&(method, path)) {
        if signed_in_only(method, path) {
            return if path.starts_with("/notifications/devices") {
                device_owner(caller)
            } else {
                caller.signed_in(match path {
                    "/settings/credential" => "Reading a service credential",
                    "/hold/resume" => "The hold after a restore and its resume",
                    p if p == "/signout" || p.starts_with("/account") => "The owner's account",
                    _ => "API keys",
                })
            };
        }
        // Full control: what the owner does, a key with it does too.
        if caller.full() {
            return Ok(());
        }
        if matches!(
            path,
            "/processing/rules/movie-observations" | "/processing/rules/movie-review"
        ) {
            return caller.owner_only("Movie import checks").map_err(|_| {
                AppError::Forbidden("Only the owner can review movie import checks.".into())
            });
        }
        if path == "/journal/{id}/movie-recycle-bin" {
            return caller.owner_only("Movie recycle bin").map_err(|_| {
                AppError::Forbidden("Only the owner may check the movie recycle bin.".to_owned())
            });
        }
        if path == "/journal/{id}/movie-history" {
            return caller.owner_only("Movie import history").map_err(|_| {
                AppError::Forbidden("Only the owner may check movie import history.".to_owned())
            });
        }
        if path == "/journal/{id}/movie-duration" {
            return caller.owner_only("Movie file length").map_err(|_| {
                AppError::Forbidden("Only the owner may measure a movie file.".to_owned())
            });
        }
        if path == "/metadata/titles/{kind}/{tmdb}/artwork/{role}/{revision}" {
            return caller.owner_only("Title artwork").map_err(|_| {
                AppError::Forbidden("Only the owner may read this title image.".to_owned())
            });
        }
        if matches!(path, "/imports" | "/imports/{id}/match") {
            return caller
                .owner_only("Importing by hand")
                .map_err(|_| AppError::Forbidden("Only the owner can import by hand.".into()));
        }
        if path == "/imports/{id}/upgrade" {
            return caller.owner_only("Native replacements").map_err(|_| {
                AppError::Forbidden("Only the owner can replace an imported file.".into())
            });
        }
        if path == "/acquire/decisions/{id}/replay" {
            return caller.owner_only("Native decision history");
        }
        if path == "/activity/deliveries" {
            return caller.owner_only("Delivery history");
        }
        if path == "/home-movies/{id}/process" {
            return caller.owner_only("Processing a recording");
        }
        if path == "/home-movies/{id}/facts" {
            return caller.owner_only("Recording media details").map_err(|_| {
                AppError::Forbidden("Only the owner may read recording media details.".to_owned())
            });
        }
        if path == "/notifications/deliveries/{id}/replay" {
            return replay_owner(caller);
        }
        if path == "/requests/cutover" {
            return caller.owner_only("Request cutover");
        }
        if path.starts_with("/requests/watchlists") {
            return caller.owner_only("Watchlist access");
        }
        if path.starts_with("/requests/recipients")
            || path.starts_with("/requests/letters")
            || path.starts_with("/requests/updates/")
        {
            return caller.owner_only("Request mail");
        }
        if path.starts_with("/requests/migrations/") {
            return caller.owner_only("Seerr transfer");
        }
        return caller.owner_only(if path.starts_with("/requests/viewers") {
            "Viewer portal access"
        } else if path == "/requests/removals" {
            "Request and account removals"
        } else if path.starts_with("/manager-folders/") {
            "Manager folders"
        } else if path.starts_with("/takeovers") {
            "Takeovers"
        } else if path == "/manager-connections/{id}" {
            "Manager connection credentials"
        } else if path == "/service-connections/find" {
            "Service discovery"
        } else if path == "/service-connections/{id}" {
            "Service connection credentials"
        } else if path == "/integrations/plex/connection" {
            "Plex connection credentials"
        } else if matches!(
            path,
            "/setup"
                | "/setup/managers"
                | "/setup/impact"
                | "/setup/comparison"
                | "/setup/monitoring-transfer"
        ) {
            "Installation setup"
        } else if path.starts_with("/hold") {
            "The hold after a restore and its resume"
        } else {
            "API keys"
        });
    }
    if method == "get" || PLAIN.contains(&(method, path)) {
        return Ok(());
    }
    let method = method.to_ascii_uppercase();
    match caller {
        Caller::Owner { .. } => Ok(()),
        Caller::Key { .. } => Err(no_such_call(&method, path)),
    }
}

/// What a key hears about a call no table names: that the path takes other calls, which is not a
/// question of its grants, or that no key may make it.
fn no_such_call(method: &str, path: &str) -> AppError {
    let calls = calls_of(path);
    if calls.is_empty() {
        return AppError::Forbidden(format!("No key may call {method} {path}."));
    }
    AppError::not_found(format!(
        "There is no {method} {path}. It takes {}.",
        calls.join(", ")
    ))
}

/// The methods the tables name for a path, in upper case.
fn calls_of(path: &str) -> Vec<String> {
    let gated = GATES.iter().map(|g| (g.method, g.path));
    let named = gated.chain(OWNER_ONLY.iter().copied());
    let mut calls: Vec<String> = named
        .chain(PLAIN.iter().copied())
        .filter(|(_, p)| *p == path)
        .map(|(m, _)| m.to_ascii_uppercase())
        .collect();
    calls.sort();
    calls.dedup();
    calls
}

/// The table's check for every route, after the read check left the caller in the request. A
/// request without a caller goes on: its handler answers 401.
pub async fn gate(req: Request, next: Next) -> Response {
    if let Some(caller) = req.extensions().get::<Caller>() {
        let method = req.method().as_str().to_ascii_lowercase();
        let path = req
            .extensions()
            .get::<MatchedPath>()
            .map(|m| m.as_str().strip_prefix("/api/v1").unwrap_or(m.as_str()));
        if let Err(e) = decide(caller, &method, path) {
            return e.into_response();
        }
    }
    next.run(req).await
}

/// The grant a route needs, in a line of its OpenAPI description. Where it names the owner, a key
/// with full control counts as the owner, except for what only a signed-in owner does.
pub fn grant_line(method: &str, path: &str) -> String {
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    let line = owner_line(method, path);
    let owners = OWNER_ONLY.contains(&(method, path))
        || line.to_lowercase().contains("only the owner")
        || line.contains("only to the owner");
    if owners && !signed_in_only(method, path) {
        return format!("{line} A key with `full` counts as the owner.");
    }
    line
}

fn owner_line(method: &str, path: &str) -> String {
    if path == "/health" {
        return "**Grant:** none; no sign-in.".to_string();
    }
    if path == "/signin" || SIGN_IN.contains(&(method, path)) {
        return "**Grant:** none; no sign-in. The step before a session: no key calls it."
            .to_string();
    }
    if (path == "/signout" || path.starts_with("/account")) && OWNER_ONLY.contains(&(method, path))
    {
        return "**Grant:** the owner's alone. A key never reads or changes the owner's account."
            .to_string();
    }
    if path.starts_with("/requests/watchlists") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone may manage Watchlist permissions.".into();
    }
    if (path.starts_with("/requests/recipients")
        || path.starts_with("/requests/letters")
        || path.starts_with("/requests/updates/"))
        && OWNER_ONLY.contains(&(method, path))
    {
        return "**Grant:** the owner alone may manage request mail.".into();
    }
    if path.starts_with("/requests/migrations/") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone may preview, apply, retire or reverse the transfer."
            .into();
    }
    if path == "/requests/cutover" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone may review request cutover readiness.".into();
    }
    if path.starts_with("/requests/viewers") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. The owner manages access to the viewer portal."
            .into();
    }
    if path == "/notifications/deliveries/{id}/replay" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. Replay preserves the signed delivery ID.".into();
    }
    if path.starts_with("/notifications/devices") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. A device is turned on from its own browser.".into();
    }
    if path == "/requests/removals" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. A removed account's portal sessions end with it."
            .to_owned();
    }
    if path == "/settings/credential" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's same-origin browser session only.".into();
    }
    if path.starts_with("/manager-folders/") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone. Save requires Radarr's manage-folders action. A movie assignment also requires edit.".to_string();
    }
    if path.starts_with("/takeovers") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone. Pause and resume require the service's own permission for it: pause-search, pause-work or pause-requests."
            .to_string();
    }
    if path == "/manager-connections/{id}" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone can maintain a workspace manager credential."
            .to_owned();
    }
    if path == "/service-connections/{id}" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone can connect a service or disconnect it.".to_owned();
    }
    if path == "/service-connections/find" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner alone can look for services on the network.".to_owned();
    }
    if path == "/integrations/plex/connection" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. The owner manages Plex connection credentials."
            .to_owned();
    }
    if matches!(
        path,
        "/processing/rules/movie-observations" | "/processing/rules/movie-review"
    ) && OWNER_ONLY.contains(&(method, path))
    {
        return "**Grant:** the owner's alone. Only the owner can review movie import checks."
            .to_string();
    }
    if path == "/journal/{id}/movie-recycle-bin" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. Only the owner may check the movie recycle bin."
            .to_string();
    }
    if path == "/journal/{id}/movie-history" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. Only the owner may check movie import history."
            .to_string();
    }
    if path == "/journal/{id}/movie-duration" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. Only the owner may measure a movie file."
            .to_string();
    }
    if path == "/metadata/titles/{kind}/{tmdb}/artwork/{role}/{revision}"
        && OWNER_ONLY.contains(&(method, path))
    {
        return "**Grant:** the owner's alone. Only the owner may read this title image."
            .to_owned();
    }
    if matches!(path, "/imports" | "/imports/{id}/match") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. Only the owner can import by hand.".into();
    }
    if path == "/imports/{id}/upgrade" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. Confirmation needs both placement actions, place and replace-import.".into();
    }
    if path == "/acquire/decisions/{id}/replay" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** only the owner may replay a Native decision.".to_owned();
    }
    if path == "/activity/deliveries" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** only the owner may read delivery history.".to_string();
    }
    if path == "/home-movies/{id}/process" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** only the owner may process a recording.".to_string();
    }
    if path == "/home-movies/{id}/facts" && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. Only the owner may read recording media details."
            .to_string();
    }
    if matches!(
        path,
        "/setup"
            | "/setup/managers"
            | "/setup/impact"
            | "/setup/comparison"
            | "/setup/monitoring-transfer"
    ) && OWNER_ONLY.contains(&(method, path))
    {
        return "**Grant:** the owner's alone. The owner controls installation setup.".to_string();
    }
    if method == "get" && path.starts_with("/keys") {
        return "**Grant:** the owner's alone.".to_string();
    }
    if path.starts_with("/hold") && OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. While held, every key is refused (409).".to_string();
    }
    if OWNER_ONLY.contains(&(method, path)) {
        return "**Grant:** the owner's alone. A key never makes, widens or revokes a key."
            .to_string();
    }
    if method == "get"
        && matches!(
            path,
            "/processing" | "/processing/runs" | "/processing/queue"
        )
    {
        return "**Grant:** recording runs are visible only to the owner.".to_string();
    }
    if method == "get" && path == "/processing/runs/{id}/reports/{report}" {
        return "**Grant:** only the owner may read recording reports.".to_string();
    }
    if method == "get" && path == "/processing/runs/{id}" {
        return "**Grant:** only the owner may read trial or recording details. Every key may read other runs."
            .into();
    }
    let Some(g) = gate_for(method, path) else {
        return "**Grant:** none. The owner and every key may call it.".to_string();
    };
    let area = g.areas[0].as_str();
    match g.does {
        Does::Read if g.areas == ACTS => "**Grant:** the act's area: `acquire` for a manager's \
            search, grab, import or removal, else `processing`; whole or narrowed. Only the owner may read a trial or recording act."
            .to_string(),
        Does::Read => format!("**Grant:** `{area}`, whole or narrowed."),
        Does::Change("runs") if path == "/processing/rules/{id}/log/{entry}/retry" => {
            format!("**Grant:** `{area}`, or `{area}` narrowed to `{SINGULARR}: runs`, the worker's `enqueue` and the manager actions needed for the file.")
        }
        Does::Change("runs") if path.starts_with("/processing/runs/{id}/") => {
            format!(
                "**Grant:** `{area}`, or `{area}` narrowed to `{SINGULARR}: runs`. Only the owner may change a trial or recording run."
            )
        }
        Does::Change(change) => {
            let line =
                format!("**Grant:** `{area}`, or `{area}` narrowed to `{SINGULARR}: {change}`.");
            match also(path) {
                Some(more) => format!("{line} {more}"),
                None => line,
            }
        }
        Does::Act([]) => "**Grant:** the act's area (`acquire` for a manager's search, grab, \
            import or removal, else `processing`), or that area narrowed to the act's own \
            integration and action. Only the owner may settle a trial or recording act."
            .to_string(),
        Does::Act(actions) => {
            let listed: Vec<String> = actions.iter().map(|a| format!("`{a}`")).collect();
            let mut line = format!(
                "**Grant:** `{area}`, or `{area}` narrowed to the integration's {}.",
                listed.join(" and ")
            );
            if path == "/processing/runs" {
                line.push_str(&format!(
                    " A run of the processing controller's worker: `{area}`, or `{area}` \
                     narrowed to `{SINGULARR}: runs`. Only the owner may start a trial."
                ));
            } else if path == "/processing/rules/{id}/run" {
                line.push_str(&format!(
                    " The `send` action is for a bridge. For a controller flow, a narrowed grant must include `{SINGULARR}: runs` and the worker's `enqueue`. A file can also require manager actions for hand-back."
                ));
            }
            line
        }
    }
}

/// What else has to allow a change of a library's files: the access of the service that makes it.
fn also(path: &str) -> Option<&'static str> {
    Some(match path {
        "/acquire/libraries/{library}/files/changes" | "/acquire/file-changes/{id}/undo" => {
            "The placement worker needs `rename-files`, `delete-files` or `move-folders`."
        }
        "/acquire/replacements/{act}/undo" => {
            "The placement worker needs `place` and `replace-import`."
        }
        "/acquire/subtitles/{id}/remove" => "The placement worker needs `write-subtitles`.",
        "/acquire/subtitles/take" => {
            "OpenSubtitles.com needs `download-subtitles`, and the placement worker `write-subtitles`."
        }
        "/acquire/subtitles/make" => {
            "The Whisper service needs `make-subtitles`, and the placement worker `write-subtitles`."
        }
        "/acquire/subtitles/translate" => {
            "The AI service needs `translate-subtitles`, and the placement worker `write-subtitles`."
        }
        "/requests/intents/{id}/episode/import" => "The manager needs its import access.",
        _ => return None,
    })
}

/// Every operation of the document gets the line of its grant at the end of its description.
pub fn annotate(doc: &mut utoipa::openapi::OpenApi) {
    for (path, item) in doc.paths.paths.iter_mut() {
        for (method, op) in [
            ("get", item.get.as_mut()),
            ("post", item.post.as_mut()),
            ("put", item.put.as_mut()),
            ("patch", item.patch.as_mut()),
            ("delete", item.delete.as_mut()),
        ] {
            let Some(op) = op else {
                continue;
            };
            let line = grant_line(method, path);
            op.description = Some(
                match op.description.take().filter(|d| !d.trim().is_empty()) {
                    Some(text) => format!("{text}\n\n{line}"),
                    None => line,
                },
            );
        }
    }
}

pub(super) fn device_owner(caller: &Caller) -> Result<(), AppError> {
    caller.signed_in("Devices").map_err(|_| {
        AppError::Forbidden("Only the owner can turn notifications on for a device.".to_string())
    })
}

pub(super) fn replay_owner(caller: &Caller) -> Result<(), AppError> {
    caller.owner_only("Webhook replays").map_err(|_| {
        AppError::Forbidden("Only the owner can replay a webhook delivery.".to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::Grant;

    fn key(grants: Vec<Grant>) -> Caller {
        Caller::Key {
            id: 7,
            name: "program".into(),
            grants,
        }
    }

    /// Each route of the table once; each change one of Singularr's own in the route's area; each
    /// action of an act a word an action id can be.
    #[test]
    fn the_table_names_each_route_once_and_only_known_changes() {
        let mut seen = std::collections::BTreeSet::new();
        for g in GATES {
            assert!(
                seen.insert((g.method, g.path)),
                "{} {} twice",
                g.method,
                g.path
            );
            assert!(
                !g.areas.is_empty() && !g.areas.contains(&Area::All),
                "{g:?}"
            );
            match g.does {
                Does::Change(change) => assert!(
                    CHANGES
                        .iter()
                        .any(|(a, id, _)| *a == g.areas[0] && *id == change),
                    "{} {}: `{change}` is not a change of {:?}",
                    g.method,
                    g.path,
                    g.areas[0]
                ),
                Does::Act(actions) => {
                    for a in actions {
                        assert!(
                            a.chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                            "{a}"
                        );
                    }
                }
                Does::Read => {}
            }
            assert!(
                !PLAIN.contains(&(g.method, g.path)),
                "{} {}",
                g.method,
                g.path
            );
            assert!(
                !OWNER_ONLY.contains(&(g.method, g.path)),
                "{} {}",
                g.method,
                g.path
            );
        }
        for (area, id, label) in CHANGES {
            assert!(Area::EACH.contains(area) && !id.is_empty() && !label.is_empty());
        }
        // Every area a route needs has its name on the API page.
        for area in Area::EACH {
            assert!(AREAS.iter().any(|(a, _, _)| *a == area), "{area:?}");
        }
    }

    /// The owner passes every route; a key passes a route its grants cover and no other; no key
    /// passes the keys' routes; a key on a route the table does not know is refused unless the
    /// route reads.
    #[test]
    fn the_check_lets_the_owner_and_the_granted_keys_through() {
        let owner = Caller::Owner {
            email: "owner@example.com".into(),
        };
        let reader = key(Vec::new());
        let everything = key(vec![Grant::whole(Area::All)]);
        for g in GATES {
            assert!(decide(&owner, g.method, Some(g.path)).is_ok());
            assert!(decide(&everything, g.method, Some(g.path)).is_ok());
            assert!(
                matches!(
                    decide(&reader, g.method, Some(g.path)),
                    Err(AppError::Forbidden(_))
                ),
                "{} {}",
                g.method,
                g.path
            );
            let granted = key(vec![Grant::whole(g.areas[0])]);
            assert!(decide(&granted, g.method, Some(g.path)).is_ok());
            // Every other area whole, this one not: refused.
            let others: Vec<Grant> = Area::EACH
                .into_iter()
                .filter(|a| !g.areas.contains(a))
                .map(Grant::whole)
                .collect();
            assert!(
                decide(&key(others), g.method, Some(g.path)).is_err(),
                "{} {}",
                g.method,
                g.path
            );
            // The area narrowed to one of Singularr's other changes: a change is refused, the
            // rest goes on to the route's own check.
            let narrowed = key(vec![Grant::only(g.areas[0], &[(SINGULARR, &["other"])])]);
            assert_eq!(
                decide(&narrowed, g.method, Some(g.path)).is_ok(),
                !matches!(g.does, Does::Change(_)),
                "{} {}",
                g.method,
                g.path
            );
        }
        let full = key(vec![Grant::whole(Area::Full)]);
        for g in GATES {
            assert!(decide(&full, g.method, Some(g.path)).is_ok(), "{}", g.path);
        }
        for (method, path) in OWNER_ONLY {
            assert!(decide(&owner, method, Some(path)).is_ok());
            assert!(decide(&everything, method, Some(path)).is_err(), "{path}");
            assert_eq!(
                decide(&full, method, Some(path)).is_ok(),
                !signed_in_only(method, path),
                "{method} {path}"
            );
        }
        assert!(decide(&full, "post", Some("/setup/monitoring-transfer")).is_ok());
        for (method, path) in [
            ("post", "/keys"),
            ("delete", "/keys/{id}"),
            ("put", "/account/password"),
            ("get", "/account/sessions"),
            ("delete", "/account/second-factor"),
            ("post", "/settings/credential"),
            ("post", "/notifications/devices"),
            ("post", "/hold/resume"),
            ("post", "/signout"),
        ] {
            assert!(decide(&full, method, Some(path)).is_err(), "{path}");
        }
        assert!(decide(&full, "post", Some("/no-such-route")).is_err());
        assert!(decide(&full, "post", None).is_err());
        for (method, path) in PLAIN {
            assert!(decide(&reader, method, Some(path)).is_ok(), "{path}");
        }
        assert!(decide(&reader, "get", Some("/titles")).is_ok());
        assert!(decide(&reader, "head", Some("/titles")).is_ok());
        // Who watches what now is the `stats` grant's, as the play statistics are.
        assert!(matches!(
            decide(&reader, "get", Some("/server/sessions")),
            Err(AppError::Forbidden(_))
        ));
        assert!(
            decide(
                &key(vec![Grant::whole(Area::Stats)]),
                "get",
                Some("/server/sessions")
            )
            .is_ok()
        );
        assert!(decide(&reader, "post", Some("/no-such-route")).is_err());
        assert!(decide(&everything, "post", Some("/no-such-route")).is_err());
        let poster = Some("/server/sessions/{id}/poster");
        assert!(decide(&reader, "get", poster).is_err());
        assert!(decide(&key(vec![Grant::whole(Area::Stats)]), "get", poster).is_ok());
        // No route named: the fallback answers a read; a key's change is refused, the owner's not.
        assert!(decide(&reader, "get", None).is_ok(), "the fallback answers");
        assert!(decide(&everything, "post", None).is_err());
        assert!(decide(&owner, "post", None).is_ok());
    }

    /// The lines of the document: one per kind of gate.
    #[test]
    fn each_kind_of_route_has_its_grant_line() {
        assert!(grant_line("get", "/api/v1/titles").contains("every key"));
        assert!(grant_line("get", "/api/v1/health").contains("no sign-in"));
        assert!(grant_line("post", "/api/v1/keys").contains("owner's alone"));
        assert!(!grant_line("post", "/api/v1/keys").contains("`full`"));
        assert!(!grant_line("put", "/api/v1/account/password").contains("`full`"));
        assert!(!grant_line("get", "/api/v1/titles").contains("`full`"));
        assert!(grant_line("post", "/api/v1/setup/monitoring-transfer").contains("`full`"));
        assert!(grant_line("get", "/api/v1/keys").contains("`full`"));
        assert!(grant_line("get", "/api/v1/stats/plays").contains("`stats`"));
        assert!(grant_line("get", "/api/v1/server/sessions").contains("`stats`"));
        assert!(
            grant_line("patch", "/api/v1/settings").contains("`singularr: settings`"),
            "{}",
            grant_line("patch", "/api/v1/settings")
        );
        assert!(
            grant_line(
                "post",
                "/api/v1/processing/workers/{service}/nodes/{node}/pause"
            )
            .contains("`pause`")
        );
        assert!(grant_line("post", "/api/v1/acts/{id}/cancel").contains("act's own"));
        assert!(grant_line("post", "/api/v1/processing/runs").contains("`singularr: runs`"));
        let rule = grant_line("post", "/api/v1/processing/rules/{id}/run");
        for grant in ["`send`", "`singularr: runs`", "`enqueue`"] {
            assert!(rule.contains(grant), "{rule}");
        }
        assert!(!rule.contains("trial"));
    }
}
