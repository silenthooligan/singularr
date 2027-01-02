//! The requests asked for on Singularr Requests, as the full process handles them.
//!
//! The face only inserts an intent. This process picks it up (woken by `NOTIFY
//! request_intents`, and by a poll every 15 seconds in case a notice was missed), applies the
//! request rules (the season gate, the owner exemption by Seerr user id) and records what it
//! would send to Seerr on the requester's behalf. The scheduled job may attach
//! a delivery to the recorded outcome for an authorized HD movie or whole
//! seasons. Explicit previews and existing recorded outcomes stay previews.
//!
//! The portal's login cannot hold the worker: each intent is handled in a transaction whose lock
//! waits are bounded ([`VIEWER_WAIT`]), so a portal transaction that holds a viewer stalls only
//! that viewer's intents, until the next run. Each intent is read on its own: one that cannot
//! be read is set `failed`, with its event, and the batch goes on.

use super::model::RequestIntent;
use super::rules::{RuleInput, Rules, season_gate, season_gate_with_held};
use super::service::rule_input;
use super::store;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::{Journal, JournalTx, event};
use crate::core::model::{Page, Paging};
use crate::core::runtime::{self, RunNow};
use crate::core::store::lock_timed_out;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// The channel the intent trigger notifies.
pub const CHANNEL: &str = "request_intents";

/// The states an intent can be in.
pub const STATES: [&str; 3] = ["new", "shadow", "failed"];

/// What the full process makes of one intent: the season gate, and what it would send.
/// Connected viewers use Seerr's request history. Native viewers use the seasons already
/// accepted on earlier portal receipts for their Plex identity.
fn shadow_outcome(
    intent: &RequestIntent,
    rules: &Rules,
    others: &[RuleInput<'_>],
    held: Option<Vec<i32>>,
) -> Value {
    let input = RuleInput {
        // An intent has no Seerr id yet; a negative one never matches a stored request.
        seerr_id: -intent.id,
        site: &intent.site,
        kind: &intent.kind,
        is_4k: false,
        request_status: "pending",
        media_status: "unknown",
        requested_by: &intent.requested_by,
        requested_by_id: intent.seerr_user_id,
        tmdb_id: Some(intent.tmdb_id),
        created_at: intent.asked_at,
        seasons: &intent.seasons,
    };
    let mut gate = match held {
        Some(seasons) => {
            season_gate_with_held(rules, &input, seasons, intent.episode_number.is_some())
        }
        None => season_gate(rules, &input, others),
    };
    // A legacy or directly submitted season-zero row must never become a whole-season request.
    if intent.kind == "show" && intent.seasons.contains(&0) && intent.episode_number.is_none() {
        gate.result = "decline".into();
        gate.reason = "Specials are requested one episode at a time.".into();
        gate.approved.clear();
        gate.declined.clone_from(&gate.asked);
    }
    let would_send = if gate.result == "decline"
        || intent.episode_number.is_some()
        || intent.seerr_user_id.is_none()
    {
        Value::Null
    } else {
        let mut body = json!({
            "mediaType": if intent.kind == "show" { "tv" } else { "movie" },
            "mediaId": intent.tmdb_id,
            "is4k": false,
            "userId": intent.seerr_user_id,
        });
        if intent.kind == "show" {
            body["seasons"] = json!(gate.approved);
        }
        json!({ "method": "POST", "path": "/api/v1/request", "site": intent.site, "body": body })
    };
    json!({
        "stage": "R1",
        "sent": false,
        "note": "Shadow: what would be sent is recorded; nothing reaches Seerr.",
        "owner": rules.is_owner(intent.seerr_user_id),
        "gate": gate,
        "would_send": would_send,
    })
}

/// How long the worker waits for a lock a portal transaction holds (a viewer's, or a row of
/// that viewer's intents) before that intent waits for the next run. A sign-in or a request
/// holds it for milliseconds; a portal whose connection stalls holds it for good.
pub const VIEWER_WAIT: Duration = Duration::from_secs(2);

/// What a run of the worker did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Handled {
    /// Intents recorded with their outcome.
    pub recorded: usize,
    /// Intents that could not be read, set failed.
    pub failed: usize,
    /// Intents left for the next run: a portal transaction held their viewer past the wait.
    pub waiting: usize,
}

