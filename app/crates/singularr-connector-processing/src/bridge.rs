//! The Bridge adapter, behind [`Processor`]. Bridge is a bridge in front of a worker: it stages a
//! file into a queue folder the worker watches (a job), checks that what the worker made is
//! the same content, has the manager import it, and keeps a ledger of every job.
//!
//! Endpoints used. With GET, without a key: `/health` (whether its watchers and its ledger
//! run, and what it offers beyond its history: `api`) and `/history.json?limit=N` (its jobs,
//! newest first, at most 2000); and on a bridge that says it offers them, `/jobs` (jobs by
//! id, and the jobs older than one) and `/stage?path=` (what staging a file would do, which
//! changes nothing). With POST, the one act ([`calls`]): `/stage` hands a file to a flow, with
//! the key as a bearer when one is configured. `core::outbound` lets that call through only
//! while the integration's access is `act`. A bridge whose health has no `api` is asked for
//! nothing but its health and its history.
//!
//! The words in this file are the bridge's own: its mode ids, its trigger strings, its job
//! states, the manager tags that start its flows and the one that keeps a title away from
//! it ([`KEEP_TAG`]). Nothing outside this file knows them.
//! Answers are read leniently: a field of an unexpected shape is no value, and a job without
//! an id or a start time is left out.

use crate::{Connection, Endpoint, SENDER, Status};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{Value, json};
use singularr_sdk::async_trait;
use singularr_sdk::error::ConnectorError;
use singularr_sdk::http::{Calls, Method, encode_component};
use singularr_sdk::kinds::{
    EngineError, FlowNeeds, JobsById, JobsPage, Processor, ProcessorEvent, ProcessorFile,
    ProcessorFlow, ProcessorReplaced, ProcessorRun, ProcessorStatus, ProcessorWorker, Refusal,
    Sent, StageOption, StageOptions, TriggerWords,
};
use singularr_sdk::manifest::Action;
use std::sync::Arc;
use std::sync::{PoisonError, RwLock};

/// The kind of engine the bridge is, in the engine list.
pub const KIND: &str = "bridge";
/// What it is in the pipeline: it hands files to a worker and has the results imported.
pub const ROLE: &str = "bridge";
/// Where a file is staged on demand: asked with GET, done with POST.
const STAGE_PATH: &str = "/stage";
/// Its jobs by id, and the jobs older than one.
const JOBS_PATH: &str = "/jobs";
/// The most ids asked for in one question. The route takes more, and the address of a
/// question has to stay well short of what the bridge's server reads of one (8 KB).
const IDS_MAX: usize = 100;
/// The manager tag with which the owner keeps a title away from the bridge. The bridge's own
/// rules and tags honor it; staging on demand has a path, not a title, and does not see it.
pub const KEEP_TAG: &str = "bridge-keep";
/// What Singularr can do to the bridge beyond reading it, when the owner allows it.
pub const ACTIONS: &[Action] = &[Action {
    id: "send",
    label: "Send a file to a flow",
}];

/// The calls beyond GET the adapter makes: no read, and the one act, staging a file.
pub fn calls() -> Calls {
    Calls::default().act("send", Method::Post, STAGE_PATH)
}
/// The most jobs the history route gives in one answer.
pub const HISTORY_MAX: u32 = 2000;
/// The mode of a job whose mode the ledger does not hold.
const UNRECORDED: &str = "unrecorded";

