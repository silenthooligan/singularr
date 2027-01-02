//! `GET /api/v1/journal`: the journal as the Journal page draws it (`web/data/journal.json`).
//! Every event comes with who or what made it (`actor` as `{kind, id, name}`), what it is about
//! (`subject` as `{type, id, label}`, a title by the id the pages link it with), and one line in
//! plain words written from its body. `routes::router` merges the route with one line.
//!
//! The kinds are the page's words, `<subject>.<verb>` (`request.created`, `file.upgraded`); the
//! stored kind is `code`. `GET /api/v1/events` and the event stream keep the stored kinds.

mod duration;
use super::routes::{ApiPath, ApiQuery};
use super::state::AppState;
use crate::catalog::store::{self as catalog_store, TitleRef};
use crate::core::auth::Caller;
use crate::core::error::AppError;
use crate::core::model::{Area, Event};
use crate::core::schema::ProblemDoc;
use crate::core::store as core_store;
use crate::core::units;
use axum::extract::State;
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use utoipa::OpenApi;

/// Events a page holds at most.
const MAX_LIMIT: u32 = 500;

/// Filters of `GET /api/v1/journal`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct JournalQuery {
    /// Events on the page, 1 to 500. Default 100.
    pub limit: Option<u32>,
    /// Only events older than this one (`e-123`, or `123`): the `next` of the page before.
    pub before: Option<String>,
    /// Kinds, separated by commas: the page's (`request.created`) or the stored ones
    /// (`request_added`).
    pub kind: Option<String>,
    /// Who made it, separated by commas: as the answer's actor writes it (`integration:radarr`,
    /// `user:owner@example.org`, `key:12` for the API key 12, `system:policy`) or as stored
    /// (`sync:radarr`, `key:12:Home Assistant`).
    pub actor: Option<String>,
    /// Words in the summary's facts: titles, names, files, kinds.
    pub q: Option<String>,
}

/// Who or what made an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JournalActor {
    /// `user` (a person: the owner, or a requester), `key` (a program), `integration` (what
    /// an integration reported), `system` (Singularr itself: the policy, a folder scan, the
    /// configuration, the portal).
    pub kind: String,
    pub id: String,
    pub name: String,
}

/// What an event is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JournalSubject {
    /// `title`, `download`, `integration`, `policy`, `key`, `request`, `account` (a Seerr
    /// account, by its id at the site), `album`, `tape`, `setting`.
    #[serde(rename = "type")]
    pub kind: String,
    /// A title's id is the pages' own: `movie-603`, `show-1396`.
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JournalEvent {
    /// `e-<seq>`.
    pub id: String,
    /// The journal's own number: a larger one was committed later.
    pub seq: i64,
    pub at: DateTime<Utc>,
    /// The page's word for it: `request.created`, `file.upgraded`, `integration.down`.
    pub kind: String,
    /// The stored kind: `request_added`, `copy_replaced`, `engine_down`.
    pub code: String,
    pub actor: JournalActor,
    pub subject: JournalSubject,
    /// What happened, in one line.
    pub summary: String,
    /// The event that led to this one: `e-<seq>`.
    pub cause: Option<String>,
    #[schema(value_type = Object)]
    pub body: Value,
}

/// One page of the journal, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JournalPage {
    pub events: Vec<JournalEvent>,
    /// The `before` of the next, older page; absent on the last page.
    pub next: Option<String>,
    /// The newest event's `seq`, for the stream (`/api/v1/events/stream?after=`).
    pub latest: i64,
}

/// What the summaries name: integrations, titles, the portal.
#[derive(Debug, Clone, Default)]
pub struct Names {
    /// Integration id to its name.
    pub integrations: BTreeMap<String, String>,
    pub titles: BTreeMap<i64, TitleRef>,
    /// The portal's name.
    pub portal: String,
}

impl Names {
    fn integration(&self, id: &str) -> String {
        self.integrations
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }
}

// Reading a body ---------------------------------------------------------------------------------

/// Written by Singularr's reading of the libraries it manages.
fn own(b: &Value) -> bool {
    text(b, "engine") == Some(crate::core::model::SINGULARR)
}

fn text<'a>(b: &'a Value, key: &str) -> Option<&'a str> {
    b.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn int(b: &Value, key: &str) -> Option<i64> {
    b.get(key).and_then(Value::as_i64)
}

