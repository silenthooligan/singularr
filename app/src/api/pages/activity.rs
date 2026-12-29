//! Activity: the queue from the downloads the server tracks (joined with what the managers'
//! queues say, stored by the sync, and with the native grabs that name them), the grabs no
//! download is listed for yet, the managers' history and their wanted lists.

use super::cache::ManagerList;
use super::cards::Cards;
use super::labels::{self, HeldFacts};
use super::managers;
use super::model::{
    Activity, EpisodeLine, HistoryRow, Pack, QueueAttention, QueueRemoval, QueueRow, TimelineStep,
    TitleCard, TraceStep, WantedRow,
};
use super::own;
use crate::acquire::grabs::store::{self as grabs, GrabRow};
use crate::acquire::refusal;
use crate::api::state::AppState;
use crate::catalog::model::TitleKind;
use crate::catalog::store as catalog_store;
use crate::core::config::ArrKind;
use crate::core::error::AppResult;
use crate::core::model::Event;
use crate::core::store as core_store;
use crate::engines::HistoryEntry;
use crate::import::model::ImportRow;
use crate::import::store as import_store;
use crate::lifecycle::history::{self, Kept, KeptTitle};
use crate::lifecycle::model::Download;
use crate::lifecycle::store as downloads_store;
use chrono::{DateTime, Utc};
use singularr_core::EvalContext;
use singularr_core::policy::{Lane, evaluate};
use singularr_core::release::{self, MediaKind, ParsedRelease};
use std::collections::HashMap;

/// History rows the page gets, newest first.
pub const HISTORY_ROWS: usize = 500;

/// One download as the queue shows it.
#[derive(Debug, Clone)]
pub struct Queued {
    pub row: QueueRow,
}

impl Queued {
    /// Not done: everything but a torrent that seeds and a usenet download its client is done
    /// with, as the Activity page counts "in motion" (one no manager owns waits for someone to
    /// deal with it).
    pub fn in_motion(&self) -> bool {
        !labels::queue_done(&self.row.stage)
    }
}

/// `Stalled: no seeds` from `stalled: no seeds`.
pub(super) fn sentence(text: &str) -> String {
    labels::stream(text.trim())
}

/// The kind of a download: its title's, else its manager's, else what its name reads as.
fn kind_of(
    state: &AppState,
    card: Option<&TitleCard>,
    owner: Option<&str>,
    parsed: &ParsedRelease,
) -> String {
    if let Some(c) = card {
        return c.kind.clone();
    }
    if let Some(a) = owner.and_then(|o| state.config.arr(o)) {
        return match a.kind {
            ArrKind::Radarr => TitleKind::Movie,
            ArrKind::Sonarr => TitleKind::Show,
        }
        .as_str()
        .to_string();
    }
    match parsed.kind {
        MediaKind::Episode | MediaKind::SeasonPack => "show".to_string(),
        _ if parsed.season.is_some() => "show".to_string(),
        _ => "movie".to_string(),
    }
}

fn integration_name(state: &AppState, id: Option<&str>) -> Option<String> {
    let id = id?;
    Some(
        state
            .config
            .integration(id)
            .map(|i| i.name.clone())
            .unwrap_or_else(|| id.to_string()),
    )
}

/// The timeline of one download from its journal events.
fn timeline(events: &[&Event], client: &str, owned: bool, usenet: bool) -> Vec<TimelineStep> {
    events
        .iter()
        .filter_map(|e| {
            let reason = e
                .body
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .map(sentence);
            let (stage, detail) = match e.kind.as_str() {
                "download_added" => ("downloading", format!("Added to {client}")),
                "download_completed" if owned => ("importing", "Download complete".to_string()),
                "download_completed" if usenet => ("completed", "Download complete".to_string()),
                "download_completed" => ("seeding", "Download complete".to_string()),
                "download_stuck" => ("attention", reason.unwrap_or_default()),
                "download_orphaned" => ("unassigned", reason.unwrap_or_default()),
                // The owner had the manager import it as it is.
                "download_import_forced" => ("importing", "Import anyway".to_string()),
                // Its Native import: each step with its words, its waits, how it closed.
                "import_moved" => {
                    let detail = text(e, "detail");
                    match text(e, "to").as_str() {
                        "examined" => ("examined", detail),
                        "decided" => ("decided", detail),
                        "named" => ("named", detail),
                        "placing" => ("placing", detail),
                        "placed" => ("placed", detail),
                        "found" => ("importing", detail),
                        _ => return None,
                    }
                }
                // A wait that needs nothing of the owner reads as Waiting; any other needs
                // attention.
                "import_waiting" if crate::import::expected(&text(e, "class")) => {
                    ("waiting", text(e, "reason"))
                }
                "import_waiting" | "import_unmatched" => ("attention", text(e, "reason")),
                "import_refused" => ("refused", text(e, "reason")),
                "import_failed" => ("failed", text(e, "reason")),
                "import_closed" if text(e, "to") == "cancelled" => {
                    ("canceled", "Import canceled".to_string())
                }
                "import_closed" if text(e, "to") == "not_needed" => ("declined", text(e, "reason")),
                "import_closed" => ("completed", text(e, "reason")),
                _ => return None,
            };
            Some(TimelineStep {
                at: e.at,
                stage: stage.to_string(),
                detail,
            })
        })
        .collect()
}