/// The flows as a person chooses them: label, what it changes, the manager tag that starts it,
/// and the modes the bridge runs it under (it picks the 1080p or the 4K queue itself). A flow
/// is named by the first of its modes.
const FLOWS: &[(&str, &str, &str, &[&str])] = &[
    (
        "Convert to HEVC",
        "Re-encodes the video to HEVC",
        "bridge-hevc",
        &["hevc"],
    ),
    (
        "Convert to AV1",
        "Re-encodes the video to AV1",
        "bridge-av1",
        &["av1"],
    ),
    (
        "Master encode",
        "Quality-preserving re-encode from the best source",
        "bridge-encode",
        &["encode", "uhd"],
    ),
    (
        "Rebuild audio",
        "Rebuilds the audio tracks",
        "bridge-audio",
        &["audio", "uhd-audio"],
    ),
    (
        "Downscale to 1080p",
        "1080p file from a 4K source",
        "bridge-downscale",
        &["downscale"],
    ),
    (
        "Shrink",
        "Re-encodes for a smaller file",
        "bridge-shrink",
        &["shrink"],
    ),
    (
        "Master encode, two languages",
        "Quality-preserving re-encode from the best source",
        "bridge-dual-encode",
        &["dual-encode"],
    ),
    (
        "Rebuild audio, two languages",
        "Rebuilds the audio tracks",
        "bridge-dual-audio",
        &["dual-audio"],
    ),
    (
        "Strip image subtitles",
        "Removes image subtitle tracks",
        "bridge-strip",
        &["strip"],
    ),
];

/// What a file must be for a flow to make sense: a downscale needs a 4K file, and a file is
/// not converted to the codec it already has (nor from AV1 back to HEVC).
fn needs(flow: &str) -> Option<FlowNeeds> {
    let not = |codecs: &[&str]| FlowNeeds {
        min_resolution: None,
        not_codec: codecs.iter().map(|c| c.to_string()).collect(),
    };
    match flow {
        "downscale" => Some(FlowNeeds {
            min_resolution: Some(2160),
            not_codec: Vec::new(),
        }),
        "hevc" => Some(not(&["HEVC", "AV1"])),
        "av1" => Some(not(&["AV1"])),
        _ => None,
    }
}

/// The bridge's flows, in the order a person chooses from.
pub fn flows() -> Vec<ProcessorFlow> {
    FLOWS
        .iter()
        .map(|(label, about, tag, modes)| ProcessorFlow {
            id: modes[0].to_string(),
            label: label.to_string(),
            about: Some(about.to_string()),
            tag: Some(tag.to_string()),
            modes: modes.iter().map(|m| m.to_string()).collect(),
            needs: needs(modes[0]),
        })
        .collect()
}

/// The label of a mode; the mode itself for one that is not a flow (`unrecorded`).
pub fn flow_label(mode: &str) -> String {
    FLOWS
        .iter()
        .find(|(_, _, _, modes)| modes.contains(&mode))
        .map(|(label, ..)| label.to_string())
        .unwrap_or_else(|| mode.to_string())
}

/// How the bridge names the trigger of a job that a send through its route opened:
/// `api:<requester>`. Singularr's sends name [`SENDER`] as their requester ([`sent_trigger`]).
/// This is the bridge's vocabulary, named here once: it stands until the SDK's run carries a
/// typed requester (B11).
pub const API_TRIGGER: &str = "api:";

/// The trigger of a job that one of Singularr's sends opened ([`API_TRIGGER`]).
pub fn sent_trigger() -> String {
    format!("{API_TRIGGER}{SENDER}")
}

/// What started a job, from the bridge's trigger text: its import rules, the drain of its
/// backlog, a tag on the title in the manager, or a person.
pub fn describe_trigger(raw: &str, earlier_senders: &[&str]) -> TriggerWords {
    let raw = raw.trim();
    let (kind, label) = match raw {
        "bridge_rules" => ("rule", "Import rule".to_string()),
        "backlog drain" => ("backlog", "Backlog".to_string()),
        "manual" => ("manual", "By hand".to_string()),
        _ => match raw.split_once(':').map(|(what, who)| (what, who.trim())) {
            // Staged on demand through the bridge's own route ([`API_TRIGGER`]). Singularr
            // stages under its name now or an earlier one. Another program stages under its own.
            Some(("api", who)) if who == SENDER || earlier_senders.contains(&who) => {
                ("api", "Singularr".to_string())
            }
            Some(("api", _)) => ("api", "API".to_string()),
            Some(("tag", tag)) if !tag.is_empty() => ("tag", format!("Tag {tag}")),
            _ => ("other", raw.to_string()),
        },
    };
    TriggerWords { kind, label }
}