impl Handled {
    /// The job's line: `3 intents`, `3 intents, 1 failed, 1 waiting`.
    pub fn line(&self) -> String {
        let mut line = crate::core::units::counted(self.recorded as i64, "intent", "intents");
        if self.failed > 0 {
            line.push_str(&format!(", {} failed", self.failed));
        }
        if self.waiting > 0 {
            line.push_str(&format!(", {} waiting", self.waiting));
        }
        line
    }
}

/// What an intent that cannot be read is set failed with.
const UNREADABLE: &str = "The request could not be read.";

/// Handle every intent that is still `new`. Returns how many were recorded.
pub async fn process_new(
    pool: &PgPool,
    journal: &Journal,
    rules: &Rules,
) -> Result<usize, sqlx::Error> {
    process(pool, journal, rules).await.map(|h| h.recorded)
}

/// Handle every intent that is still `new`, each read on its own, oldest first: one that cannot
/// be read is set failed, one whose viewer a portal transaction holds waits for the next run.
/// Once a viewer was held past the wait, that viewer's other intents of the run wait too,
/// without a wait each.
pub async fn process(
    pool: &PgPool,
    journal: &Journal,
    rules: &Rules,
) -> Result<Handled, sqlx::Error> {
    process_with(pool, journal, rules, None).await
}