/// A text field of an event's body, empty when it has none.
fn text(e: &Event, key: &str) -> String {
    e.body
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The stage of a download whose Native import stands so: importing while it is open, refused
/// or failed as it closed; else the download's own.
fn import_stage(import: &ImportRow) -> Option<&'static str> {
    match import.state.as_str() {
        _ if import.open() => Some("importing"),
        "refused" => Some("refused"),
        "failed" => Some("failed"),
        _ => None,
    }
}

/// What needs the owner of a download's Native import: what it waits for when the owner can act
/// on it, or why it was refused or failed. The stop of this part and the waits that clear on
/// their own or wait for a later part need nothing.
fn import_attention(import: &ImportRow) -> Option<QueueAttention> {
    let (reason, since) = if import.open() {
        if import
            .wait_class
            .as_deref()
            .is_some_and(crate::import::expected)
        {
            return None;
        }
        (import.wait_reason.clone()?, import.waiting_since)
    } else if matches!(import.state.as_str(), "refused" | "failed") {
        (import.closed_why.clone()?, import.closed_at)
    } else {
        return None;
    };
    Some(QueueAttention {
        reason,
        since,
        message: None,
    })
}

/// The last time one of these events happened.
fn last_of(events: &[&Event], kind: &str) -> Option<DateTime<Utc>> {
    events.iter().rev().find(|e| e.kind == kind).map(|e| e.at)
}

/// Every download the server tracks, newest first, then the grabs no download is listed for
/// yet. With `full`, each row also carries its score and trace, its timeline and the request for
/// its title; without, only what the counts and the attention list need.
pub async fn queue(state: &AppState, full: bool) -> AppResult<Vec<Queued>> {
    let downloads = downloads_store::all(&state.pool).await?;
    let listed: std::collections::HashSet<(String, String)> = downloads
        .iter()
        .map(|d| (d.client.clone(), d.hash.clone()))
        .collect();
    let mut rows = queue_rows(state, full, downloads).await?;
    rows.extend(grab_rows(state, full, &listed).await?);
    Ok(rows)
}

/// The card of a grab's title: the catalog's when it holds the title, else the grab's own words.
fn grab_card(cards: &Cards, g: &GrabRow) -> TitleCard {
    g.title_id
        .and_then(|id| cards.card(id))
        .unwrap_or_else(|| TitleCard {
            id: Some(format!("{}-{}", g.kind, g.tmdb_id)),
            kind: g.kind.clone(),
            title: g.title.clone(),
            year: g.year,
            poster: None,
            rating: None,
            rating_sources: Vec::new(),
            state: None,
        })
}

/// The card of the title the owner gave an import.
fn import_card(cards: &Cards, i: &ImportRow) -> TitleCard {
    i.title_id
        .and_then(|id| cards.card(id))
        .unwrap_or_else(|| TitleCard {
            id: Some(format!("{}-{}", i.kind, i.tmdb_id)),
            kind: i.kind.clone(),
            title: i.title.clone(),
            year: i.year,
            poster: None,
            rating: None,
            rating_sources: Vec::new(),
            state: None,
        })
}

/// The step a grab puts first in its download's timeline.
fn grabbed_step(g: &GrabRow) -> TimelineStep {
    TimelineStep {
        at: g.created_at,
        stage: "grabbed".to_string(),
        detail: format!("From {}", g.indexer),
    }
}