fn text(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn int(v: &Value, key: &str) -> Option<i64> {
    match v.get(key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn flag(v: &Value, key: &str) -> Option<bool> {
    v.get(key)?.as_bool()
}

fn list<'v>(v: &'v Value, key: &str) -> &'v [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// A time as the bridge writes it: RFC 3339 (`2026-11-23T14:55:00Z`). One without a zone is
/// read as UTC.
fn time(v: &Value, key: &str) -> Option<DateTime<Utc>> {
    let s = v.get(key)?.as_str()?.trim();
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|t| t.and_utc())
        })
}

/// A file a job names: `{path, size}`.
fn file(v: Option<&Value>) -> Option<ProcessorFile> {
    let v = v?;
    Some(ProcessorFile {
        path: text(v, "path")?,
        size: int(v, "size").filter(|n| *n >= 0),
    })
}

/// What an event says beyond its name: the first of its note, reason, error or detail.
fn note(event: &Value) -> Option<String> {
    ["note", "reason", "error", "detail"]
        .into_iter()
        .find_map(|key| text(event, key))
}

fn event(e: &Value) -> Option<ProcessorEvent> {
    Some(ProcessorEvent {
        at: time(e, "ts")?,
        event: text(e, "event")?,
        actor: text(e, "actor"),
        note: note(e),
    })
}

/// A job's state in the product's words: a staged job waits for a worker, a job whose output
/// is staged is being verified, a promoted job is imported. The other states keep their names.
pub fn product_state(raw: &str) -> String {
    match raw {
        "staged" => "staged",
        "output_staged" => "verifying",
        "promoted" => "imported",
        other => other,
    }
    .to_string()
}