fn flag(b: &Value, key: &str) -> bool {
    b.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn list(b: &Value, key: &str) -> Vec<String> {
    b.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn ints(b: &Value, key: &str) -> Vec<i32> {
    b.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default()
}

/// `a, b and c`.
fn and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The last part of a path: the file's name.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A file in words: `Bluray-1080p by QxR, 4.20 GB, score 410`.
fn file_words(c: &Value) -> String {
    let quality = text(c, "quality").or_else(|| text(c, "arr_quality"));
    let mut parts = Vec::new();
    match (quality, text(c, "group")) {
        (Some(q), Some(g)) => parts.push(format!("{q} by {g}")),
        (Some(q), None) => parts.push(q.to_string()),
        (None, Some(g)) => parts.push(format!("by {g}")),
        (None, None) => {
            if let Some(name) = text(c, "release_name") {
                parts.push(name.to_string());
            }
        }
    }
    if let Some(edition) = text(c, "edition") {
        parts.push(edition.to_string());
    }
    if let Some(bytes) = int(c, "size_bytes").filter(|b| *b > 0) {
        parts.push(units::size(bytes));
    }
    if let Some(score) = int(c, "score") {
        parts.push(format!("score {score}"));
    }
    if parts.is_empty() {
        "a file".to_string()
    } else {
        parts.join(", ")
    }
}

/// `S05E10`, `S01E01-E02`, `season 3`.
fn episode_part(b: &Value) -> Option<String> {
    let season = int(b, "season")?;
    let eps = ints(b, "episodes");
    Some(match eps.as_slice() {
        [] => format!("season {season}"),
        [one] => format!("S{season:02}E{one:02}"),
        [first, .., last] => format!("S{season:02}E{first:02}-E{last:02}"),
    })
}

/// A setting's value in words.
fn setting_words(key: Option<&str>, v: Option<&Value>) -> String {
    let v = v.unwrap_or(&Value::Null);
    if key == Some(crate::processing::setup::ROOTS)
        && let Some(rows) = v.as_array()
        && !rows.is_empty()
    {
        return rows
            .iter()
            .map(|row| {
                let id = text(row, "id").unwrap_or("Unknown root");
                let path = text(row, "path").unwrap_or("unknown folder");
                let cache = text(row, "cache").unwrap_or("unknown cache");
                format!("{id} at {path} (cache {cache})")
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    value_words(v)
}

fn value_words(v: &Value) -> String {
    match v {
        Value::Null => "none".to_string(),
        Value::String(s) if s.is_empty() => "none".to_string(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "on".to_string(),
        Value::Bool(false) => "off".to_string(),
        Value::Array(items) if items.is_empty() => "none".to_string(),
        Value::Array(items) => items.iter().map(value_words).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

/// `title_added` as words: `Title added`.
fn humanize(kind: &str) -> String {
    let words = kind.replace(['_', '.'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => "Event".to_string(),
    }
}

// Kinds --------------------------------------------------------------------------------------------

/// Every stored kind and the page's word for it. Three stored kinds have more than one: a title
/// added is `title.arrived` when the media server lists a wanted title for the first time, a
/// replaced file is `file.upgraded` when its score rose, and a request's change of status is
/// `request.<its new status>`.
pub const KINDS: &[(&str, &str)] = &[
    ("title_added", "title.added"),
    ("title_added", "title.arrived"),
    ("title_removed", "title.removed"),
    ("monitoring_changed", "monitoring.changed"),
    ("title_profile_changed", "title.profile"),
    ("title_editions_changed", "title.editions"),
    ("title_number_changed", "title.record"),
    ("title_tags_changed", "title.tags"),
    ("search_schedule_changed", "search.scheduled"),
    ("subtitle_schedule_changed", "subtitles.scheduled"),
    ("retention_changed", "retention.changed"),
    ("title_leaving", "retention.leaving"),
    ("title_kept", "retention.kept"),
    ("title_released", "retention.released"),
    ("title_lists_changed", "lists.changed"),
    ("title_excluded", "lists.excluded"),
    ("title_allowed", "lists.allowed"),
    ("title_exclusions_imported", "lists.imported"),
    ("original_returned", "file.returned"),
    ("original_removed", "file.released"),
    ("library_files_renamed", "file.renamed"),
    ("file_edition_changed", "file.edition"),
    ("library_files_deleted", "file.deleted"),
    ("library_files_restored", "file.restored"),
    ("library_files_removed", "file.purged"),
    ("kept_file_lost", "file.lost"),
    ("copy_added", "file.added"),
    ("copy_replaced", "file.replaced"),
    ("copy_replaced", "file.upgraded"),
    ("copy_imported", "file.listed"),
    ("copy_removed", "file.removed"),
    ("copy_changed", "file.changed"),
    ("score_changed", "file.rescored"),
    ("untracked_file_found", "file.found"),
    ("untracked_file_gone", "file.gone"),
    ("download_added", "download.added"),
    ("download_completed", "download.completed"),
    ("download_stuck", "download.attention"),
    ("download_orphaned", "download.orphaned"),
    ("download_removed", "download.removed"),
    ("download_import_forced", "download.forced"),
    ("download_queue_removed", "download.dropped"),
    ("import_started", "import.started"),
    ("import_moved", "import.moved"),
    ("import_waiting", "import.waiting"),
    ("import_unmatched", "import.unmatched"),
    ("import_refused", "import.refused"),
    ("import_failed", "import.failed"),
    ("import_closed", "import.closed"),
    ("file_imported", "file.imported"),
    ("search_sent", "release.searched"),
    ("release_grabbed", "release.grabbed"),
    ("search_decided", "release.decided"),
    // Failed downloads of Native grabs (GitHub #12).
    ("download_failed", "download.failed"),
    ("failed_release_allowed", "release.allowed"),
    ("engine_down", "integration.down"),
    ("engine_up", "integration.up"),
    ("integration_access_changed", "integration.access"),
    ("integrations_pruned", "integration.pruned"),
    ("service_connection_changed", "integration.connection"),
    ("processing_sent", "processing.sent"),
    ("act_requested", "act.queued"),
    ("act_sent", "act.sent"),
    ("act_unknown", "act.unconfirmed"),
    ("act_confirmed", "act.confirmed"),
    ("act_failed", "act.failed"),
    ("act_cancelled", "act.cancelled"),
    ("act_resent", "act.resent"),
    ("processing_finished", "processing.finished"),
    ("processing_failed", "processing.failed"),
    ("processing_stuck", "processing.stuck"),
    ("processing_run_started", "processing.queued"),
    ("processing_run_changed", "processing.moved"),
    ("processing_run_closed", "processing.closed"),
    ("notification_channel_added", "notification.added"),
    ("notification_channel_changed", "notification.changed"),
    ("notification_channel_removed", "notification.removed"),
    ("notification_channel_tested", "notification.tested"),
    (
        "notification_delivery_requeued",
        "notification.delivery_requeued",
    ),
    ("processing_worker_changed", "processing.worker"),
    ("processing_protection_set", "processing.protected"),
    ("processing_protection_cleared", "processing.unprotected"),
    ("processing_rule_saved", "rule.saved"),
    ("processing_rule_removed", "rule.removed"),
    ("processing_flow_saved", "flow.saved"),
    ("processing_flow_applied", "flow.applied"),
    ("processing_flow_apply_failed", "flow.failed"),
    ("processing_flow_in_tdarr", "flow.worker"),
    ("processing_flow_removed", "flow.removed"),
    ("policy_loaded", "policy.changed"),
    ("policy_model_saved", "policy.saved"),
    ("guides_updated", "guide.updated"),
    ("owner_setup_code_made", "signin.setup"),
    ("owner_reset_code_made", "signin.reset-code"),
    ("owner_account_created", "signin.created"),
    ("owner_signed_in", "signin.started"),
    ("owner_signed_out", "signin.ended"),
    ("owner_session_ended", "signin.session"),
    ("owner_password_reset", "signin.reset"),
    ("owner_password_changed", "signin.password"),
    ("owner_second_factor_on", "signin.factor-on"),
    ("owner_second_factor_off", "signin.factor-off"),
    ("owner_recovery_codes_made", "signin.codes"),
    ("key_created", "key.created"),
    ("key_revoked", "key.revoked"),
    ("demand_reported", "demand.reported"),
    ("request_added", "request.created"),
    ("request_status_changed", "request.approved"),
    ("request_status_changed", "request.processing"),
    ("request_status_changed", "request.available"),
    ("request_status_changed", "request.declined"),
    ("request_status_changed", "request.failed"),
    ("request_status_changed", "request.removed"),
    ("request_status_changed", "request.pending"),
    ("request_status_changed", "request.updated"),
    ("request_removed", "request.withdrawn"),
    ("request_fulfilled", "request.fulfilled"),
    ("request_intent_shadowed", "request.asked"),
    ("request_intent_failed", "request.unreadable"),
    ("seerr_transfer_applied", "request.transfer_applied"),
    ("seerr_transfer_retired", "request.transfer_retired"),
    ("seerr_transfer_reverted", "request.transfer_reverted"),
    ("seerr_reservation_released", "request.reservation_released"),
    ("seerr_requests_moved", "request.open_requests_moved"),
    ("request_recipient_invited", "request.recipient_invited"),
    ("request_recipient_removed", "request.recipient_removed"),
    ("request_issue_changed", "request.issue_changed"),
    ("request_device_on", "request.device_on"),
    ("request_letters_changed", "request.letters_changed"),
    (
        "request_watchlist_permission",
        "request.watchlist_permission",
    ),
    ("request_mail_retried", "request.mail_retried"),
    ("request_account_removed", "account.removed"),
    ("album_added", "album.added"),
    ("album_removed", "album.removed"),
    ("tape_added", "tape.added"),
    ("tape_missing", "tape.missing"),
    ("tape_moved", "tape.moved"),
    ("tape_annotated", "tape.annotated"),
    ("setting_changed", "setting.changed"),
];

/// The page's word for an event.
fn page_kind(e: &Event) -> String {
    match e.kind.as_str() {
        "title_added" if flag(&e.body, "arrived") => "title.arrived".to_string(),
        "copy_replaced" if int(&e.body, "score_delta").is_some_and(|d| d > 0) => {
            "file.upgraded".to_string()
        }
        "request_status_changed" => {
            let to = text(&e.body, "to").unwrap_or("");
            let from = text(&e.body, "from").unwrap_or("");
            match to {
                _ if crate::requests::rules::is_approval(from, to) => {
                    "request.approved".to_string()
                }
                "approved" | "processing" | "available" | "declined" | "failed" | "removed"
                | "pending" => format!("request.{to}"),
                _ => "request.updated".to_string(),
            }
        }
        stored => KINDS
            .iter()
            .find(|(k, _)| *k == stored)
            .map(|(_, word)| word.to_string())
            .unwrap_or_else(|| stored.replacen('_', ".", 1)),
    }
}

// Actors and subjects ----------------------------------------------------------------------------

/// Who made an event. A request on Seerr was made by its requester; what an integration
/// reported, by that integration.
fn actor(e: &Event, names: &Names) -> JournalActor {
    let person = |name: &str| JournalActor {
        kind: "user".to_string(),
        id: format!("requester:{name}"),
        name: name.to_string(),
    };
    if matches!(e.kind.as_str(), "request_added" | "request_intent_shadowed")
        && let Some(by) = text(&e.body, "requested_by")
    {
        return person(by);
    }
    let system = |id: &str, name: &str| JournalActor {
        kind: "system".to_string(),
        id: id.to_string(),
        name: name.to_string(),
    };
    let stored = e.actor.as_str();
    match stored.split_once(':') {
        Some(("user", who)) => JournalActor {
            kind: "user".to_string(),
            id: who.to_string(),
            name: who.to_string(),
        },
        // A key names its id and its name (`key:12:Home Assistant`); one of before keys carried
        // their id, its name alone.
        Some(("key", rest)) => match crate::core::auth::key_of_actor(stored) {
            Some((Some(id), name)) => JournalActor {
                kind: "key".to_string(),
                id: id.to_string(),
                name: name.to_string(),
            },
            _ => JournalActor {
                kind: "key".to_string(),
                id: rest.to_string(),
                name: rest.to_string(),
            },
        },
        Some(("sync", id)) => JournalActor {
            kind: "integration".to_string(),
            id: id.to_string(),
            name: names.integration(id),
        },
        Some(("scan", "music")) => system("scan:music", "Music library scan"),
        Some(("scan", "home_movies")) => system("scan:home_movies", "Video library scan"),
        Some(("scan", "movies")) => system("scan:movies", "Movie folder scan"),
        Some(("requests", _)) => system("portal", &names.portal),
        // What a migration made (`upgrade:0067`): its key stays the id, for the filter.
        Some(("upgrade", _)) => system(stored, "Upgrade"),
        _ => match stored {
            "policy" => system("policy", "Policy"),
            "config" => system("config", "Configuration"),
            "guides" => system("guides", "Guide catalog"),
            "imports" => system("imports", "Native import"),
            other => system(other, &humanize(other)),
        },
    }
}

/// The API key an actor of the answer names by its id: `key:12`.
fn key_id_of(asked: &str) -> Option<i64> {
    asked
        .strip_prefix("key:")
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|id| id.parse().ok())
}

/// The stored actors an actor of the answer stands for, for the `actor` filter. A key by its id
/// is the route's: its name is read from the keys.
fn stored_actors(asked: &str) -> Vec<String> {
    match asked.split_once(':') {
        Some(("integration", id)) => vec![format!("sync:{id}")],
        Some(("system", "portal")) => vec!["requests:shadow".to_string()],
        Some(("system", rest)) => vec![rest.to_string()],
        _ => vec![asked.to_string()],
    }
}

/// The id the pages give a title: `movie-603`. A title the catalog no longer holds keeps the
/// TMDB id its event named, else its catalog id.
fn title_id(id: Option<i64>, b: &Value, names: &Names) -> (String, Option<String>) {
    let known = id.and_then(|id| names.titles.get(&id));
    let kind = known
        .map(|t| t.kind.clone())
        .or_else(|| text(b, "kind").map(str::to_string));
    let tmdb = known.and_then(|t| t.tmdb_id).or_else(|| int(b, "tmdb_id"));
    let page_id = match (kind.as_deref(), tmdb) {
        (Some(kind @ ("movie" | "show")), Some(tmdb)) => format!("{kind}-{tmdb}"),
        _ => format!("title-{}", id.unwrap_or_default()),
    };
    let label = text(b, "title")
        .map(str::to_string)
        .or_else(|| known.map(|t| t.title.clone()));
    (page_id, label)
}

/// The catalog id of an event about a title itself.
fn own_title(e: &Event) -> Option<i64> {
    if e.subject_type == "title" {
        e.subject_id.parse().ok()
    } else {
        None
    }
}

fn subject(e: &Event, names: &Names) -> JournalSubject {
    let b = &e.body;
    let make = |kind: &str, id: String, label: String| JournalSubject {
        kind: kind.to_string(),
        id,
        label,
    };
    match e.subject_type.as_str() {
        "title" | "copy" => {
            // Protection and demand belong to the saved kind and TMDB id. An in-place
            // correction to a show's catalog mapping cannot move that decision.
            let id = match e.kind.as_str() {
                "demand_reported"
                | "processing_protection_set"
                | "processing_protection_cleared" => None,
                _ => int(b, "title_id").or_else(|| own_title(e)),
            };
            let (page_id, label) = title_id(id, b, names);
            let mut label = label.unwrap_or_else(|| "A title".to_string());
            if let Some(ep) = episode_part(b) {
                label = format!("{label} {ep}");
            }
            make("title", page_id, label)
        }
        "download" => make(
            "download",
            e.subject_id.clone(),
            text(b, "name").unwrap_or("A download").to_string(),
        ),
        "engine" | "integration" => make(
            "integration",
            e.subject_id.clone(),
            names.integration(&e.subject_id),
        ),
        "policy" => make(
            "policy",
            "policy".to_string(),
            match text(b, "version") {
                Some(v) => format!("Policy {v}"),
                None => "Policy".to_string(),
            },
        ),
        "owner_account" => make("signin", e.subject_id.clone(), "Owner account".to_string()),
        "owner_session" => make("signin", e.subject_id.clone(), "Owner session".to_string()),
        "key" => make(
            "key",
            e.subject_id.clone(),
            text(b, "name").unwrap_or("An API key").to_string(),
        ),
        "request" => make(
            "request",
            e.subject_id.clone(),
            text(b, "title").unwrap_or("A request").to_string(),
        ),
        "request_intent" => make(
            "request",
            format!("intent-{}", e.subject_id),
            text(b, "title").unwrap_or("A request").to_string(),
        ),
        // A Seerr account, by its id at the site and the name Seerr gives it.
        "account" => make(
            "account",
            e.subject_id.clone(),
            text(b, "display_name").unwrap_or("An account").to_string(),
        ),
        "album" => make(
            "album",
            e.subject_id.clone(),
            match (text(b, "artist"), text(b, "album")) {
                (Some(artist), Some(album)) => format!("{artist}, {album}"),
                (None, Some(album)) => album.to_string(),
                _ => "An album".to_string(),
            },
        ),
        "tape" => make(
            "tape",
            e.subject_id.clone(),
            text(b, "path")
                .or_else(|| text(b, "to"))
                .map(|p| file_name(p).to_string())
                .unwrap_or_else(|| "A recording".to_string()),
        ),
        "setting" => make(
            "setting",
            e.subject_id.clone(),
            text(b, "label").unwrap_or(&e.subject_id).to_string(),
        ),
        "rule" => make(
            "rule",
            e.subject_id.clone(),
            text(b, "name").unwrap_or("A rule").to_string(),
        ),
        "flow" => make(
            "flow",
            e.subject_id.clone(),
            text(b, "name").unwrap_or("A flow").to_string(),
        ),
        "config" => make(
            "integration",
            "integrations".to_string(),
            "Integrations".to_string(),
        ),
        "notification_channel" => make(
            "channel",
            e.subject_id.clone(),
            text(b, "name").unwrap_or("A channel").to_string(),
        ),
        "guide" => make(
            "guide",
            e.subject_id.clone(),
            text(b, "label").unwrap_or("A guide").to_string(),
        ),
        // An act of no subject, named by its action.
        "act" => make(
            "act",
            e.subject_id.clone(),
            text(b, "action").unwrap_or("An act").to_string(),
        ),
        // A run no title holds, named by its file.
        "processing_run" | "recording_run" => make(
            "run",
            e.subject_id.clone(),
            text(b, "file").unwrap_or("A run").to_string(),
        ),
        other => make(other, e.subject_id.clone(), humanize(&e.subject_id)),
    }
}

// Summaries --------------------------------------------------------------------------------------

/// What an act asked, in a few words: `Convert to HEVC for <file>`, else its action.
fn act_words(b: &Value) -> String {
    let flow = text(b, "flow_label").or_else(|| text(b, "flow"));
    match (flow, text(b, "file")) {
        (Some(flow), Some(file)) => format!("{flow} for {file}"),
        (None, Some(file)) => file.to_string(),
        // A manager's act says what it does: `Grab of Damsel.2024.1080p.WEB-DL`.
        _ => text(b, "label")
            .or_else(|| text(b, "action"))
            .unwrap_or("an act")
            .to_string(),
    }
}

fn status_words(status: &str) -> &'static str {
    match status {
        "pending" => "pending",
        "approved" => "approved",
        "processing" => "downloading",
        "available" => "available",
        "removed" => "removed",
        "declined" => "declined",
        "failed" => "failed",
        _ => "unknown",
    }
}

/// What a request asked for beyond its title, which is the event's subject:
/// `seasons 1 and 2, 4K`. `None` for a whole title in HD.
fn asked_for(b: &Value) -> Option<String> {
    let mut parts = Vec::new();
    let seasons = ints(b, "seasons");
    if !seasons.is_empty() {
        parts.push(crate::requests::rules::seasons_text(&seasons));
    }
    if flag(b, "is_4k") {
        parts.push("4K".to_string());
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Text with its first letter in upper case: `Approved`.
fn capital(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// `Label: detail`, or the label alone when there is no detail.
fn labeled(label: &str, detail: Option<String>) -> String {
    match detail.filter(|d| !d.is_empty()) {
        Some(d) => format!("{label}: {d}"),
        None => label.to_string(),
    }
}

/// One line for an event, from its body: a short past-tense phrase in the words of
/// `docs/copy.md` (`Imported: WEBDL-1080p by GRP`, `Access changed to write`). The subject is
/// the event's own field and is not said again.
pub fn summary(e: &Event, names: &Names) -> String {
    let b = &e.body;
    let integration = |key: &str| {
        text(b, key)
            .map(|id| names.integration(id))
            .unwrap_or_else(|| "an integration".to_string())
    };
    // A Native library by the name it had when the event was written.
    let library = || {
        text(b, "library_name")
            .or_else(|| text(b, "library"))
            .unwrap_or("a library")
            .to_string()
    };
    match e.kind.as_str() {
        "demand_reported" => "Reported demand for this title".to_string(),
        // Singularr's own reading of its libraries' folders.
        "title_added" if own(b) && flag(b, "arrived") => "In the library".to_string(),
        "title_added" if own(b) => "Found in the library folders".to_string(),
        "title_removed" if own(b) => "Gone from the library folders".to_string(),
        "title_added" if flag(b, "arrived") => format!("Listed by {}", integration("engine")),
        "title_added" if flag(b, "restored") => format!("Back with {}", library()),
        "title_added" if text(b, "source") == Some("monitoring") => {
            format!("Added when monitored in {}", library())
        }
        "title_added" => {
            if flag(b, "new_to_catalog") {
                format!("Added by {}", integration("engine"))
            } else {
                format!("Also added by {}", integration("engine"))
            }
        }
        "monitoring_changed" if flag(b, "removed") => format!("Removed from {}", library()),
        "monitoring_changed" => {
            let verb = if flag(b, "after") {
                "Monitored"
            } else {
                "Unmonitored"
            };
            let mut line = format!("{verb} in {}", library());
            match b.get("replaced").and_then(Value::as_array).map(Vec::len) {
                Some(1) => line.push_str(", 1 choice replaced"),
                Some(n) if n > 1 => line.push_str(&format!(", {n} choices replaced")),
                _ => {}
            }
            line
        }
        "title_profile_changed" => {
            let after = b.get("after").unwrap_or(&Value::Null);
            let before = b.get("before").unwrap_or(&Value::Null);
            let profile = match (text(after, "label"), text(before, "label")) {
                (Some(now), then) if then != Some(now) => format!("Profile {now}"),
                (None, Some(_)) => "Profile of the library".to_string(),
                _ => "Folder changed".to_string(),
            };
            format!("{profile} in {}", library())
        }
        "title_editions_changed" => {
            let wanted: Vec<&str> = b
                .get("after")
                .and_then(Value::as_array)
                .map(|e| e.iter().filter_map(|e| text(e, "label")).collect())
                .unwrap_or_default();
            if wanted.is_empty() {
                format!("Any edition in {}", library())
            } else {
                format!("Editions {} in {}", wanted.join(", "), library())
            }
        }
        "title_number_changed" => match text(b, "source") {
            Some("TMDB") | None => "Another TMDB record".to_string(),
            Some(source) => format!("Details from {source}: TMDB has no record that fits"),
        },
        "file_edition_changed" => {
            let label = |key: &str| {
                b.get(key)
                    .and_then(|e| text(e, "label"))
                    .unwrap_or("Unknown")
            };
            let file = text(b, "file").unwrap_or_default();
            if label("to") == label("from") {
                format!("{} confirmed: {file}", label("to"))
            } else {
                format!("{} instead of {}: {file}", label("to"), label("from"))
            }
        }
        "title_tags_changed" => {
            let tags: Vec<&str> = b
                .get("after")
                .and_then(Value::as_array)
                .map(|t| t.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if tags.is_empty() {
                "No tags of its own".to_string()
            } else {
                format!("Tags {}", tags.join(", "))
            }
        }
        "search_schedule_changed" => {
            let after = b.get("after").unwrap_or(&Value::Null);
            let mode = match text(after, "mode") {
                Some("on") => "on",
                Some("trial") => "on trial",
                _ => "off",
            };
            let mut line = format!("Automatic search {mode} in {}", library());
            let before = b.get("before").unwrap_or(&Value::Null);
            let auto = |v: &Value| text(v, "replace_mode") == Some("auto");
            if auto(after) != auto(before) {
                line.push_str(if auto(after) {
                    ", replaces files by itself"
                } else {
                    ", asks before replacing files"
                });
            }
            line
        }
        "subtitle_schedule_changed" => {
            let after = b.get("after").unwrap_or(&Value::Null);
            let mode = match text(after, "mode") {
                Some("on") => "on",
                Some("trial") => "on trial",
                _ => "off",
            };
            format!("Subtitle search {mode} in {}", library())
        }
        "retention_changed" => {
            let mode = match b.get("after").and_then(|a| text(a, "mode")) {
                Some("on") => "on",
                Some("trial") => "on trial",
                _ => "off",
            };
            format!("Automatic removal {mode} in {}", library())
        }
        "title_lists_changed" => {
            let mode = match b.get("after").and_then(|a| text(a, "mode")) {
                Some("on") => "on",
                Some("trial") => "on trial",
                _ => "off",
            };
            format!("Titles from lists {mode} in {}", library())
        }
        "title_excluded" => format!(
            "{} excluded from lists",
            text(b, "title").unwrap_or("A title")
        ),
        "title_allowed" => format!(
            "{} allowed from lists again",
            text(b, "title").unwrap_or("A title")
        ),
        "title_exclusions_imported" => match int(b, "added").unwrap_or(0) {
            1 => "1 excluded title imported".to_string(),
            n => format!("{n} excluded titles imported"),
        },
        "title_leaving" | "title_kept" | "title_released" => {
            let title = text(b, "title").unwrap_or("A title");
            let which = match int(b, "season") {
                Some(0) => format!("{title}, specials"),
                Some(n) => format!("{title}, season {n}"),
                None => title.to_string(),
            };
            match e.kind.as_str() {
                "title_leaving" if text(b, "reason") == Some("watched") => {
                    format!("{which} leaves soon: watched")
                }
                "title_leaving" => format!("{which} leaves soon: not played"),
                "title_kept" => format!("{which} kept"),
                _ => format!("{which} no longer kept"),
            }
        }
        "original_returned" => "Original brought back, replacement kept aside".to_string(),
        "original_removed" => match (text(b, "kept"), flag(b, "returned")) {
            (Some(why), _) => format!("Replaced file not removed: {why}"),
            (None, true) => "Replacement kept aside removed".to_string(),
            (None, false) => "Replaced original removed".to_string(),
        },
        "kept_file_lost" => {
            let which = if flag(b, "deleted") {
                "Deleted file"
            } else {
                "Replaced original"
            };
            let why = text(b, "why").unwrap_or("The kept file is gone");
            format!("{which} cannot be restored: {why}")
        }
        "library_files_renamed"
        | "library_files_deleted"
        | "library_files_restored"
        | "library_files_removed" => {
            let files = b.get("files").and_then(Value::as_array);
            let count = files.map_or(0, Vec::len);
            let one = files.filter(|f| f.len() == 1).and_then(|f| f.first());
            let name = |key: &str| one.and_then(|f| text(f, key)).map(str::to_string);
            let which =
                name("name").unwrap_or_else(|| units::counted(count as i64, "file", "files"));
            match e.kind.as_str() {
                "library_files_renamed" if text(b, "action") == Some("move") => {
                    format!("Folder moved to {}", name("to").unwrap_or_default())
                }
                "library_files_restored" if text(b, "action") == Some("move") => {
                    format!("Folder back at {which}")
                }
                "library_files_renamed" => match name("to") {
                    Some(to) => format!("Renamed to {to}"),
                    None => format!("Renamed {which}"),
                },
                "library_files_deleted" => format!("Deleted {which}, kept for recovery"),
                "library_files_restored" if text(b, "action") == Some("rename") => {
                    format!("Earlier name back: {which}")
                }
                "library_files_restored" => format!("Restored {which}"),
                _ => match text(b, "kept") {
                    Some(why) => format!("Deleted {which} not removed: {why}"),
                    None => format!("Deleted {which} removed for good"),
                },
            }
        }
        "title_removed" if text(b, "source") == Some("monitoring") => {
            if flag(b, "archived") {
                format!("Removed when {} was archived", library())
            } else {
                format!("Removed from {}", library())
            }
        }
        "title_removed" => {
            if flag(b, "gone_from_catalog") {
                format!("Removed by {}", integration("engine"))
            } else {
                format!("Removed from {} only", integration("engine"))
            }
        }
        "copy_added" => {
            let mut line = format!("Imported: {}", file_words(b));
            let guards = list(b, "protections");
            if !guards.is_empty() {
                line.push_str(&format!(", protected by {}", and(&guards)));
            }
            line
        }
        "copy_replaced" => {
            let new = b.get("new").cloned().unwrap_or(Value::Null);
            let old = b.get("old").cloned().unwrap_or(Value::Null);
            let verb = if int(b, "score_delta").is_some_and(|d| d > 0) {
                "Upgraded to"
            } else {
                "Replaced with"
            };
            if old.is_null() {
                format!("{verb} {}", file_words(&new))
            } else {
                format!("{verb} {}, was {}", file_words(&new), file_words(&old))
            }
        }
        "copy_imported" => labeled("In the library", text(b, "file").map(str::to_string)),
        "copy_removed" => format!("File removed: {}", file_words(b)),
        "copy_changed" => {
            let what: Vec<String> = list(b, "changed")
                .iter()
                .map(|c| {
                    match c.as_str() {
                        "relative_path" => "name",
                        "size_bytes" => "size",
                        "release_name" => "release name",
                        "lane" => "quality profile",
                        "score" => "score",
                        _ => "details",
                    }
                    .to_string()
                })
                .collect();
            labeled("File changed", (!what.is_empty()).then(|| and(&what)))
        }
        "score_changed" => match (int(b, "old_score"), int(b, "new_score")) {
            (Some(old), Some(new)) => format!("Rescored from {old} to {new}"),
            (None, Some(new)) => format!("Scored {new}"),
            (Some(old), None) => format!("Unscored, was {old}"),
            (None, None) => "Rescored".to_string(),
        },
        "untracked_file_found" => {
            let file = text(b, "file_name").unwrap_or("a file");
            match text(b, "edition_label") {
                Some(ed) => format!("Untracked file found: {file} ({ed})"),
                None => format!("Untracked file found: {file}"),
            }
        }
        "untracked_file_gone" => format!(
            "Untracked file gone: {}",
            text(b, "file_name").unwrap_or("a file")
        ),
        "download_added" => match text(b, "owner") {
            Some(owner) => format!("Added for {}", names.integration(owner)),
            None => "Added".to_string(),
        },
        "download_completed" => "Completed".to_string(),
        "download_stuck" => labeled("Stuck", text(b, "reason").map(str::to_string)),
        "download_orphaned" => labeled("Unassigned", text(b, "reason").map(str::to_string)),
        "download_removed" => "Removed from download client".to_string(),
        // A Native import of the download: its steps, its waits and how it closed.
        "import_started" => format!(
            "Import started for {}",
            text(b, "title").unwrap_or("a title")
        ),
        "import_moved" => {
            let step = match text(b, "to") {
                Some("found") => "Examined again",
                Some("examined") => "Examined",
                Some("matched") => "Matched",
                Some("decided") => "Decided",
                Some("named") => "Named",
                Some("placing") => "Placing",
                Some("placed") => "Placed",
                _ => "Import moved",
            };
            labeled(step, text(b, "detail").map(str::to_string))
        }
        "import_waiting" => labeled("Import waiting", text(b, "reason").map(str::to_string)),
        "import_unmatched" => labeled("Import unmatched", text(b, "reason").map(str::to_string)),
        "import_refused" => labeled("Import refused", text(b, "reason").map(str::to_string)),
        "import_failed" => labeled("Import failed", text(b, "reason").map(str::to_string)),
        "import_closed" if text(b, "to") == Some("cancelled") => "Import canceled".to_string(),
        "import_closed" => labeled("Import closed", text(b, "reason").map(str::to_string)),
        // A file the placement worker installed, read back and recorded: its name and folder in
        // the library, as a manager's import reads.
        "file_imported" => match text(b, "destination").and_then(|d| d.rsplit_once('/')) {
            Some((folder, name)) => format!("{name} into {folder}"),
            None => labeled("Imported", text(b, "file").map(str::to_string)),
        },
        // What the owner asked of a manager.
        "search_sent" => {
            let who = integration("manager");
            match int(b, "count") {
                Some(n) => format!(
                    "Search accepted by {who}: {}",
                    units::counted(n, "title", "titles")
                ),
                None => format!("Search accepted by {who}"),
            }
        }
        // A native grab names its download client, a manager's grab its manager.
        "release_grabbed" if text(b, "client").is_some() => labeled(
            &format!("Sent to {}", integration("client")),
            text(b, "release").map(str::to_string),
        ),
        "release_grabbed" => {
            let who = integration("manager");
            labeled(
                &format!("Grabbed by {who}"),
                text(b, "release").map(str::to_string),
            )
        }
        // A Native automatic search: the release it took and sent, the reason it was not sent,
        // or why the decision took nothing.
        "search_decided" => {
            let n = int(b, "candidates").unwrap_or(0);
            let judged = units::counted(n, "release", "releases");
            let reason = b
                .get("reason")
                .and_then(|r| text(r, "label"))
                .map(str::to_string);
            match (text(b, "action"), text(b, "release"), text(b, "not_sent")) {
                (Some("take"), _, Some(why)) => format!("Chosen from {judged}, not sent: {why}"),
                (Some("take"), Some(release), None) => format!("Chosen from {judged}: {release}"),
                _ if n == 0 => labeled("Nothing chosen", reason),
                _ => labeled(&format!("Nothing chosen from {judged}"), reason),
            }
        }
        // A Native grab's download failed in its client, and its release allowed again.
        "download_failed" => {
            let client = text(b, "client_name").unwrap_or("its download client");
            let what = match text(b, "message").filter(|_| flag(b, "refused")) {
                Some(held) => held.to_string(),
                None if b.get("stuck_hours").and_then(Value::as_i64).is_some() => {
                    format!("No progress in {client}")
                }
                None => format!("Failed in {client}"),
            };
            labeled(&what, text(b, "release").map(str::to_string))
        }
        "failed_release_allowed" => {
            labeled("Allowed again", text(b, "release").map(str::to_string))
        }
        "download_import_forced" => format!("Import requested from {}", integration("manager")),
        "download_queue_removed" => {
            let who = integration("manager");
            if flag(b, "blocklist") {
                format!("Removed from {who}, release blocklisted")
            } else {
                format!("Removed from {who}")
            }
        }
        // Why, in short: the error names a host, a status or a path. It stays on the event.
        "engine_down" => {
            let line = if flag(b, "first_contact") {
                "Offline at first contact"
            } else {
                "Went offline"
            };
            match text(b, "error").and_then(crate::core::outbound::short_reason) {
                Some(why) => format!("{line}: {why}"),
                None => line.to_string(),
            }
        }
        "engine_up" => match (flag(b, "first_contact"), text(b, "version")) {
            (true, Some(v)) => format!("Connected, version {v}"),
            (true, None) => "Connected".to_string(),
            (false, _) => "Back online".to_string(),
        },
        // The access to an integration, as the owner set it.
        "integration_access_changed" => {
            let to = if text(b, "to") == Some("act") {
                "write"
            } else {
                "read-only"
            };
            match text(b, "label") {
                Some(label) => format!("{label}: access changed to {to}"),
                None => format!("Access changed to {to}"),
            }
        }
        "service_connection_changed" => {
            let word = if flag(b, "connected") {
                "Connected"
            } else {
                "Disconnected"
            };
            word.to_string()
        }
        "processing_protection_set" => "Protected from processing".to_string(),
        "processing_protection_cleared" => "Processing protection removed".to_string(),
        // A processing rule the owner added or saved again, or removed.
        "processing_rule_saved" => {
            let name = text(b, "name").unwrap_or("A rule");
            if flag(b, "created") {
                format!("Rule {name} added")
            } else {
                match int(b, "version") {
                    Some(v) => format!("Rule {name} saved, version {v}"),
                    None => format!("Rule {name} saved"),
                }
            }
        }
        "processing_rule_removed" => {
            format!("Rule {} removed", text(b, "name").unwrap_or("A rule"))
        }
        // A processing flow's new version: saved here, imported, or read from its pinned file.
        "processing_flow_saved" => {
            let name = text(b, "name").unwrap_or("A flow");
            let how = match text(b, "source") {
                Some("file") => "read from its file",
                Some("import") => "imported",
                _ => "saved",
            };
            match int(b, "version") {
                Some(v) => format!("Flow {name} {how}, version {v}"),
                None => format!("Flow {name} {how}"),
            }
        }
        // A flow's documents written to its worker: an apply of its version, or a restore of the
        // documents last applied.
        "processing_flow_applied" => {
            let name = text(b, "name").unwrap_or("A flow");
            let worker = text(b, "service")
                .map(|s| names.integration(s))
                .unwrap_or_else(|| "the worker".to_string());
            match (text(b, "kind"), int(b, "version")) {
                (Some("restore"), _) => format!("Flow {name} restored in {worker}"),
                (_, Some(v)) => format!("Flow {name} applied to {worker}, version {v}"),
                _ => format!("Flow {name} applied to {worker}"),
            }
        }
        "processing_flow_apply_failed" => {
            let name = text(b, "name").unwrap_or("A flow");
            let what = if text(b, "kind") == Some("restore") {
                "Restore"
            } else {
                "Apply"
            };
            match text(b, "reason") {
                Some(reason) => format!("{what} of {name} failed: {reason}"),
                None => format!("{what} of {name} failed"),
            }
        }
        // What the setup pass found of a flow in its worker, since it last looked.
        "processing_flow_in_tdarr" => {
            let name = text(b, "name").unwrap_or("A flow");
            let worker = text(b, "service")
                .map(|s| names.integration(s))
                .unwrap_or_else(|| "the worker".to_string());
            // An apply that failed since the last look explains what the pass found: it is named,
            // and the change is not put down to Tdarr.
            match (text(b, "to"), int(b, "apply")) {
                (Some("degraded"), Some(n)) => {
                    format!("Flow {name} not as applied in {worker}: apply {n} failed")
                }
                (Some("missing"), Some(n)) => {
                    format!("Flow {name} missing in {worker}: apply {n} failed")
                }
                (Some("degraded"), None) => format!("Flow {name} changed in {worker}"),
                (Some("missing"), None) => format!("Flow {name} missing in {worker}"),
                (Some("available"), _) => format!("Flow {name} as applied in {worker}"),
                _ => format!("Flow {name} not read in {worker}"),
            }
        }
        // A flow removed: no longer in force; its documents leave its worker.
        "processing_flow_removed" => {
            let name = text(b, "name").unwrap_or("A flow");
            format!("Flow {name} deleted")
        }
        // A change the owner made to a worker service.
        "processing_worker_changed" => {
            let who = text(b, "name")
                .map(str::to_string)
                .unwrap_or_else(|| names.integration(&e.subject_id));
            let node = text(b, "node_name").or_else(|| text(b, "node"));
            let node = node.unwrap_or("a node");
            let library = text(b, "library_name")
                .or_else(|| text(b, "library"))
                .unwrap_or("a library");
            match text(b, "act") {
                Some("limits") => {
                    let kind = match text(b, "kind") {
                        Some("transcodeGpu") => "transcode GPU",
                        Some("transcodeCpu") => "transcode CPU",
                        Some("healthGpu") => "health check GPU",
                        Some("healthCpu") => "health check CPU",
                        _ => "worker",
                    };
                    match (int(b, "from"), int(b, "to")) {
                        (Some(from), Some(to)) => {
                            let steps = int(b, "steps").unwrap_or((to - from).abs());
                            let moved = from + (to - from).signum() * steps.min((to - from).abs());
                            format!("Worker limit on {node}: {kind} {from} to {moved}")
                        }
                        _ => format!("Worker limit on {node} changed"),
                    }
                }
                Some("pause") if flag(b, "paused") => format!("{node} paused"),
                Some("pause") => format!("{node} resumed"),
                Some("cancel") => match text(b, "file") {
                    Some(file) => format!("Worker on {node} cancelled: {file}"),
                    None => format!("Worker on {node} cancelled"),
                },
                Some("requeue") => match text(b, "file") {
                    Some(file) => format!("Requeued in {who}: {file}"),
                    None => format!("File requeued in {who}"),
                },
                Some("scan") => format!("Scan of {library} started"),
                Some("watch") if flag(b, "on") => format!("Folder watching on for {library}"),
                Some("watch") => format!("Folder watching off for {library}"),
                Some("flow") => {
                    let flow = text(b, "flow_name")
                        .or_else(|| text(b, "flow"))
                        .unwrap_or("a flow");
                    format!("Flow of {library} set to {flow}")
                }
                _ => format!("{who} changed"),
            }
        }
        // A file the owner handed to a flow of a processing service.
        "processing_sent" => {
            let flow = text(b, "flow_label")
                .or_else(|| text(b, "flow"))
                .unwrap_or("a flow");
            let line = format!("Accepted by {} for {flow}", integration("service"));
            match text(b, "file") {
                Some(file) => format!("{line}: {file}"),
                None => line,
            }
        }
        // An act of the outbox: queued, delivered, confirmed or not, by its integration.
        "act_requested" | "act_sent" | "act_unknown" | "act_confirmed" | "act_failed"
        | "act_cancelled" | "act_resent" => {
            let what = act_words(b);
            let who = integration("integration");
            match e.kind.as_str() {
                "act_requested" => format!("Queued for {who}: {what}"),
                "act_sent" => format!("Delivered to {who}: {what}"),
                "act_unknown" => format!("No clear answer from {who}: {what}"),
                "act_confirmed"
                    if text(b, "error_class") == Some(crate::core::outbox::DONE_BY_HAND) =>
                {
                    format!("Marked done on {who}: {what}")
                }
                "act_confirmed" => format!("Confirmed by {who}: {what}"),
                "act_failed" => format!(
                    "Failed on {who}: {what} \u{b7} {}",
                    super::acts::reason(text(b, "error_class"), text(b, "error"))
                ),
                "act_cancelled" => format!("Canceled: {what}"),
                _ => format!("Queued again for {who}: {what}"),
            }
        }
        // What the processing pass saw of a run: it closed, or it is stuck.
        "processing_finished" | "processing_failed" | "processing_stuck" => {
            let flow = text(b, "flow_label")
                .or_else(|| text(b, "flow"))
                .unwrap_or("A flow");
            let file = text(b, "file").unwrap_or("file");
            match e.kind.as_str() {
                "processing_finished" => match int(b, "saved").filter(|s| *s > 0) {
                    Some(saved) => format!("Finished {flow}: {file}, saved {}", units::size(saved)),
                    None => format!("Finished {flow}: {file}"),
                },
                "processing_failed" => {
                    let why = text(b, "detail").unwrap_or(file);
                    if text(b, "state") == Some("refused") {
                        format!("Refused by {}: {why}", integration("service"))
                    } else {
                        format!("Failed in {flow}: {why}")
                    }
                }
                _ => match int(b, "open_for") {
                    Some(open) => format!(
                        "Stuck in {flow} for {}: {file}",
                        units::span(chrono::Duration::seconds(open))
                    ),
                    None => format!("Stuck in {flow}: {file}"),
                },
            }
        }
        // A run of the processing controller's: queued, moved on, closed.
        "processing_run_started" | "processing_run_changed" | "processing_run_closed" => {
            let flow = text(b, "flow_name")
                .or_else(|| text(b, "flow"))
                .unwrap_or("a flow");
            let file = text(b, "file").unwrap_or("file");
            match (e.kind.as_str(), text(b, "state")) {
                ("processing_run_started", _) => format!("Queued for {flow}: {file}"),
                (_, Some("queued")) => format!("Queued again for {flow}: {file}"),
                (_, Some("staged")) if b.get("retry").is_some() => {
                    format!("Queued again for {flow}: {file}")
                }
                (_, Some("staged")) => format!("Waiting for {flow}: {file}"),
                (_, Some("waiting")) => {
                    format!("Handed to {} for {flow}: {file}", integration("service"))
                }
                (_, Some("handing_back")) => format!("Handing back from {flow}: {file}"),
                (_, Some("not_needed")) => format!("Not needed in {flow}: {file}"),
                (_, Some("cancelled")) => format!("Canceled in {flow}: {file}"),
                (_, Some("failed")) => {
                    let why = text(b, "detail").unwrap_or(file);
                    format!("Failed in {flow}: {why}")
                }
                (_, Some("refused")) => {
                    let why = text(b, "detail").unwrap_or(file);
                    format!("Refused in {flow}: {why}")
                }
                (_, Some("imported")) => match text(b, "imported_name") {
                    Some(name) => format!("Imported from {flow}: {name}"),
                    None => format!("Imported from {flow}: {file}"),
                },
                _ => format!("Finished {flow}: {file}"),
            }
        }
        // The owner's notification channels; the subject names the channel.
        "notification_channel_added" => {
            match text(b, "type").and_then(crate::notify::model::ChannelType::parse) {
                Some(kind) => format!("Created: {}", kind.label()),
                None => "Created".to_string(),
            }
        }
        "notification_channel_changed" => {
            let what: Vec<String> = list(b, "changed")
                .iter()
                .map(|c| match c.as_str() {
                    "enabled" if flag(b, "enabled") => "enabled".to_string(),
                    "enabled" => "disabled".to_string(),
                    other => other
                        .split_once('.')
                        .map(|(_, field)| field.to_string())
                        .unwrap_or_else(|| other.to_string()),
                })
                .collect();
            if what.is_empty() {
                "Changed".to_string()
            } else {
                format!("Changed: {}", and(&what))
            }
        }
        "notification_channel_removed" if b["gone"] == true => {
            "Removed: notifications were turned off on the device".to_string()
        }
        "notification_channel_removed" => "Deleted".to_string(),
        "notification_delivery_requeued" => "Queued a webhook replay".to_string(),
        "notification_channel_tested" => {
            let kind = text(b, "type")
                .and_then(crate::notify::model::ChannelType::parse)
                .map_or("Channel", |kind| kind.label());
            let host = text(b, "host").unwrap_or_default();
            let outcome = if text(b, "outcome") == Some("sent") {
                "sent"
            } else {
                "failed"
            };
            if host.is_empty() {
                format!("{kind} test {outcome}")
            } else {
                format!("{kind} test to {host} {outcome}")
            }
        }
        "integrations_pruned" => {
            let gone = list(&b["catalog"], "engines");
            let copies = int(&b["catalog"], "copies").unwrap_or(0);
            let titles = int(&b["catalog"], "titles").unwrap_or(0);
            let set_aside = int(b, "downloads_set_aside").unwrap_or(0);
            let ended = int(b, "requests_ended").unwrap_or(0);
            if gone.is_empty() && set_aside > 0 {
                format!(
                    "Set aside: {}",
                    units::counted(set_aside, "download", "downloads")
                )
            } else if gone.is_empty() && ended > 0 {
                format!(
                    "Seerr is no longer connected. Its history stays, {} ended",
                    units::counted(ended, "open request", "open requests")
                )
            } else if gone.is_empty() {
                "Data of unlisted integrations removed".to_string()
            } else {
                format!(
                    "Data of {} removed: {}, {}",
                    and(&gone),
                    units::counted(copies, "file", "files"),
                    units::counted(titles, "title", "titles")
                )
            }
        }
        "policy_loaded" => {
            let name = text(b, "name").unwrap_or("policy");
            format!(
                "Loaded {name}: {}, {}, {}",
                units::counted(int(b, "traits").unwrap_or(0), "trait", "traits"),
                units::counted(
                    int(b, "lanes").unwrap_or(0),
                    "quality profile",
                    "quality profiles"
                ),
                units::counted(
                    int(b, "protections").unwrap_or(0),
                    "protection",
                    "protections"
                )
            )
        }
        "policy_model_saved" => {
            let subject = text(b, "subject").unwrap_or("");
            let (what, id) = subject.split_once(':').unwrap_or((subject, ""));
            let version = int(b, "version").unwrap_or(0);
            match text(b, "action").unwrap_or("") {
                "seeded" => format!("Version {version} started from the policy file"),
                "imported" => format!("Version {version}: policy file imported"),
                "restored" => format!("Version {version}: version {id} restored"),
                action => {
                    let noun = match what {
                        "profile" => "Quality profile",
                        "list" => "List",
                        "naming" => "Naming",
                        _ => "Profiles and lists",
                    };
                    let verb = if action.ends_with("_deleted") {
                        "deleted"
                    } else {
                        "saved"
                    };
                    format!("Version {version}: {noun} {id} {verb}")
                }
            }
        }
        "owner_setup_code_made" => "Made a setup code".to_string(),
        "owner_reset_code_made" => "Made a password reset code".to_string(),
        "owner_account_created" => "Created the owner account".to_string(),
        "owner_signed_in" => match text(b, "how") {
            Some("setup") => "Signed in after setup",
            Some("reset") => "Signed in after resetting the password",
            Some("password") => "Signed in with a password",
            _ => "Signed in to Singularr",
        }
        .to_string(),
        "owner_signed_out" => "Signed out of Singularr".to_string(),
        "owner_session_ended" => "Ended a sign-in session".to_string(),
        "owner_password_changed" | "owner_password_reset" => {
            let mut line = if e.kind == "owner_password_changed" {
                "Changed the owner password"
            } else {
                "Reset the owner password"
            }
            .to_string();
            if let Some(n) = int(b, "sessions_ended").filter(|n| *n > 0) {
                line.push_str(&format!(
                    " and ended {n} session{}",
                    if n == 1 { "" } else { "s" }
                ));
            }
            if e.kind == "owner_password_reset" && flag(b, "second_factor_removed") {
                line.push_str(". Turned off two-factor authentication");
            }
            line
        }
        "owner_second_factor_on" => "Turned on two-factor authentication".to_string(),
        "owner_second_factor_off" => "Turned off two-factor authentication".to_string(),
        "owner_recovery_codes_made" => match int(b, "recovery_codes") {
            Some(1) => "Made 1 new recovery code".to_string(),
            Some(n) if n > 1 => format!("Made {n} new recovery codes"),
            _ => "Made new recovery codes".to_string(),
        },
        "key_created" => match b.get("grants").and_then(Value::as_array) {
            // A key made with grants: each area, narrowed or whole.
            Some(grants) if grants.is_empty() => "Created read-only".to_string(),
            Some(grants) => {
                let words: Vec<String> = grants
                    .iter()
                    .filter_map(|g| {
                        let area = g.get("area").and_then(Value::as_str)?;
                        Some(if g.get("actions").is_some_and(|a| !a.is_null()) {
                            format!("{area} (narrowed)")
                        } else {
                            area.to_string()
                        })
                    })
                    .collect();
                format!("Created with grants {}", and(&words))
            }
            None => {
                let scopes = list(b, "scopes");
                if scopes.is_empty() {
                    "Created".to_string()
                } else {
                    format!("Created with scopes {}", and(&scopes))
                }
            }
        },
        "key_revoked" => "Revoked".to_string(),
        "request_added" => labeled(
            &format!(
                "Requested by {}",
                text(b, "requested_by").unwrap_or("someone")
            ),
            asked_for(b),
        ),
        "request_status_changed" => {
            let to = text(b, "to").unwrap_or("");
            let from = text(b, "from");
            // An approval reads as one, whatever word Seerr moved the request to.
            let mut line = match from {
                Some(from) if crate::requests::rules::is_approval(from, to) && to != "approved" => {
                    format!("Approved and {}", status_words(to))
                }
                Some(from) if crate::requests::rules::is_approval(from, to) => {
                    "Approved".to_string()
                }
                _ => capital(status_words(to)),
            };
            if let Some(from) = from.filter(|f| *f != to) {
                line.push_str(&format!(", was {}", status_words(from)));
            }
            line
        }
        "request_removed" => "Removed from Seerr".to_string(),
        // The import's read-back found the file in Plex: the movie, or one episode (`s1e5`).
        "request_fulfilled" => labeled(
            "Fulfilled in Plex",
            text(b, "scope")
                .filter(|s| *s != "movie")
                .map(str::to_uppercase),
        ),
        "request_account_removed" => {
            // Taken out with the Seerr integration at the start, or no longer listed by Seerr.
            let gone = if b.get("pruned").and_then(Value::as_bool) == Some(true) {
                "Removed with the Seerr integration"
            } else {
                "Removed from Seerr"
            };
            match text(b, "portal_access") {
                Some("ended") => format!("{gone}, no longer allowed on {}", names.portal),
                Some("kept") => format!("{gone}, still allowed on {}", names.portal),
                _ => gone.to_string(),
            }
        }
        "request_recipient_invited" => "Sent a viewer an email verification code".into(),
        "request_recipient_removed" => "Removed a request email recipient".into(),
        "request_issue_changed" => match text(b, "stage") {
            Some("issueResolved") => "Resolved a request problem".into(),
            _ => "A viewer reported a request problem".into(),
        },
        "request_device_on" => match text(b, "name") {
            Some(name) => format!("A viewer turned on notifications on {name}"),
            None => "A viewer turned on notifications on a device".into(),
        },
        "request_letters_changed" => "Changed what people are told about their requests".into(),
        "request_watchlist_permission" => "Changed a viewer's Plex Watchlist permission".into(),
        "request_mail_retried" => "Queued a refused request email for another attempt".into(),
        "seerr_transfer_applied" => "Imported request settings and history".into(),
        "seerr_transfer_retired" => {
            "Ended Seerr reservations and kept the current request settings".into()
        }
        "seerr_transfer_reverted" => "Restored the previous request settings".into(),
        "seerr_reservation_released" => "Released a previous request reservation".into(),
        "seerr_requests_moved" => "Took over the requests Seerr had not filled".into(),
        "request_target_saved" => format!(
            "{} {} request destination {}",
            if text(b, "kind") == Some("movie") {
                "Movie"
            } else {
                "Series"
            },
            if text(b, "quality") == Some("4k") {
                "4K"
            } else {
                "HD"
            },
            if flag(b, "configured") {
                "saved"
            } else {
                "cleared"
            }
        ),
        "request_policy_saved" => format!(
            "Request policies saved, revision {} ({})",
            int(b, "revision").unwrap_or_default(),
            if flag(b, "enabled") { "active" } else { "off" }
        ),
        "request_intent_shadowed" if int(b, "policy_revision").is_some() => {
            let action = match text(b, "verdict") {
                Some("automatic") => "Automatic approval allowed at submission",
                Some("review") => "Sent for owner review",
                _ => "Declined by request policy",
            };
            let scope = if text(b, "gate") == Some("trim") {
                ", some seasons kept"
            } else {
                ""
            };
            format!("{action}{scope}")
        }
        "request_intent_failed" => format!("Set failed, unreadable on {}", names.portal),
        "request_intent_shadowed" => {
            let gate = match b.get("gate").and_then(Value::as_str) {
                Some("approve") => ", within the season limit",
                Some("trim") => ", trimmed by the season limit",
                Some("decline") => ", declined by the season limit",
                Some("exempt") => ", exempt from the season limit",
                _ => "",
            };
            let what = asked_for(b).map(|w| format!(", {w}")).unwrap_or_default();
            let status = if flag(b, "queued") {
                "Queued for delivery"
            } else {
                "Recorded, not sent"
            };
            format!(
                "{status}: {} on {}{what}{gate}",
                text(b, "requested_by").unwrap_or("someone"),
                names.portal
            )
        }
        "album_added" => {
            let mut parts = Vec::new();
            if let Some(year) = int(b, "year") {
                parts.push(year.to_string());
            }
            if let Some(n) = int(b, "tracks") {
                parts.push(units::counted(n, "track", "tracks"));
            }
            labeled("Added", (!parts.is_empty()).then(|| parts.join(", ")))
        }
        "album_removed" => "Removed from folder".to_string(),
        "tape_added" => {
            if flag(b, "returned") {
                "Back in folder".to_string()
            } else {
                "Added".to_string()
            }
        }
        "tape_missing" => "Missing from folder".to_string(),
        "tape_moved" => format!(
            "Moved or renamed from {}",
            text(b, "from").map(file_name).unwrap_or("another file")
        ),
        "tape_annotated" => {
            let fields = list(b, "fields");
            let what = (!fields.is_empty()).then(|| and(&fields).replace('_', " "));
            if flag(b, "first") {
                labeled("Annotated", what)
            } else {
                labeled("Annotation changed", what)
            }
        }
        "guides_updated" => {
            let revision = text(b, "revision").unwrap_or("");
            let short = revision.get(..7).unwrap_or(revision);
            let n = |key: &str| int(b, key).unwrap_or(0);
            if b.get("previous").is_none_or(Value::is_null) {
                format!(
                    "Fetched at {short}: {}",
                    units::counted(n("items"), "item", "items")
                )
            } else {
                format!(
                    "Updated to {short}: {} added, {} changed, {} removed",
                    n("added"),
                    n("changed"),
                    n("removed")
                )
            }
        }
        "setting_changed" => {
            let own = text(b, "scope") == Some("user");
            let key = text(b, "key");
            let to = setting_words(key, b.get("to"));
            let from = setting_words(key, b.get("from"));
            match (own, flag(b, "reset")) {
                (false, true) => format!("Reset to default: {to}"),
                (true, true) => format!("Personal value reset: {to}"),
                (false, false) => format!("Changed from {from} to {to}"),
                (true, false) => format!("Personal value changed from {from} to {to}"),
            }
        }
        other => humanize(other),
    }
}

/// The drawer shows the event body too. Keep only the known, typed facts
/// recorded by sign-in. A recovery code count can never be a list of codes.
fn journal_body(e: &Event) -> Value {
    if !matches!(e.subject_type.as_str(), "owner_session" | "owner_account")
        && !e.kind.starts_with("owner_")
    {
        return e.body.clone();
    }
    let mut body = serde_json::json!({});
    let input = &e.body;
    match e.kind.as_str() {
        "owner_signed_in" => {
            if let Some(method @ ("setup" | "reset" | "password")) = text(input, "how") {
                body["how"] = Value::from(method);
            }
        }
        "owner_setup_code_made" | "owner_reset_code_made" => {
            if let Some(command @ ("start" | "setup-code" | "reset-password")) =
                text(input, "command")
            {
                body["command"] = Value::from(command);
            }
            if let Some(at) =
                text(input, "expires_at").and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            {
                body["expires_at"] = Value::from(at.to_rfc3339());
            }
        }
        "owner_password_reset" | "owner_password_changed" => {
            if let Some(n) = input["sessions_ended"].as_u64() {
                body["sessions_ended"] = Value::from(n);
            }
            if let Some(removed) = input["second_factor_removed"].as_bool() {
                body["second_factor_removed"] = Value::from(removed);
            }
        }
        "owner_second_factor_on" | "owner_recovery_codes_made" => {
            if let Some(n) = input["recovery_codes"].as_u64() {
                body["recovery_codes"] = Value::from(n);
            }
        }
        _ => {}
    }
    body
}

/// An event as the Journal page reads it.
pub fn journal_event(e: &Event, names: &Names) -> JournalEvent {
    JournalEvent {
        id: format!("e-{}", e.id),
        seq: e.id,
        at: e.at,
        kind: page_kind(e),
        code: e.kind.clone(),
        actor: actor(e, names),
        subject: subject(e, names),
        summary: summary(e, names),
        cause: e.cause.map(|c| format!("e-{c}")),
        body: journal_body(e),
    }
}

/// `e-123` or `123`.
fn seq(text: &str) -> Option<i64> {
    let t = text.trim();
    t.strip_prefix("e-")
        .unwrap_or(t)
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
}

/// The journal, newest first, as the Journal page draws it: each event with its actor, its
/// subject and a line in plain words. Paged with `before` (the answer's `next`); filtered by
/// `kind`, `actor` and words (`q`). Only the owner can read API key and owner sign-in events.
#[utoipa::path(get, path = "/api/v1/journal", tag = "journal", params(JournalQuery),
    responses((status = 200, body = JournalPage), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn journal(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<JournalQuery>,
) -> Result<Json<JournalPage>, AppError> {
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_LIMIT);
    let before = match q.before.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => Some(seq(b).ok_or_else(|| {
            AppError::bad_request(format!("`before` is an event id such as e-123, not `{b}`."))
        })?),
        None => None,
    };
    let asked: Vec<String> = q
        .kind
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    let words: BTreeSet<&str> = asked
        .iter()
        .filter(|k| k.contains('.'))
        .map(String::as_str)
        .collect();
    let mut kinds: BTreeSet<String> = asked.iter().filter(|k| !k.contains('.')).cloned().collect();
    for word in &words {
        let stored: Vec<&str> = KINDS
            .iter()
            .filter(|(_, w)| w == word)
            .map(|(k, _)| *k)
            .collect();
        if stored.is_empty() {
            return Err(AppError::bad_request(format!(
                "`{word}` is not a kind of the journal."
            )));
        }
        kinds.extend(stored.into_iter().map(str::to_string));
    }
    let asked_actors: Vec<&str> = q
        .actor
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    // A key by its id stands for `key:<id>:<name>`; a key that does not exist for nothing.
    let keys = if caller.owner_only("API keys").is_ok()
        && asked_actors.iter().any(|a| key_id_of(a).is_some())
    {
        core_store::list_api_keys(&state.pool).await?
    } else {
        Vec::new()
    };
    let actors: Vec<String> = asked_actors
        .iter()
        .flat_map(|a| match key_id_of(a) {
            Some(id) if matches!(&caller, Caller::Key { id: own, .. } if *own == id) => {
                vec![caller.actor()]
            }
            Some(id) => vec![match keys.iter().find(|k| k.id == id) {
                Some(k) => crate::core::auth::key_actor(
                    k.id,
                    &k.name,
                    k.grants()
                        .is_some_and(|gs| gs.iter().any(|g| g.area == Area::Full)),
                ),
                None => format!("key:{id}:"),
            }],
            None => stored_actors(a),
        })
        .collect();
    let kinds: Vec<String> = kinds.into_iter().collect();
    let rows = core_store::find_events_hiding(
        &state.pool,
        &kinds,
        &actors,
        q.q.as_deref(),
        before,
        i64::from(limit) + 1,
        Some(&caller),
    )
    .await?;
    let more = rows.len() > limit as usize;
    let rows: Vec<Event> = rows
        .into_iter()
        .take(limit as usize)
        .map(|e| singularr_platform::api::project_event(&caller, e))
        .collect();
    let next = if more {
        rows.last().map(|e| format!("e-{}", e.id))
    } else {
        None
    };

    let ids: Vec<i64> = rows
        .iter()
        .filter_map(|e| int(&e.body, "title_id").or_else(|| own_title(e)))
        .collect::<BTreeSet<i64>>()
        .into_iter()
        .collect();
    let names = Names {
        integrations: state
            .config
            .integrations
            .iter()
            .map(|i| (i.id.clone(), i.name.clone()))
            .collect(),
        titles: catalog_store::title_refs(&state.pool, &ids)
            .await?
            .into_iter()
            .map(|t| (t.id, t))
            .collect(),
        portal: state
            .settings
            .text("portal.name")
            .unwrap_or_else(|| "the portal".to_string()),
    };
    let plain: BTreeSet<&str> = asked
        .iter()
        .filter(|k| !k.contains('.'))
        .map(String::as_str)
        .collect();
    let events = rows
        .iter()
        .map(|e| journal_event(e, &names))
        // A page word that stands for part of a stored kind (`file.upgraded`) keeps only that
        // part.
        .filter(|e| {
            words.is_empty() || words.contains(e.kind.as_str()) || plain.contains(e.code.as_str())
        })
        .collect();
    Ok(Json(JournalPage {
        events,
        next,
        latest: core_store::latest_event_id(&state.pool).await?,
    }))
}

/// Measure the currently mounted file for a recorded movie import preview.
#[utoipa::path(get, path = "/api/v1/journal/{id}/movie-duration", tag = "journal",
    params(("id" = i64, Path, description = "Journal sequence number")),
    responses((status = 200, body = duration::MovieDuration),
              (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
              (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc)))]
async fn movie_duration(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<duration::MovieDuration>, AppError> {
    Ok(Json(duration::measure(&state, id).await?))
}

/// Check one catalog entry against its manager's most recent history.
/// The history can relate a grab to an import but cannot identify today's bytes.
#[utoipa::path(get, path = "/api/v1/journal/{id}/movie-history", tag = "journal",
    params(("id" = i64, Path, description = "Journal sequence number")),
    responses((status = 200, body = duration::history::MovieHistory),
              (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
              (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc)))]
async fn movie_history(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Json<duration::history::MovieHistory>, AppError> {
    Ok(Json(duration::history::check(&state, id).await?))
}

/// Read only whether the preview's movie manager reports a recycle bin location.
/// This check does not test storage access or change a rule.
#[utoipa::path(get, path = "/api/v1/journal/{id}/movie-recycle-bin", tag = "journal",
    params(("id" = i64, Path, description = "Journal sequence number")),
    responses((status = 200, body = duration::MovieRecycleBin),
              (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
              (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc)))]
async fn movie_recycle_bin(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(duration::recycle_bin(&state, id).await?),
    ))
}

/// The journal route, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/journal", get(journal))
        .route("/journal/{id}/movie-duration", get(movie_duration))
        .route("/journal/{id}/movie-history", get(movie_history))
        .route("/journal/{id}/movie-recycle-bin", get(movie_recycle_bin))
}

#[derive(OpenApi)]
#[openapi(paths(journal, movie_duration, movie_history, movie_recycle_bin))]
struct JournalDoc;

/// The journal route's part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    JournalDoc::openapi()
}

#[cfg(test)]
mod tests;