/// The grabs no download is listed for yet, as queue rows: Grabbed while the client has not
/// listed the download, Needs attention while no read could tell whether the client took it,
/// Failed for a day once it failed.
async fn grab_rows(
    state: &AppState,
    full: bool,
    listed: &std::collections::HashSet<(String, String)>,
) -> AppResult<Vec<Queued>> {
    let shown: Vec<GrabRow> = grabs::unlisted(&state.pool)
        .await?
        .into_iter()
        .filter(|g| {
            g.download_id
                .as_ref()
                .is_none_or(|id| !listed.contains(&(g.client.clone(), id.clone())))
        })
        .collect();
    if shown.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = shown.iter().filter_map(|g| g.title_id).collect();
    let cards = Cards::of_titles(&state.pool, &ids).await?;
    let active = state.policy.current();
    let policy = &active.policy;
    let mut out = Vec::with_capacity(shown.len());
    for g in &shown {
        let p = release::parse(&g.release);
        let facts = HeldFacts::from_release(&p);
        let (stage, attention) = match g.state.as_str() {
            crate::core::outbox::FAILED | crate::core::outbox::CANCELLED => (
                "failed",
                Some(QueueAttention {
                    reason: crate::core::outbox::reason(
                        g.error_class.as_deref(),
                        g.error.as_deref(),
                    ),
                    since: g.settled_at,
                    message: None,
                }),
            ),
            // A release the client held before the send: nothing was sent, and it says so.
            crate::core::outbox::UNKNOWN => (
                "grabbed",
                Some(QueueAttention {
                    reason: "Unconfirmed".to_string(),
                    since: Some(g.created_at),
                    message: g
                        .error
                        .as_deref()
                        .filter(|e| *e == crate::acquire::grabs::ALREADY)
                        .map(str::to_string),
                }),
            ),
            _ => ("grabbed", None),
        };
        let lane = policy.lane(&g.profile);
        let (score, trace) = match lane.filter(|_| full) {
            Some(lane) => {
                let ctx = EvalContext {
                    size_bytes: g.size_bytes.and_then(|n| u64::try_from(n).ok()),
                    ..EvalContext::default()
                };
                let v = evaluate(policy, lane, &p, &ctx);
                (
                    Some(v.score),
                    v.trace
                        .into_iter()
                        .map(|t| TraceStep {
                            label: t.label,
                            points: t.points,
                            why: t.why,
                        })
                        .collect(),
                )
            }
            None => (None, Vec::new()),
        };
        let (episode, pack) = match (g.season, g.episodes.as_slice()) {
            (Some(season), [number]) => (
                Some(EpisodeLine {
                    season,
                    number: *number,
                    title: None,
                }),
                None,
            ),
            (Some(season), []) if g.kind == "show" => (None, Some(Pack { season })),
            _ => (None, None),
        };
        out.push(Queued {
            row: QueueRow {
                manager_id: None,
                client_id: g.client.clone(),
                native_library_id: Some(g.library_id.clone()),
                delivery_act: Some(g.act_id),
                reported_at: g.settled_at,
                id: format!("g-{}", g.act_id),
                kind: g.kind.clone(),
                title: grab_card(&cards, g),
                episode,
                pack,
                edition: g.edition.clone(),
                release: g.release.clone(),
                quality: labels::quality_text(facts.resolution, facts.source),
                resolution: facts.resolution.map(labels::lines),
                source: facts.source.map(|s| labels::source(s).to_string()),
                codec: facts.video_codec.map(|c| labels::codec(c).to_string()),
                hdr: labels::hdr(&facts.hdr),
                group: facts.group.clone(),
                indexer: Some(g.indexer.clone()),
                client: integration_name(state, Some(&g.client)),
                manager: None,
                stage: stage.to_string(),
                instance: None,
                removal: None,
                attention,
                refusal: None,
                progress: 0.0,
                size: g.size_bytes.unwrap_or(0),
                done: 0,
                speed: None,
                eta: None,
                seeds: None,
                peers: None,
                added: Some(g.created_at),
                profile: lane.map(|l| l.label.clone()),
                score,
                trace,
                timeline: if full {
                    vec![grabbed_step(g)]
                } else {
                    Vec::new()
                },
                request: g.request_id.map(|id| format!("r-{id}")),
                import: None,
            },
        });
    }
    Ok(out)
}

pub async fn selected_queue(state: &AppState, hashes: &[String]) -> AppResult<Activity> {
    let downloads = downloads_store::current_by_hash(&state.pool, hashes).await?;
    let rows = queue_rows(state, true, downloads).await?;
    Ok(Activity {
        queue: Some(rows.into_iter().map(|q| q.row).collect()),
        history: None,
        wanted: None,
    })
}

/// Only project the outcome, never the actor, raw manager response or action ID. Use the
/// subject index for a single batch read, including downloads shown by the selected IDs route.
async fn removal_states(
    pool: &sqlx::PgPool,
    downloads: &[Download],
    instances: &[String],
) -> AppResult<HashMap<String, (String, Option<DateTime<Utc>>)>> {
    let hashes: Vec<_> = downloads.iter().map(|d| d.hash.as_str()).collect();
    let outcomes: Vec<(String, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT d.hash, a.state, a.settled_at
         FROM unnest($1::text[], $2::text[]) AS d(hash, instance)
         CROSS JOIN LATERAL (
             SELECT state, settled_at FROM acts
             WHERE subject_type = 'download' AND subject_id = d.hash
               AND kind = 'manager' AND action = 'remove'
               AND request->>'instance' = d.instance
             ORDER BY id DESC LIMIT 1
         ) a",
    )
    .bind(hashes)
    .bind(instances)
    .fetch_all(pool)
    .await?;
    Ok(outcomes
        .into_iter()
        .map(|(hash, state, at)| (hash, (state, at)))
        .collect())
}