/// One job of the ledger as a run. `None` without an id or a start time.
pub fn run(job: &Value) -> Option<ProcessorRun> {
    let job_id = text(job, "id")?;
    let raw_state = text(job, "state").unwrap_or_default().to_ascii_lowercase();
    let raw_events = list(job, "events");
    let events: Vec<ProcessorEvent> = raw_events.iter().filter_map(event).collect();
    let updated = time(job, "updated");
    let created = time(job, "created")
        .or_else(|| events.first().map(|e| e.at))
        .or(updated)?;
    // The event that put the job in the state it is in: the last one that carries the state,
    // else the last one named after it.
    let named = |e: &&Value, key: &str| text(e, key).is_some_and(|s| s == raw_state);
    let closing = raw_events
        .iter()
        .rev()
        .find(|e| named(e, "state"))
        .or_else(|| raw_events.iter().rev().find(|e| named(e, "event")));
    let open = matches!(raw_state.as_str(), "staged" | "output_staged");
    let promoted = job.get("promoted");
    // Why a job ended without an import: the refusal, else the note of the event that closed
    // it. An import needs no reason.
    let detail = job
        .get("refusal")
        .and_then(|r| text(r, "detail"))
        .or_else(|| {
            if open || raw_state == "promoted" {
                None
            } else {
                closing.and_then(note)
            }
        });
    Some(ProcessorRun {
        job_id,
        flow: text(job, "mode").unwrap_or_else(|| UNRECORDED.to_string()),
        trigger: text(job, "trigger").unwrap_or_default(),
        state: product_state(&raw_state),
        created,
        updated,
        finished: if open {
            None
        } else {
            closing.and_then(|e| time(e, "ts")).or(updated)
        },
        queue_path: text(job, "queue_path"),
        source: file(job.get("source")),
        output: file(job.get("output"))
            .or_else(|| text(job, "staged_output").map(|path| ProcessorFile { path, size: None })),
        result: file(promoted),
        manager_file_id: promoted.and_then(|p| int(p, "arr_file_id")),
        replaced: promoted
            .map(|p| {
                list(p, "replaced")
                    .iter()
                    .filter_map(|r| {
                        Some(ProcessorReplaced {
                            path: text(r, "path")?,
                            size: int(r, "size").filter(|n| *n >= 0),
                            still_there: flag(r, "still_there"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        detail,
        events,
        raw: job.clone(),
    })
}

/// What `/health` says, as the bridge's status: whether its ledger is on, whether its tag
/// watcher and its strip worker run, and how it treats an output whose identity does not match.
pub fn status(health: &Value) -> ProcessorStatus {
    let part = |key: &str| health.get(key).unwrap_or(&Value::Null);
    let (history, watcher, strip) = (part("history"), part("tag_watcher"), part("strip_worker"));
    let ledger = flag(history, "ledger").unwrap_or(false);
    let tag_watcher = flag(watcher, "running").unwrap_or(false);
    let watcher_word = if tag_watcher {
        "running"
    } else if flag(watcher, "enabled").unwrap_or(false) {
        "stopped"
    } else {
        "off"
    };
    let mut facts = json!({
        "tagWatcher": tag_watcher,
        "stripWorker": flag(strip, "running").unwrap_or(false),
        "ledger": ledger,
        "identity": text(history, "identity"),
    });
    // What it offers beyond its history, when it says: staging on demand, jobs by id, and
    // whether staging wants a key.
    let api = part("api");
    if api.is_object() {
        let offered = offered(health);
        facts["api"] = json!({
            "stage": offered.stage,
            "jobs": offered.jobs,
            "auth": text(api, "auth"),
        });
    }
    ProcessorStatus {
        version: text(health, "version"),
        detail: format!(
            "Ledger {}, tag watcher {watcher_word}",
            if ledger { "on" } else { "off" }
        ),
        facts: Some(facts),
        nodes: None,
    }
}

/// What a bridge offers beyond its health and its history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Offered {
    /// It says what staging a file would do, and stages one on demand.
    pub stage: bool,
    /// It gives jobs by id, and the jobs older than one.
    pub jobs: bool,
}

/// What `/health` says the bridge offers: its `api`. A bridge that does not say offers
/// neither.
pub fn offered(health: &Value) -> Offered {
    let api = health.get("api").unwrap_or(&Value::Null);
    Offered {
        stage: flag(api, "stage").unwrap_or(false),
        jobs: flag(api, "jobs").unwrap_or(false),
    }
}

/// One flow of a `GET /stage` answer. `None` without the flow's name.
fn stage_option(v: &Value) -> Option<StageOption> {
    Some(StageOption {
        flow: text(v, "flow")?,
        mode: text(v, "mode"),
        would_stage: flag(v, "would_stage").unwrap_or(false),
        queue: text(v, "queue"),
        queue_path: text(v, "queue_path"),
        reason: text(v, "reason"),
        job: text(v, "job"),
    })
}

/// How a `POST /stage` ended, from its status and its body. `None` for a status that says
/// there is no such route with a body that is not the route's own: a bridge without it.
/// [`Sent::Unanswered`] for an answer that does not settle whether the bridge staged the file.
/// A 504 is one. A body that says staged under a status that says otherwise is one. A 5xx is one
/// unless the bridge's own body says `"staged": false`. An answer without the route's own body is
/// one unless the taxonomy reads its status as a no (a 4xx).
pub fn sent(status: u16, answer: &Value) -> Option<Sent> {
    let staged = flag(answer, "staged");
    let reason = text(answer, "reason");
    // The route's own body says whether it staged, or at least why it did not.
    let own = staged.is_some() || reason.is_some();
    if !own && matches!(status, 404 | 405) {
        return None;
    }
    if staged == Some(true) && matches!(status, 200..=299) {
        return Some(Sent::Staged {
            mode: text(answer, "mode"),
            job: text(answer, "job"),
            queue_path: text(answer, "queue_path"),
        });
    }
    // The bridge gave up waiting on its own staging, or what stands in front of it gave up
    // waiting on the bridge. A body that says staged under a status that says otherwise. A 5xx
    // without the bridge's own word that it did not stage. A status without the route's own body
    // that the taxonomy does not read as a no.
    let unclear = status == 504
        || staged == Some(true)
        || (status >= 500 && staged != Some(false))
        || (!own && !ConnectorError::from_status(status, "").act_settled_no());
    if unclear {
        return Some(Sent::Unanswered);
    }
    Some(Sent::Refused {
        why: match status {
            _ if !own => Refusal::Failed,
            404 => Refusal::NotFound,
            409 => Refusal::AlreadyStaged,
            400 | 422 => Refusal::Refused,
            401 | 403 => Refusal::Unauthorized,
            _ => Refusal::Failed,
        },
        reason,
        detail: text(answer, "detail").or_else(|| text(answer, "message")),
        job: text(answer, "job"),
    })
}

/// The jobs of an answer of the jobs route, newest first.
fn runs_of(jobs: &[Value]) -> Vec<ProcessorRun> {
    let mut runs: Vec<ProcessorRun> = jobs.iter().filter_map(run).collect();
    runs.sort_by(|a, b| {
        b.created
            .cmp(&a.created)
            .then_with(|| b.job_id.cmp(&a.job_id))
    });
    runs
}

pub struct Bridge {
    id: String,
    endpoint: Arc<dyn Endpoint>,
    earlier_senders: &'static [&'static str],
    /// What the bridge last said it offers. `None`: its health was not read yet.
    offered: RwLock<Option<Offered>>,
}

impl Bridge {
    pub fn new(connection: Connection<'_>) -> Self {
        Bridge {
            id: connection.id.to_owned(),
            endpoint: connection.endpoint,
            earlier_senders: connection.earlier_senders,
            offered: RwLock::new(None),
        }
    }

    /// What the bridge offers, as its health last said; its health is read first when it was
    /// never read.
    async fn offers(&self) -> Result<Offered, EngineError> {
        let known = *self.offered.read().unwrap_or_else(PoisonError::into_inner);
        match known {
            Some(offered) => Ok(offered),
            None => {
                self.status().await?;
                Ok(self
                    .offered
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .unwrap_or_default())
            }
        }
    }

    fn remember(&self, offered: Option<Offered>) {
        *self.offered.write().unwrap_or_else(PoisonError::into_inner) = offered;
    }

    /// The `jobs` list of an answer of the jobs route.
    async fn jobs(&self, query: &str) -> Result<(Vec<ProcessorRun>, Value), EngineError> {
        let answer = self.get("jobs", &format!("{JOBS_PATH}?{query}")).await?;
        let jobs = answer
            .get("jobs")
            .and_then(Value::as_array)
            .ok_or_else(|| self.unreadable("jobs", "the answer has no `jobs` list"))?;
        Ok((runs_of(jobs), answer))
    }

    fn unreadable(&self, what: &'static str, message: impl Into<String>) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: message.into(),
        }
    }

    async fn get(&self, what: &'static str, path: &str) -> Result<Value, EngineError> {
        let res = self.endpoint.get(path, Status::Success).await?;
        serde_json::from_slice(&res.body).map_err(|e| self.unreadable(what, e.to_string()))
    }
}

#[async_trait]
impl Processor for Bridge {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    fn role(&self) -> &'static str {
        ROLE
    }

    async fn status(&self) -> Result<ProcessorStatus, EngineError> {
        let health = self.get("health", "/health").await?;
        if !health.is_object() {
            return Err(self.unreadable("health", "the answer is not an object"));
        }
        self.remember(Some(offered(&health)));
        Ok(status(&health))
    }

    async fn runs(&self, limit: u32) -> Result<Vec<ProcessorRun>, EngineError> {
        let limit = limit.clamp(1, HISTORY_MAX);
        let answer = self
            .get("history", &format!("/history.json?limit={limit}"))
            .await?;
        // An answer without the list is not an empty ledger.
        let jobs = answer
            .get("jobs")
            .and_then(Value::as_array)
            .ok_or_else(|| self.unreadable("history", "the answer has no `jobs` list"))?;
        Ok(runs_of(jobs))
    }

    /// The bridge does no work itself: its worker does.
    async fn workers(&self) -> Result<Vec<ProcessorWorker>, EngineError> {
        Ok(Vec::new())
    }

    fn flows(&self) -> Vec<ProcessorFlow> {
        flows()
    }

    fn flow_label(&self, flow: &str) -> String {
        flow_label(flow)
    }

    fn trigger(&self, raw: &str) -> TriggerWords {
        describe_trigger(raw, self.earlier_senders)
    }

    fn protecting_tag(&self) -> Option<&'static str> {
        Some(KEEP_TAG)
    }

    /// What staging one file would do, flow by flow: a GET that changes nothing.
    async fn options(&self, path: &str) -> Result<Option<StageOptions>, EngineError> {
        if !self.offers().await?.stage {
            return Ok(None);
        }
        let query = format!("{STAGE_PATH}?path={}", encode_component(path));
        let res = self.endpoint.get(&query, Status::Or(&[404, 405])).await?;
        if matches!(res.status, 404 | 405) {
            // The route is gone since the bridge said it has it: it is asked again later.
            self.remember(None);
            return Ok(None);
        }
        let answer: Value = serde_json::from_slice(&res.body)
            .map_err(|e| self.unreadable("stage", e.to_string()))?;
        let flows = answer
            .get("flows")
            .and_then(Value::as_array)
            .ok_or_else(|| self.unreadable("stage", "the answer has no `flows` list"))?;
        Ok(Some(StageOptions {
            exists: flag(&answer, "exists").unwrap_or(false),
            flows: flows.iter().filter_map(stage_option).collect(),
        }))
    }

    /// Stage one file for one flow: the one call that changes something in the bridge. The
    /// key travels as a bearer when one is configured, and never otherwise.
    async fn send(&self, path: &str, flow: &str, requested_by: &str) -> Result<Sent, EngineError> {
        // What the bridge offers is read before the act. A read that fails sends nothing: the
        // act was not sent.
        let offered = match self.offers().await {
            Ok(offered) => offered,
            Err(e) => {
                return Err(EngineError::NotSent {
                    engine: self.id.clone(),
                    message: e.to_string(),
                });
            }
        };
        if !offered.stage {
            return Ok(Sent::NotOffered);
        }
        let body = json!({"path": path, "flow": flow, "requested_by": requested_by});
        let res = match self.endpoint.post(STAGE_PATH, &body, Status::Any).await {
            Ok(res) => res,
            // The bridge can wait minutes on its own staging lock, longer than a call waits
            // for its answer. An error that does not say the act surely did not take place is
            // no clear answer: a timeout, a connection that broke after the call went out, an
            // answer too large to read. The next pass finds the job if the bridge staged the
            // file. The call is not made again.
            Err(e) => {
                let e = EngineError::from(e);
                return if e.act_settled_no() {
                    Err(e)
                } else {
                    Ok(Sent::Unanswered)
                };
            }
        };
        let answer: Value = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        Ok(match sent(res.status, &answer) {
            Some(sent) => sent,
            None => {
                self.remember(None);
                Sent::NotOffered
            }
        })
    }

    async fn jobs_by_id(&self, ids: &[String]) -> Result<Option<JobsById>, EngineError> {
        if !self.offers().await?.jobs {
            return Ok(None);
        }
        let mut out = JobsById {
            jobs: Vec::new(),
            missing: Vec::new(),
        };
        // The route takes so many ids at once.
        for some in ids.chunks(IDS_MAX) {
            let asked: Vec<String> = some.iter().map(|id| encode_component(id)).collect();
            let (jobs, answer) = self.jobs(&format!("ids={}", asked.join(","))).await?;
            out.jobs.extend(jobs);
            out.missing.extend(
                list(&answer, "missing")
                    .iter()
                    .filter_map(|id| id.as_str().map(str::to_string)),
            );
        }
        Ok(Some(out))
    }

    async fn jobs_before(&self, before: &str, limit: u32) -> Result<Option<JobsPage>, EngineError> {
        if !self.offers().await?.jobs {
            return Ok(None);
        }
        let limit = limit.clamp(1, HISTORY_MAX);
        let query = format!("before={}&limit={limit}", encode_component(before));
        let (jobs, answer) = self.jobs(&query).await?;
        Ok(Some(JobsPage {
            jobs,
            next: text(&answer, "next"),
        }))
    }
}