pub(super) async fn process_with(
    pool: &PgPool,
    journal: &Journal,
    rules: &Rules,
    delivery: Option<&super::connected::Delivery>,
) -> Result<Handled, sqlx::Error> {
    let mut handled = Handled::default();
    super::native::settle_withdrawals(pool, journal).await?;
    store::updates::publish_issues(pool, journal).await?;
    if store::devices::publish(pool, journal).await? {
        // A person waits for the word on the device in their hand, not for the next commit.
        runtime::run_now(pool, crate::notify::service::JOB).await?;
    }
    let mut held_viewers: HashSet<i64> = HashSet::new();
    let mut after = None;
    loop {
        let ids = store::new_intent_ids(pool, after, 50).await?;
        let Some(&(last, _, at)) = ids.last() else {
            return Ok(handled);
        };
        after = Some((at, last));
        for (id, viewer, _) in ids {
            if held_viewers.contains(&viewer) {
                handled.waiting += 1;
                continue;
            }
            let done = match store::intent(pool, id).await {
                Ok(Some(intent)) if intent.state == "new" => {
                    let prepared = match delivery {
                        Some(d) => d.prepare(&intent).await?,
                        None => None,
                    };
                    process_prepared(
                        pool,
                        journal,
                        rules,
                        &intent,
                        prepared.as_ref(),
                        delivery.is_some(),
                    )
                    .await
                    .map(|n| handled.recorded += n)
                }
                // Settled meanwhile: by the owner, or with an earlier intent of its viewer.
                Ok(_) => Ok(()),
                Err(sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) => {
                    tracing::warn!(intent = id, "an intent that cannot be read is set failed");
                    fail_unreadable(pool, journal, id)
                        .await
                        .map(|failed| handled.failed += usize::from(failed))
                }
                Err(e) => Err(e),
            };
            match done {
                Ok(()) => {}
                Err(e) if lock_timed_out(&e) => {
                    tracing::warn!(
                        intent = id,
                        "a portal transaction holds this intent's viewer; the viewer's intents wait for the next run"
                    );
                    held_viewers.insert(viewer);
                    handled.waiting += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// Set an intent that cannot be read failed, with its event. False when it was settled meanwhile.
async fn fail_unreadable(pool: &PgPool, journal: &Journal, id: i64) -> Result<bool, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    store::bound_lock_waits(tx.conn(), VIEWER_WAIT).await?;
    if !store::fail_intent(tx.conn(), id, &json!({ "error": UNREADABLE })).await? {
        return Ok(false);
    }
    tx.append_one(event(
        "request_intent_failed",
        "request_intent",
        id,
        "requests:shadow",
        json!({ "intent_id": id, "error": UNREADABLE }),
    ))
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Evaluate intake through this intent. Approving a later episode from the owner screen
/// settles earlier reservations in the same order as the scheduled worker. Every lock wait of
/// its transaction is bounded ([`VIEWER_WAIT`]); one that runs out fails with 55P03.
pub async fn process_one(
    pool: &PgPool,
    journal: &Journal,
    rules: &Rules,
    intent: &RequestIntent,
) -> Result<usize, sqlx::Error> {
    process_prepared(pool, journal, rules, intent, None, false).await
}

async fn process_prepared(
    pool: &PgPool,
    journal: &Journal,
    rules: &Rules,
    intent: &RequestIntent,
    prepared: Option<&super::connected::Prepared<'_>>,
    single: bool,
) -> Result<usize, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    store::bound_lock_waits(tx.conn(), VIEWER_WAIT).await?;
    let pending = if let Some(pending) = store::policy_queue(tx.conn(), intent).await? {
        pending
    } else if intent.kind == "show" {
        store::pending_show_through(tx.conn(), intent).await?
    } else {
        vec![intent.clone()]
    };
    // Another row could have committed since the page read. Leave
    // both fresh for the next pass instead of consuming an earlier
    // request without preparing it or giving a later one its slot.
    // An immediate owner decision has no delivery preparation for earlier
    // Connected seasons. Leave those rows to the scheduled worker in order.
    let earlier_connected = pending
        .iter()
        .any(|r| r.id != intent.id && r.seerr_user_id.is_some() && r.episode_number.is_none());
    if (single && pending.len() > 1) || earlier_connected {
        return Ok(0);
    }
    let stored = if prepared.is_none()
        && intent.kind == "show"
        && pending.iter().any(|i| i.seerr_user_id.is_some())
    {
        store::show_requests(tx.conn(), &[intent.tmdb_id]).await?
    } else {
        Vec::new()
    };
    let others: Vec<RuleInput<'_>> = stored.iter().map(|s| rule_input(&s.facts)).collect();
    let mut handled = 0;
    for queued in pending {
        let evaluated = if queued.seerr_user_id.is_none() {
            super::approvals::evaluate(tx.conn(), &queued).await?
        } else {
            None
        };
        let held = if evaluated.is_some() {
            None
        } else if queued.seerr_user_id.is_none() {
            Some(if queued.kind == "show" && rules.season_gate {
                store::held_portal_seasons(tx.conn(), queued.id).await?
            } else {
                Vec::new()
            })
        } else if prepared.is_some() && queued.kind == "show" {
            Some(super::connected::held_seasons(tx.conn(), queued.id).await?)
        } else {
            None
        };
        let legacy = evaluated.is_none();
        let mut outcome =
            evaluated.unwrap_or_else(|| shadow_outcome(&queued, rules, &others, held));
        // Keep the receipt and season decision. Never substitute a newer account.
        if !outcome["would_send"].is_null()
            && !store::connected_requester_matches(tx.conn(), &queued).await?
        {
            outcome["would_send"] = Value::Null;
            outcome["hold"] = json!("requester_changed");
            outcome["note"] =
                json!("Viewer access or the linked account changed. Nothing was sent.");
        }
        // A request of a viewer set to automatic approval is marked to be approved at once: the
        // fulfillment, woken at the commit, reads the title's record (TMDB may take seconds, so
        // never in this transaction) and approves it under the rules' outcome, as the owner's
        // Approve does. A refusal (declined, no Native library) leaves it as recorded.
        let auto = outcome["auto_approve"] == true
            || (legacy
                && queued.preferred_edition.is_none()
                && queued.seerr_user_id.is_none()
                && super::native::auto_approves(tx.conn(), queued.id).await?);
        if auto {
            outcome["auto_approve"] = Value::Bool(true);
        }
        let ready = prepared.filter(|_| queued.id == intent.id);
        if record_outcome(&mut tx, &queued, outcome, ready, journal).await? {
            handled += 1;
            if auto {
                sqlx::query("SELECT pg_notify($1, $2)")
                    .bind(super::native::CHANNEL)
                    .bind(queued.id.to_string())
                    .execute(tx.conn())
                    .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(handled)
}

async fn record_outcome(
    tx: &mut JournalTx,
    intent: &RequestIntent,
    outcome: Value,
    ready: Option<&super::connected::Prepared<'_>>,
    journal: &Journal,
) -> Result<bool, sqlx::Error> {
    if store::finish_intent(tx.conn(), intent.id, "shadow", &outcome).await? {
        let queued = match ready {
            Some(ready) => ready.enqueue(tx, journal).await?,
            None => false,
        };
        tx.append_one(event(
            "request_intent_shadowed",
            "request_intent",
            intent.id,
            "requests:shadow",
            json!({
                "intent_id": intent.id,
                "is_4k":intent.is_4k,
                "site": intent.site,
                // Decided and fulfilled here. Any other goes on to Seerr, whose read tells it.
                "native": intent.seerr_user_id.is_none(),
                "requested_by": intent.requested_by,
                "kind": intent.kind,
                "tmdb_id": intent.tmdb_id,
                "title": intent.title,
                "year": intent.year,
                "seasons": intent.seasons,
                "episode_number": intent.episode_number,
                "gate": outcome["gate"]["result"],
                "policy_revision": outcome["policy_revision"],
                "verdict":outcome["policy"]["verdict"],
                "would_send": outcome["would_send"],
                "hold": outcome["hold"],
                "queued": queued,
            }),
        ))
        .await?;
        return Ok(true);
    }
    Ok(false)
}

/// The key of the intents' schedule in the job runtime.
pub const JOB: &str = "singularr:intents";

/// The kind of the intents' job: its handler.
pub const KIND: &str = "requests.intents";

/// The intake job checks fresh requests every 15 seconds. A notice
/// from the portal asks for a run at once ([`spawn_trigger`]).
pub struct IntentsJob {
    pub delivery: super::connected::Delivery,
    pub journal: Journal,
    pub rules: Rules,
}

#[async_trait::async_trait]
impl crate::core::runtime::Handler for IntentsJob {
    async fn run(
        &self,
        cx: crate::core::runtime::Cx,
    ) -> Result<crate::core::runtime::Done, crate::core::runtime::Failed> {
        let journal = self.journal.fenced(std::sync::Arc::new(cx.lease));
        match self.delivery.process(&journal, &self.rules).await {
            Ok(handled) => {
                if handled.recorded > 0 {
                    tracing::info!(intents = handled.recorded, "request intents recorded");
                }
                Ok(crate::core::runtime::Done::from(handled.line()))
            }
            Err(e) => {
                tracing::warn!(error = %e, "request intents were not handled");
                Err(crate::core::runtime::Failed::from(e.to_string()))
            }
        }
    }
}

/// The first wait before the intents' listener connects again. Each wait doubles the last.
const LISTEN_AGAIN: Duration = Duration::from_secs(1);
/// The longest wait before the intents' listener connects again.
const LISTEN_AGAIN_MAX: Duration = Duration::from_secs(60);

/// What a notice from the portal asks of the intents' job: a run now. While a run is on, one run
/// after it: the notice may have come after that run read the intents.
#[derive(Clone)]
pub struct Trigger {
    pool: PgPool,
    /// A run after the one that is on was asked for. More notices in that run ask for nothing more.
    following: Arc<AtomicBool>,
}

impl Trigger {
    pub fn new(pool: PgPool) -> Trigger {
        Trigger {
            pool,
            following: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Ask for a run now. While a run is on, the task that asks for one run after it
    /// ([`runtime::run_after`]). `None` when this notice started no such task.
    pub async fn notice(&self) -> Option<JoinHandle<()>> {
        match runtime::run_now(&self.pool, JOB).await {
            Ok(RunNow::Running) => {
                if self.following.swap(true, Ordering::AcqRel) {
                    return None;
                }
                let pool = self.pool.clone();
                let following = self.following.clone();
                Some(tokio::spawn(async move {
                    if let Err(e) = runtime::run_after(&pool, JOB, json!({})).await {
                        tracing::warn!(error = %e, "the intents' run after the one on was not asked for");
                    }
                    following.store(false, Ordering::Release);
                }))
            }
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(error = %e, "the intents' job was not asked for");
                None
            }
        }
    }
}

/// Ask the intents' job for a run each time the portal records an intent (`NOTIFY
/// request_intents`, [`Trigger::notice`]). A listener that comes up asks for one run: the notices
/// sent while none listened are caught up. A listener that fails connects again after a wait that
/// doubles from 1 s to 60 s. One that stayed up 60 s starts again from 1 s. Meanwhile the job's
/// own 15 s and the runtime's wake-up stand. Stop it by aborting the handle.
pub fn spawn_trigger(pool: PgPool) -> JoinHandle<()> {
    tokio::spawn(async move {
        let trigger = Trigger::new(pool.clone());
        let mut wait = LISTEN_AGAIN;
        loop {
            match listen(&pool).await {
                Ok(mut listener) => {
                    let up = Instant::now();
                    trigger.notice().await;
                    loop {
                        match listener.recv().await {
                            Ok(_) => {
                                trigger.notice().await;
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "the intents' listener broke off; it connects again");
                                break;
                            }
                        }
                    }
                    if up.elapsed() >= LISTEN_AGAIN_MAX {
                        wait = LISTEN_AGAIN;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "the intents' listener could not listen; it tries again");
                }
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(LISTEN_AGAIN_MAX);
        }
    })
}

/// A listener on the intents' channel.
async fn listen(pool: &PgPool) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(CHANNEL).await?;
    Ok(listener)
}

/// The intents, newest first, for the owner's Requests page and `GET /api/v1/requests/intents`.
pub async fn list(
    pool: &PgPool,
    state: Option<&str>,
    page: Option<u32>,
    per_page: Option<u32>,
) -> AppResult<Page<RequestIntent>> {
    list_scoped(pool, state, None, None, page, per_page).await
}

pub async fn list_scoped(
    pool: &PgPool,
    state: Option<&str>,
    scope: Option<&str>,
    id: Option<i64>,
    page: Option<u32>,
    per_page: Option<u32>,
) -> AppResult<Page<RequestIntent>> {
    if scope.is_some_and(|word| !matches!(word, "episode" | "native" | "waiting")) {
        return Err(AppError::bad_request(
            "Use episode, native or waiting for the intent scope.",
        ));
    }
    let state = state.map(str::trim).filter(|s| !s.is_empty());
    if let Some(s) = state
        && !STATES.contains(&s)
    {
        return Err(AppError::bad_request(format!(
            "state is one of new, shadow, failed, not `{s}`"
        )));
    }
    let paging = Paging::new(page, per_page);
    let (items, total) = store::list_intents(pool, state, scope, id, paging).await?;
    Ok(Page::new(items, paging, total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn rules() -> Rules {
        Rules {
            owners: vec![1],
            max_seasons: 2,
            season_gate: true,
        }
    }

    fn intent(kind: &str, seasons: &[i32], user: i64) -> RequestIntent {
        RequestIntent {
            id: 7,
            episode_state: None,
            native_state: None,
            withdrawn: false,
            preferred_edition: None,
            native_reason: None,
            native_seasons: None,
            native_edition: None,
            destination: None,
            choose_library: None,
            site: "plex".to_string(),
            requested_by: "Friend".to_string(),
            seerr_user_id: Some(user),
            is_4k: false,
            kind: kind.to_string(),
            tmdb_id: 1396,
            seasons: seasons.to_vec(),
            episode_number: None,
            title: Some("A Show".to_string()),
            year: Some(2008),
            asked_at: Utc.with_ymd_and_hms(2026, 11, 22, 12, 0, 0).unwrap(),
            state: "new".to_string(),
            processed_at: None,
            outcome: None,
        }
    }

    #[test]
    fn an_episode_never_generates_a_whole_season_payload() {
        for number in [0, 1] {
            let mut single = intent("show", &[number], 7);
            single.episode_number = Some(2);
            let result = shadow_outcome(&single, &rules(), &[], None);
            assert_ne!(result["gate"]["result"], "decline");
            assert_eq!(result["gate"]["approved"], json!([number]));
            assert_eq!(result["sent"], false);
            assert!(result["would_send"].is_null());
        }
        for scope in [vec![0], vec![0, 1]] {
            let result = shadow_outcome(&intent("show", &scope, 1), &rules(), &[], None);
            assert_eq!(result["gate"]["result"], "decline");
            assert!(result["would_send"].is_null());
        }
    }

    #[test]
    fn a_movie_would_go_out_as_the_requester_in_hd() {
        let o = shadow_outcome(&intent("movie", &[], 7), &rules(), &[], None);
        assert_eq!(o["sent"], false);
        assert_eq!(o["gate"]["result"], "not_gated");
        let body = &o["would_send"]["body"];
        assert_eq!(
            (
                body["mediaType"].as_str(),
                body["mediaId"].as_i64(),
                body["userId"].as_i64()
            ),
            (Some("movie"), Some(1396), Some(7))
        );
        assert_eq!(body["is4k"], false);
        assert!(body.get("seasons").is_none());
    }

    #[test]
    fn unmapped_viewers_share_neither_owner_privileges_nor_a_namesakes_season_history() {
        let mut native = intent("show", &[3], 1);
        native.seerr_user_id = None;
        let namesake = RuleInput {
            seerr_id: 40,
            site: "plex",
            kind: "show",
            is_4k: false,
            request_status: "approved",
            media_status: "processing",
            requested_by: "Friend",
            requested_by_id: Some(1),
            tmdb_id: Some(native.tmdb_id),
            created_at: native.asked_at - chrono::Duration::days(1),
            seasons: &[1, 2],
        };
        let outcome = shadow_outcome(&native, &rules(), &[namesake], Some(Vec::new()));
        assert_eq!(outcome["owner"], false);
        assert_eq!(outcome["gate"]["result"], "approve");
        assert_eq!(outcome["gate"]["held"], json!([]));
        assert!(outcome["would_send"].is_null());
    }

    #[test]
    fn the_season_gate_trims_a_friend_and_spares_the_owner() {
        let friend = shadow_outcome(&intent("show", &[1, 2, 3], 7), &rules(), &[], None);
        assert_eq!(friend["gate"]["result"], "trim");
        assert_eq!(friend["would_send"]["body"]["seasons"], json!([1, 2]));
        assert_eq!(friend["owner"], false);
        let owner = shadow_outcome(&intent("show", &[1, 2, 3], 1), &rules(), &[], None);
        assert_eq!(owner["gate"]["result"], "exempt");
        assert_eq!(owner["would_send"]["body"]["seasons"], json!([1, 2, 3]));
        assert_eq!(owner["owner"], true);
        // Seasons the friend already holds through Seerr count toward the limit.
        let held = [1, 2];
        let earlier = RuleInput {
            seerr_id: 40,
            site: "plex",
            kind: "show",
            is_4k: false,
            request_status: "approved",
            media_status: "processing",
            requested_by: "Friend",
            requested_by_id: Some(7),
            tmdb_id: Some(1396),
            created_at: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(),
            seasons: &held,
        };
        let full = shadow_outcome(&intent("show", &[3], 7), &rules(), &[earlier], None);
        assert_eq!(full["gate"]["result"], "decline");
        assert!(full["would_send"].is_null(), "nothing would be sent");
    }
}