async fn queue_rows(
    state: &AppState,
    full: bool,
    mut downloads: Vec<Download>,
) -> AppResult<Vec<Queued>> {
    if downloads.is_empty() {
        return Ok(Vec::new());
    }
    let pool = &state.pool;
    // One row per download id: two clients can hold the same torrent. The row kept is the one
    // an act on the id takes (`downloads_store::one`): owned first, then written last.
    downloads.sort_by(|a, b| {
        (
            a.owner.is_none(),
            std::cmp::Reverse(a.updated_at),
            &a.client,
        )
            .cmp(&(
                b.owner.is_none(),
                std::cmp::Reverse(b.updated_at),
                &b.client,
            ))
    });
    let mut ids = std::collections::HashSet::new();
    downloads.retain(|d| ids.insert(d.hash.clone()));
    downloads.sort_by(|a, b| {
        b.added_at
            .cmp(&a.added_at)
            .then_with(|| a.hash.cmp(&b.hash))
    });
    // A shared job must not acquire a second delivery or its actions.
    let pairs: Vec<(String, String)> = downloads
        .iter()
        .map(|d| (d.client.clone(), d.hash.clone()))
        .collect();
    let mut grabbed: HashMap<(String, String), Vec<GrabRow>> = HashMap::new();
    for g in grabs::of_downloads(pool, &pairs).await? {
        let key = (g.client.clone(), g.download_id.clone().unwrap_or_default());
        grabbed.entry(key).or_default().push(g);
    }
    let grab_of = |d: &Download| {
        let mut candidates = grabbed
            .get(&(d.client.clone(), d.hash.clone()))?
            .iter()
            .filter(|g| {
                g.protocol == d.protocol
                    && (g.protocol == "usenet" || g.download_added_at == d.added_at)
            });
        let first = candidates.next()?;
        (candidates.next().is_none()
            && d.owner.is_none()
            && d.title_id.is_none_or(|id| first.title_id == Some(id)))
        .then_some(first)
    };
    // Recorded failures stay in history after a download resumes.
    let acts: Vec<i64> = grabbed.values().flatten().map(|g| g.act_id).collect();
    let failures: HashMap<i64, crate::acquire::failed::Failure> =
        crate::acquire::failed::of_acts(pool, &acts)
            .await?
            .into_iter()
            .map(|f| (f.act_id, f))
            .collect();
    let failure_of = |d: &Download| grab_of(d).and_then(|g| failures.get(&g.act_id));
    // The Native import of each, and with `full` what it holds: its files and what it waits for.
    let import_rows = import_store::of_downloads(pool, &pairs).await?;
    let import_views = if full {
        crate::import::views(pool, &import_rows).await?
    } else {
        Vec::new()
    };
    let imports: HashMap<(String, String), &ImportRow> = import_rows
        .iter()
        .map(|i| ((i.client.clone(), i.download_id.clone()), i))
        .collect();
    let same_category = |d: &Download| {
        grab_of(d).is_some_and(|g| {
            g.category.as_deref().unwrap_or_default() == d.category.as_deref().unwrap_or_default()
        })
    };
    // The newest one the owner started, which says what the download is. One added again since
    // under its id is another download.
    let by_hand_of = |d: &Download| {
        imports
            .get(&(d.client.clone(), d.hash.clone()))
            .copied()
            .filter(|i| {
                i.by_hand()
                    && i.protocol == d.protocol
                    && d.added_at.is_none_or(|added| added <= i.created_at)
            })
    };
    let import_of = |d: &Download| {
        if let Some(i) = by_hand_of(d) {
            return Some(i);
        }
        let i = *imports.get(&(d.client.clone(), d.hash.clone()))?;
        let g = grab_of(d)?;
        (i.grab_act_id == Some(g.act_id)
            && i.intent_id == g.intent_id
            // A missing category cannot undo a recorded placement for the same job.
            // Keep the stricter category check for the inspector and its actions.
            && (same_category(d)
                || (d.category.as_deref().unwrap_or_default().is_empty()
                    && crate::acquire::failed::IMPORT_DONE.contains(&i.state.as_str())))
            && i.library_id == g.library_id
            && i.protocol == g.protocol
            && i.tmdb_id == g.tmdb_id
            && i.kind == g.kind
            && i.season == g.season
            && i.episodes == g.episodes
            && i.edition == g.edition
            && i.release == g.release)
            .then_some(i)
    };
    let title_ids: Vec<i64> = downloads
        .iter()
        .flat_map(|d| {
            [
                d.title_id.or_else(|| grab_of(d).and_then(|g| g.title_id)),
                by_hand_of(d).and_then(|i| i.title_id),
            ]
        })
        .flatten()
        .collect();
    let cards = Cards::of_titles(pool, &title_ids).await?;
    let hashes: Vec<String> = downloads
        .iter()
        .filter(|d| full || d.stuck || d.orphan)
        .map(|d| d.hash.clone())
        .collect();
    let events = core_store::subject_events(pool, "download", &hashes, 20_000).await?;
    let current: HashMap<_, _> = downloads.iter().map(|d| (d.hash.as_str(), d)).collect();
    let mut by_hash: HashMap<&str, Vec<&Event>> = HashMap::new();
    for e in &events {
        let Some(d) = current.get(e.subject_id.as_str()) else {
            continue;
        };
        if e.body
            .get("client")
            .and_then(|v| v.as_str())
            .is_some_and(|c| c != d.client)
            || d.added_at.is_some_and(|added| e.at < added)
            || e.body
                .get("import")
                .and_then(|v| v.as_i64())
                .is_some_and(|id| import_of(d).is_none_or(|i| i.id != id))
        {
            continue;
        }
        by_hash.entry(e.subject_id.as_str()).or_default().push(e);
    }
    // A download a native grab names goes by the grab's release name: its client may name it
    // after the link its file came from.
    let release_of =
        |d: &Download| grab_of(d).map_or_else(|| d.name.clone(), |g| g.release.clone());
    let parsed: Vec<ParsedRelease> = downloads
        .iter()
        .map(|d| release::parse(&release_of(d)))
        .collect();
    // Episode names the catalog knows, for single episodes of known shows.
    let episode_keys: Vec<(i64, i32, i32)> = downloads
        .iter()
        .zip(&parsed)
        .filter_map(|(d, p)| {
            let title = d.title_id?;
            match (p.season, p.episodes.first()) {
                (Some(s), Some(e)) => Some((title, i32::from(s), i32::from(*e))),
                _ => None,
            }
        })
        .collect();
    let names: HashMap<(i64, i32, i32), String> = if full {
        catalog_store::episode_names_of(pool, &episode_keys)
            .await?
            .into_iter()
            .filter_map(|n| Some(((n.title_id, n.season_number, n.episode_number), n.name?)))
            .collect()
    } else {
        HashMap::new()
    };
    let active = state.policy.current();
    let policy = &active.policy;
    let mut out = Vec::with_capacity(downloads.len());
    let instances: Vec<_> = downloads.iter().map(Download::instance).collect();
    let removals = removal_states(pool, &downloads, &instances).await?;
    for ((d, p), instance) in downloads.iter().zip(&parsed).zip(instances) {
        let removal = match removals.get(&d.hash).map(|(s, at)| (s.as_str(), *at)) {
            Some(("pending" | "sending" | "sent", _)) => Some(QueueRemoval::Pending),
            Some(("unknown", _)) => Some(QueueRemoval::Unconfirmed),
            Some(("failed", _)) => Some(QueueRemoval::Failed),
            Some(("cancelled", _)) => Some(QueueRemoval::Cancelled),
            // A confirmed manager removal supersedes an older snapshot. Do not hide a
            // download the client actually reports again after that confirmation.
            Some(("confirmed", Some(at))) if d.updated_at <= at => continue,
            Some(("confirmed", _)) => Some(QueueRemoval::StillListed),
            _ => None,
        };
        // The download client that lists it, by its name.
        let client = integration_name(state, Some(&d.client))
            .unwrap_or_else(|| "the download client".to_string());
        let grab = grab_of(d);
        // What the owner said it is, until that import is canceled.
        let by_hand = by_hand_of(d).filter(|i| i.state != "cancelled");
        let card = by_hand
            .map(|i| import_card(&cards, i))
            .or_else(|| d.title_id.and_then(|id| cards.card(id)))
            .or_else(|| grab.map(|g| grab_card(&cards, g)));
        let kind = kind_of(state, card.as_ref(), d.owner.as_deref(), p);
        let title = card.unwrap_or_else(|| TitleCard {
            id: None,
            kind: kind.clone(),
            title: p.title.clone().unwrap_or_else(|| d.name.clone()),
            year: p.year.map(i32::from),
            poster: None,
            rating: None,
            rating_sources: Vec::new(),
            state: None,
        });
        let evs: &[&Event] = match by_hash.get(d.hash.as_str()) {
            Some(list) => list.as_slice(),
            None => &[],
        };
        // A finished download its manager holds back from the library: who refused, why, and
        // the scores when the manager says them; its own sentence stays beside it.
        let refusal = d
            .owner
            .as_deref()
            .filter(|_| d.stuck && refusal::is_refused(d.queue_state.as_deref()))
            .map(|owner| {
                let messages: Vec<String> =
                    serde_json::from_value(d.queue_messages.clone()).unwrap_or_default();
                let by = integration_name(state, Some(owner)).unwrap_or_default();
                refusal::read(&by, &messages)
            });
        // Only a later import of this same grab supersedes the download failure.
        // A torrent can be at 100% but still in error. Starting an import from its
        // progress alone does not clear that error. Placement is stronger evidence.
        let import = import_of(d);
        let failure = failure_of(d).filter(|f| {
            !import.is_some_and(|i| {
                i.grab_act_id == Some(f.act_id)
                    && i.updated_at >= f.failed_at
                    && i.state != "cancelled"
                    && (d.status.as_deref() != Some("failed")
                        || crate::acquire::failed::IMPORT_DONE.contains(&i.state.as_str()))
            })
        });
        let attention = if let Some(f) = failure {
            Some(QueueAttention {
                reason: f.reason(),
                since: Some(f.failed_at),
                message: f.message.clone(),
            })
        } else if let Some(r) = &refusal {
            Some(QueueAttention {
                reason: refusal::words(r),
                since: last_of(evs, "download_stuck"),
                message: d.stuck_reason.clone(),
            })
        } else if d.stuck {
            Some(QueueAttention {
                reason: sentence(
                    d.stuck_reason
                        .as_deref()
                        .unwrap_or("Manager reports a problem"),
                ),
                since: last_of(evs, "download_stuck"),
                message: None,
            })
        } else if d.orphan && by_hand.is_none() {
            Some(QueueAttention {
                reason: sentence(d.orphan_reason.as_deref().unwrap_or("No manager")),
                since: last_of(evs, "download_orphaned"),
                message: None,
            })
        } else {
            import.and_then(import_attention)
        };
        let facts = HeldFacts::from_release(p);
        // An import by hand is of one season, whatever the name reads as.
        let asked = by_hand.and_then(|i| i.season);
        let season = asked.or(p.season.map(i32::from));
        let named = p
            .episodes
            .first()
            .filter(|_| p.season.map(i32::from) == season);
        let (episode, pack) = match (season, named) {
            (Some(s), Some(n)) => (
                Some(EpisodeLine {
                    season: s,
                    number: i32::from(*n),
                    title: d
                        .title_id
                        .and_then(|t| names.get(&(t, s, i32::from(*n))).cloned()),
                }),
                None,
            ),
            (Some(s), None) if kind == "show" => (None, Some(Pack { season: s })),
            _ => (None, None),
        };
        let lane = d
            .title_id
            .and_then(|t| cards.lane(t, d.owner.as_deref()))
            .and_then(|l| policy.lane(&l))
            .or_else(|| grab.and_then(|g| policy.lane(&g.profile)));
        let (score, trace) = match lane.filter(|_| full) {
            Some(lane) => {
                let ctx = EvalContext {
                    size_bytes: u64::try_from(d.size_bytes).ok(),
                    ..EvalContext::default()
                };
                let v = evaluate(policy, lane, p, &ctx);
                (
                    Some(v.score),
                    v.trace
                        .into_iter()
                        .map(|t| TraceStep {
                            label: t.label,
                            points: t.points,
                            why: t.why,
                        })
                        .collect(),
                )
            }
            None => (None, Vec::new()),
        };
        let request = grab.and_then(|g| g.request_id).map(|id| format!("r-{id}"));
        let mut steps = if full {
            timeline(evs, &client, d.owner.is_some(), d.usenet())
        } else {
            Vec::new()
        };
        if let Some(g) = grab.filter(|_| full) {
            steps.insert(0, grabbed_step(g));
        }
        let progress = (d.progress * 1000.0).round() / 10.0;
        out.push(Queued {
            row: QueueRow {
                manager_id: d.owner.clone(),
                client_id: d.client.clone(),
                delivery_act: grab.map(|g| g.act_id),
                reported_at: Some(d.updated_at),
                native_library_id: grab
                    .filter(|g| {
                        d.owner.is_none() && d.title_id.is_none_or(|id| g.title_id == Some(id))
                    })
                    .map(|g| g.library_id.clone())
                    .or_else(|| by_hand.map(|i| i.library_id.clone())),
                id: format!("q-{}", d.hash.to_ascii_lowercase()),
                kind,
                title,
                episode,
                pack,
                edition: p.editions.first().cloned(),
                release: release_of(d),
                quality: labels::quality_text(facts.resolution, facts.source),
                resolution: facts.resolution.map(labels::lines),
                source: facts.source.map(|s| labels::source(s).to_string()),
                codec: facts.video_codec.map(|c| labels::codec(c).to_string()),
                hdr: labels::hdr(&facts.hdr),
                group: facts.group.clone(),
                indexer: d
                    .indexer
                    .clone()
                    .or_else(|| grab.map(|g| g.indexer.clone())),
                client: Some(client.clone()),
                manager: integration_name(state, d.owner.as_deref()),
                stage: failure
                    .map(|_| "failed")
                    .or_else(|| import.and_then(import_stage))
                    .unwrap_or_else(|| {
                        labels::queue_stage(
                            d.orphan && by_hand.is_none(),
                            d.progress,
                            d.queue_state.is_some(),
                            d.usenet(),
                            d.status.as_deref(),
                        )
                    })
                    .to_string(),
                instance: Some(instance),
                removal,
                attention,
                refusal,
                progress,
                size: d.size_bytes,
                done: (d.size_bytes as f64 * d.progress.clamp(0.0, 1.0)).round() as i64,
                speed: d.speed_bytes.map(i64::from),
                eta: d.eta_seconds.map(i64::from),
                seeds: d.seeds.map(i64::from),
                peers: d.peers.map(i64::from),
                added: d.added_at,
                profile: d
                    .title_id
                    .and_then(|t| cards.profile(t, d.owner.as_deref()))
                    .or_else(|| grab.and_then(|_| lane.map(|l| l.label.clone()))),
                score,
                trace,
                timeline: steps,
                request,
                import: import
                    .filter(|i| i.by_hand() || same_category(d))
                    .and_then(|i| import_views.iter().find(|v| v.id == i.id))
                    .cloned(),
            },
        });
    }
    Ok(out)
}

/// What one manager did: what it answers now, and what was kept of it
/// ([`crate::lifecycle::history`]), newest first.
struct Done {
    engine: String,
    kind: TitleKind,
    entries: Vec<(HistoryEntry, KeptTitle)>,
}

/// Every manager's list. A manager that was removed or does not answer has what was kept.
fn done_by_managers(live: &[ManagerList<HistoryEntry>], kept: Vec<Kept>) -> Vec<Done> {
    let mut out: Vec<Done> = live
        .iter()
        .map(|l| Done {
            engine: l.engine.clone(),
            kind: l.kind,
            entries: l
                .entries
                .iter()
                .map(|e| (e.clone(), KeptTitle::default()))
                .collect(),
        })
        .collect();
    for k in kept {
        let at = match out
            .iter()
            .position(|d| d.engine == k.manager && d.kind == k.kind)
        {
            Some(at) => at,
            None => {
                out.push(Done {
                    engine: k.manager,
                    kind: k.kind,
                    entries: Vec::new(),
                });
                out.len() - 1
            }
        };
        let entries = &mut out[at].entries;
        // A manager made anew uses its numbers again: the live record keeps the number.
        match entries.iter_mut().find(|(e, _)| e.id == k.entry.id) {
            Some((e, title)) if e.at == k.entry.at => *title = k.title,
            Some(_) => {}
            None => entries.push((k.entry, k.title)),
        }
    }
    for done in &mut out {
        done.entries
            .sort_by(|(a, _), (b, _)| b.at.cmp(&a.at).then(b.id.cmp(&a.id)));
        done.entries.truncate(HISTORY_ROWS);
    }
    out
}

/// The managers' history, with upgrades folded into one row, and what Singularr did itself, newest
/// first. A manager's records stay after it is removed.
pub async fn history(state: &AppState) -> AppResult<Vec<HistoryRow>> {
    let kept = history::newest(&state.pool, HISTORY_ROWS as i64).await?;
    let lists = done_by_managers(&managers::history(state).await, kept);
    let wanted: Vec<(String, Vec<i64>)> = lists
        .iter()
        .map(|l| {
            (
                l.engine.clone(),
                l.entries
                    .iter()
                    .filter_map(|(e, _)| e.engine_title_id)
                    .collect(),
            )
        })
        .collect();
    let cards = Cards::of_engine_titles(&state.pool, &wanted).await?;
    let known: Vec<i64> = lists
        .iter()
        .flat_map(|l| l.entries.iter().filter_map(|(_, t)| t.title_id))
        .collect();
    let kept_cards = Cards::of_titles(&state.pool, &known).await?;
    let mut rows = Vec::new();
    for list in &lists {
        let events: Vec<labels::Event<'_>> = list
            .entries
            .iter()
            .map(|(e, _)| labels::Event {
                at: e.at,
                title: e.engine_title_id,
                episode: e.episode.as_ref().map(|x| (x.season, x.number)),
                event: &e.event,
                reason: e.reason.as_deref(),
                quality: e.quality.as_deref(),
            })
            .collect();
        let kind = list.kind.as_str();
        for ((e, kept), folded) in list.entries.iter().zip(labels::fold_upgrades(&events)) {
            let Some((event, from)) = folded else {
                continue;
            };
            let release = e.source_title.clone().unwrap_or_default();
            // A record whose title the catalog does not hold is named as it was kept, else by
            // its release.
            let title = match kept.title_id.and_then(|id| kept_cards.card(id)) {
                Some(card) => card,
                None => {
                    let name = kept.name.as_deref().unwrap_or(&release);
                    let mut card =
                        cards.card_for(&list.engine, e.engine_title_id.unwrap_or(0), kind, name);
                    if card.id.is_none() && kept.name.is_some() {
                        card.id = labels::title_id(kind, kept.tmdb_id);
                        card.year = kept.year;
                    }
                    card
                }
            };
            let detail = match event {
                "grabbed" => match &e.indexer {
                    Some(i) => format!("From {i}: {release}"),
                    None => release.clone(),
                },
                "imported" | "upgraded" => match &e.imported_path {
                    Some(p) => format!("{} into {}", labels::file_name(p), parent(p)),
                    None => release.clone(),
                },
                _ => e
                    .reason
                    .as_deref()
                    .map(sentence)
                    .unwrap_or_else(|| release.clone()),
            };
            rows.push(HistoryRow {
                id: format!("h-{}-{}", list.engine, e.id),
                at: e.at,
                kind: kind.to_string(),
                title,
                episode: e.episode.as_ref().map(|x| EpisodeLine {
                    season: x.season,
                    number: x.number,
                    title: x.title.clone(),
                }),
                event: event.to_string(),
                source: e
                    .quality
                    .as_deref()
                    .and_then(labels::source_of_quality)
                    .map(str::to_string),
                quality: e.quality.clone(),
                from: from.map(str::to_string),
                detail,
                size: e.size,
                group: e.group.clone(),
                indexer: e.indexer.clone(),
            });
        }
    }
    rows.extend(own::history(state).await?);
    rows.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
    rows.truncate(HISTORY_ROWS);
    Ok(rows)
}

/// The folder a path is in.
pub(super) fn parent(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit_once(['/', '\\'])
        .map_or("", |(p, _)| p)
}

/// The quality a profile wants: its cutoff, else the first of its best step.
pub(super) fn wants(lane: &Lane) -> Option<String> {
    lane.cutoff_quality
        .clone()
        .or_else(|| lane.ladder.first().and_then(|s| s.first().cloned()))
}

/// What is wanted: the managers' lists, each missing first, then below the cutoff; then what the
/// libraries Singularr manages want.
pub async fn wanted(state: &AppState) -> AppResult<Vec<WantedRow>> {
    let lists = managers::wanted(state).await;
    let engine_ids: Vec<(String, Vec<i64>)> = lists
        .iter()
        .map(|w| {
            (
                w.engine.clone(),
                w.missing
                    .entries
                    .iter()
                    .chain(&w.cutoff.entries)
                    .map(|e| e.engine_title_id)
                    .collect(),
            )
        })
        .collect();
    let cards = Cards::of_engine_titles(&state.pool, &engine_ids).await?;
    let active = state.policy.current();
    let policy = &active.policy;
    let mut rows = Vec::new();
    for w in lists.iter() {
        let kind = w.kind.as_str();
        for (why, list, page) in [
            ("missing", "missing", &w.missing),
            ("upgrade", "cutoff", &w.cutoff),
        ] {
            for e in &page.entries {
                let title_id = cards.title_of(&w.engine, e.engine_title_id);
                let title = cards.card_for(&w.engine, e.engine_title_id, kind, "Unknown title");
                let lane = title_id
                    .and_then(|t| cards.lane(t, Some(&w.engine)))
                    .and_then(|l| policy.lane(&l));
                rows.push(WantedRow {
                    id: format!("w-{}-{list}-{}", w.engine, e.id),
                    kind: kind.to_string(),
                    title,
                    episode: e.episode.as_ref().map(|x| EpisodeLine {
                        season: x.season,
                        number: x.number,
                        title: x.title.clone(),
                    }),
                    edition: None,
                    why: why.to_string(),
                    released: e.released.map(|r| r.date_naive()),
                    profile: title_id.and_then(|t| cards.profile(t, Some(&w.engine))),
                    have: e.have.clone(),
                    want: lane.and_then(wants),
                    last_search: e.last_search,
                    monitored: e.monitored,
                });
            }
        }
    }
    rows.extend(own::wanted(state).await?);
    Ok(rows)
}

/// The parts of the Activity answer a caller wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    pub queue: bool,
    pub history: bool,
    pub wanted: bool,
}

impl Parts {
    /// The queue alone (`GET /api/v1/activity/queue`).
    pub const QUEUE: Parts = Parts {
        queue: true,
        history: false,
        wanted: false,
    };
    /// The managers' history alone (`GET /api/v1/activity/history`).
    pub const HISTORY: Parts = Parts {
        queue: false,
        history: true,
        wanted: false,
    };
    /// The managers' wanted lists alone (`GET /api/v1/activity/wanted`).
    pub const WANTED: Parts = Parts {
        queue: false,
        history: false,
        wanted: true,
    };
}

/// One part of the answer when it is wanted. A part that is not wanted is never started, so
/// what it would read (the managers, for history and wanted) is not asked.
async fn part<T>(wanted: bool, read: impl Future<Output = AppResult<T>>) -> AppResult<Option<T>> {
    if wanted {
        read.await.map(Some)
    } else {
        Ok(None)
    }
}

/// The Activity answer: the parts asked for, read side by side.
pub async fn activity(state: &AppState, parts: Parts) -> AppResult<Activity> {
    let (queue, history, wanted) = tokio::join!(
        part(parts.queue, queue(state, true)),
        part(parts.history, history(state)),
        part(parts.wanted, wanted(state)),
    );
    Ok(Activity {
        queue: queue?.map(|rows| rows.into_iter().map(|q| q.row).collect()),
        history: history?,
        wanted: wanted?,
    })
}
