//! The worker's changes as acts of the outbox (platform design, sections 4.5 to 4.7): a node's
//! worker limit, pausing or resuming a node, cancelling what a worker is on, putting a file back
//! in the queue, scanning a library, switching its folder watching, the flow it runs. The routes
//! of `api::worker` make them. A worker of the `acts` queue sends each once. The worker's answer
//! confirms it (`ConfirmBy::AnswerOrRead`). One without a clear answer is read, act by act:
//!
//! - A limit: the node runs as many workers of the kind as asked. It is never sent again: a step
//!   sent twice is one step too many. Its steps go from the node's limit at the send.
//! - A pause: the node is paused or running as asked. It is sent again when it is not: setting
//!   it twice does no harm.
//! - A cancel: the worker is on another file or on none. It is never sent again: by then the
//!   worker may be on the next file.
//! - A requeue: nothing reads it. The owner settles it. It is never sent again: a file queued
//!   twice is processed twice.
//! - A scan: nothing shows a scan. It is sent again at the last read: a second scan of a folder
//!   finds nothing new.
//! - Folder watching and a flow: the library's watching and its flow are as asked. Each is sent
//!   again when it is not.
//!
//! Each holds an open key until it is confirmed or failed: a node's limit of one kind, the node,
//! the worker on its node, the file, the library. One change of each is open at a time: a second
//! ask of the same change is that act. What the worker took is one `processing_worker_changed`
//! event, as before the outbox.

pub use crate::acquire::acts::{NOT_OFFERED, UNREACHABLE};
use crate::core::journal::{JournalTx, event};
use crate::core::outbound::OutboundError;
use crate::core::outbox::{
    ACCESS, Act, CONFIRMED, ConfirmBy, Confirmation, Deliver, Delivered, FAILED, Held, Hold,
    NewAct, Outbox, Plan, REFUSED, Resend, UNAVAILABLE,
};
use crate::engines::service::EngineSet;
use crate::engines::{Acted, EngineError, Processor, WorkerAct, WorkerKind};
use crate::processing::sends::{NO_CLEAR_ANSWER, NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;

/// The kind of integration these acts are for.
pub const KIND: &str = "worker";
pub const LIMITS: &str = "limits";
pub const PAUSE: &str = "pause";
pub const CANCEL: &str = "cancel";
pub const REQUEUE: &str = "requeue";
pub const SCAN: &str = "scan";
pub const WATCH: &str = "watch";
pub const FLOW: &str = "flow";
/// The actions this delivery sends, as the worker's adapter declares them.
pub const ACTIONS: [&str; 7] = [LIMITS, PAUSE, CANCEL, REQUEUE, SCAN, WATCH, FLOW];
/// The role of a worker service.
const WORKER: &str = "worker";

/// An act the worker answered is confirmed. One without a clear answer is read after 5 s, then
/// 5 s on, twice as long each time: at 5, 10, 20, 40 and 80 s.
const READ_UNCLEAR: ConfirmBy = ConfirmBy::AnswerOrRead {
    first: Duration::from_secs(5),
    every: Duration::from_secs(5),
    window: Duration::from_secs(120),
};

/// How an act of this action is confirmed and whether it is sent again.
pub fn plan_of(action: &str) -> Plan {
    match action {
        // A step or a cancel sent twice is harm.
        LIMITS | CANCEL => Plan {
            confirm: READ_UNCLEAR,
            resend: Resend::Never,
            hold: Hold::UntilSettled,
        },
        // Nothing reads a requeue. It is never sent twice.
        REQUEUE => Plan {
            confirm: ConfirmBy::Answer,
            resend: Resend::Never,
            hold: Hold::UntilSettled,
        },
        // Setting a state twice does no harm. Nor does a second scan.
        _ => Plan {
            confirm: READ_UNCLEAR,
            resend: Resend::WhenAbsent,
            hold: Hold::UntilSettled,
        },
    }
}

/// What one change asks, as the route found it: its words for the journal and the call it makes.
#[derive(Debug, Clone)]
pub struct Change {
    pub action: &'static str,
    /// What holds while the change is on its way: `pause:tdarr:TNUn37R`.
    pub open_key: String,
    /// The change and its words: `node`, `node_name`, `kind`, `from`, `to`, `library`,
    /// `library_name`, `folder`, `path`, `file`, `worker`, `flow`, `flow_name`.
    pub request: Value,
}

impl Change {
    /// A node's limit of one kind of worker, to `to`.
    pub fn limits(
        service: &str,
        node: &str,
        node_name: &str,
        kind: WorkerKind,
        from: i64,
        to: i64,
    ) -> Change {
        Change {
            action: LIMITS,
            open_key: format!("limits:{service}:{node}:{}", kind.as_str()),
            request: json!({"node": node, "node_name": node_name, "kind": kind.as_str(),
                            "from": from, "to": to}),
        }
    }

    /// A node paused or resumed.
    pub fn pause(service: &str, node: &str, node_name: &str, paused: bool) -> Change {
        Change {
            action: PAUSE,
            open_key: format!("pause:{service}:{node}"),
            request: json!({"node": node, "node_name": node_name, "paused": paused}),
        }
    }

    /// What one worker of a node is on, cancelled. `file` is the path it is on now.
    pub fn cancel(
        service: &str,
        node: &str,
        node_name: Option<&str>,
        worker: &str,
        file: Option<&str>,
    ) -> Change {
        Change {
            action: CANCEL,
            open_key: format!("cancel:{service}:{node}:{worker}"),
            request: json!({"node": node, "node_name": node_name, "worker": worker,
                            "path": file, "file": file.map(super::model::file_name)}),
        }
    }

    /// A file put back in the transcode queue.
    pub fn requeue(
        service: &str,
        path: &str,
        library: &str,
        library_name: &str,
        run: Option<&str>,
    ) -> Change {
        Change {
            action: REQUEUE,
            open_key: format!("requeue:{service}:{path}"),
            request: json!({"path": path, "file": super::model::file_name(path), "library": library,
                            "library_name": library_name, "run": run}),
        }
    }

    /// A library's folder scanned for new files.
    pub fn scan(service: &str, library: &str, library_name: &str, folder: &str) -> Change {
        Change {
            action: SCAN,
            open_key: format!("scan:{service}:{library}"),
            request: json!({"library": library, "library_name": library_name, "folder": folder}),
        }
    }

    /// Folder watching of a library switched on or off.
    pub fn watch(
        service: &str,
        library: &str,
        library_name: &str,
        folder: &str,
        on: bool,
    ) -> Change {
        Change {
            action: WATCH,
            open_key: format!("watch:{service}:{library}"),
            request: json!({"library": library, "library_name": library_name, "folder": folder,
                            "on": on}),
        }
    }

    /// The flow a library runs. `from` is the one it runs now.
    pub fn flow(
        service: &str,
        library: &str,
        library_name: &str,
        flow: &str,
        flow_name: &str,
        from: Option<&str>,
        from_name: Option<&str>,
    ) -> Change {
        Change {
            action: FLOW,
            open_key: format!("flow:{service}:{library}"),
            request: json!({"library": library, "library_name": library_name, "flow": flow,
                            "flow_name": flow_name, "from": from, "from_name": from_name}),
        }
    }

    /// The act of this change, asked by `actor`. Its key comes from the caller.
    pub fn act(self, service: &str, service_name: &str, actor: &str) -> NewAct {
        let mut request = self.request;
        request["service_name"] = json!(service_name);
        NewAct {
            integration: service.to_string(),
            kind: KIND.to_string(),
            action: self.action.to_string(),
            key: String::new(),
            open_key: Some(self.open_key),
            request,
            subject: Some(("engine".to_string(), service.to_string())),
            actor: actor.to_string(),
            caused_by: None,
        }
    }
}

fn text<'a>(act: &'a Act, key: &str) -> Option<&'a str> {
    act.request.get(key).and_then(Value::as_str)
}

fn flag(act: &Act, key: &str) -> Option<bool> {
    act.request.get(key).and_then(Value::as_bool)
}

fn number(act: &Act, key: &str) -> Option<i64> {
    act.request.get(key).and_then(Value::as_i64)
}

/// What an act does, as a label: `Pause of Tdarr-Node-5090`, `Scan of TV - HUSH HEVC 1080p`.
pub fn label(act: &Act) -> String {
    let node = || {
        text(act, "node_name")
            .or_else(|| text(act, "node"))
            .unwrap_or("a node")
    };
    let library = || {
        text(act, "library_name")
            .or_else(|| text(act, "library"))
            .unwrap_or("a library")
    };
    match act.action.as_str() {
        LIMITS => format!("Worker limit on {}", node()),
        PAUSE if flag(act, "paused") == Some(false) => format!("Resume of {}", node()),
        PAUSE => format!("Pause of {}", node()),
        CANCEL => format!("Cancel on {}", node()),
        REQUEUE => format!(
            "Requeue in {}",
            text(act, "service_name").unwrap_or(act.integration.as_str())
        ),
        SCAN => format!("Scan of {}", library()),
        WATCH if flag(act, "on") == Some(false) => {
            format!("Folder watching off for {}", library())
        }
        WATCH => format!("Folder watching on for {}", library()),
        FLOW => format!("Flow of {}", library()),
        other => other.to_string(),
    }
}

/// The calls one act makes, from its request. A limit is one call a step: how many, the node's
/// limit as it is now says. `None` when its request names no call.
async fn calls_of(processor: &Arc<dyn Processor>, act: &Act) -> Result<Vec<WorkerAct>, Delivered> {
    let no = |error: &str, class: &str| Delivered::No {
        error: error.to_string(),
        class: class.to_string(),
        result: None,
    };
    let broken = || no("The act names no change", "error");
    let node = || text(act, "node").map(str::to_string);
    let library = || text(act, "library").map(str::to_string);
    let folder = || text(act, "folder").map(str::to_string);
    Ok(match act.action.as_str() {
        LIMITS => {
            let (Some(node), Some(kind), Some(to)) = (
                node(),
                text(act, "kind").and_then(WorkerKind::parse),
                number(act, "to"),
            ) else {
                return Err(broken());
            };
            // The limit as it is now: the steps go from there. Nothing is sent without it.
            let status = processor
                .status()
                .await
                .map_err(|e| no(&e.to_string(), UNREACHABLE))?;
            let Some(found) = status
                .nodes
                .unwrap_or_default()
                .into_iter()
                .find(|n| n.id == node)
            else {
                return Err(no("No such node", REFUSED));
            };
            let from = kind.of(&found.limits);
            let up = to > from;
            vec![WorkerAct::Limit { node, kind, up }; (to - from).unsigned_abs() as usize]
        }
        PAUSE => vec![WorkerAct::Pause {
            node: node().ok_or_else(broken)?,
            paused: flag(act, "paused").ok_or_else(broken)?,
        }],
        CANCEL => vec![WorkerAct::Cancel {
            node: node().ok_or_else(broken)?,
            worker: text(act, "worker").ok_or_else(broken)?.to_string(),
        }],
        REQUEUE => vec![WorkerAct::Requeue {
            path: text(act, "path").ok_or_else(broken)?.to_string(),
        }],
        SCAN => vec![WorkerAct::Scan {
            library: library().ok_or_else(broken)?,
            folder: folder().ok_or_else(broken)?,
        }],
        WATCH => vec![WorkerAct::Watch {
            library: library().ok_or_else(broken)?,
            folder: folder().ok_or_else(broken)?,
            on: flag(act, "on").ok_or_else(broken)?,
        }],
        FLOW => vec![WorkerAct::Flow {
            library: library().ok_or_else(broken)?,
            flow: text(act, "flow").ok_or_else(broken)?.to_string(),
        }],
        _ => return Err(broken()),
    })
}

/// The calls the worker took for an act: its answer's, else its request's.
pub fn steps_of(act: &Act) -> i64 {
    match act
        .result
        .as_ref()
        .and_then(|r| r.get("steps"))
        .and_then(Value::as_i64)
    {
        Some(steps) => steps,
        None if act.action == LIMITS => {
            (number(act, "to").unwrap_or(0) - number(act, "from").unwrap_or(0)).abs()
        }
        None => 1,
    }
}

/// The worker's changes: the delivery of its seven actions.
pub struct WorkerActs {
    engines: Arc<EngineSet>,
    /// The integrations' sync runs (`SINGULARR_SYNC_ENABLED`). Off, no change goes out.
    sync: bool,
}

impl WorkerActs {
    pub fn new(engines: Arc<EngineSet>, sync: bool) -> WorkerActs {
        WorkerActs { engines, sync }
    }

    fn worker(&self, act: &Act) -> Option<&Arc<dyn Processor>> {
        self.engines
            .processor(&act.integration)
            .filter(|p| p.role() == WORKER)
    }
}

/// This outbox with the worker's changes. `sync` says whether the integrations' sync runs.
pub fn with(outbox: Outbox, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    let delivery: Arc<dyn Deliver> = Arc::new(WorkerActs::new(engines.clone(), sync));
    ACTIONS.iter().fold(outbox, |outbox, action| {
        outbox.deliver(KIND, action, delivery.clone())
    })
}

#[async_trait]
impl Deliver for WorkerActs {
    fn plan(&self, act: &Act) -> Plan {
        plan_of(&act.action)
    }

    fn held(&self, act: &Act) -> Option<Held> {
        if !self.engines.access.allows(&act.integration, &act.action) {
            return Some(Held::new("Read-only", ACCESS));
        }
        (!self.sync).then(|| Held::new(SYNC_IS_OFF, NO_SYNC))
    }

    async fn send(&self, act: &Act) -> Delivered {
        let Some(processor) = self.worker(act) else {
            return Delivered::No {
                error: "Not configured".to_string(),
                class: UNAVAILABLE.to_string(),
                result: None,
            };
        };
        let calls = match calls_of(processor, act).await {
            Ok(calls) => calls,
            Err(no) => return no,
        };
        // The calls go one after the other, stopping at the first the worker does not take.
        let mut done = 0;
        let no = |error: &str, class: &str, done: i64| Delivered::No {
            error: error.to_string(),
            class: class.to_string(),
            result: (done > 0).then(|| json!({"steps": done})),
        };
        for call in &calls {
            match processor.act(call).await {
                Ok(Acted::Done) => done += 1,
                Ok(Acted::NotOffered) => return no("Not supported", NOT_OFFERED, done),
                Ok(Acted::Refused(words)) if words.trim().is_empty() => {
                    return no("Refused", REFUSED, done);
                }
                Ok(Acted::Refused(words)) => return no(words.trim(), REFUSED, done),
                // The way out refused it: the access was taken back while it was on its way.
                Err(EngineError::Outbound(OutboundError::NotAllowed { .. })) => {
                    return no("Read-only", ACCESS, done);
                }
                Err(e) if e.act_settled_no() => return no(&e.to_string(), UNREACHABLE, done),
                Err(_) => {
                    return Delivered::Unknown {
                        error: NO_CLEAR_ANSWER.to_string(),
                    };
                }
            }
        }
        Delivered::Answered(json!({"steps": done}))
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let Some(processor) = self.worker(act) else {
            return Err(format!("{} is not configured", act.integration));
        };
        let found = |done: bool, what: Value| {
            if done {
                Confirmation::Done(what)
            } else {
                Confirmation::Absent
            }
        };
        match act.action.as_str() {
            LIMITS | PAUSE => {
                let status = processor.status().await.map_err(|e| e.to_string())?;
                let node = text(act, "node").unwrap_or_default();
                let Some(n) = status
                    .nodes
                    .unwrap_or_default()
                    .into_iter()
                    .find(|n| n.id == node)
                else {
                    return Ok(Confirmation::Absent);
                };
                Ok(if act.action == LIMITS {
                    let kind = text(act, "kind").and_then(WorkerKind::parse);
                    let now = kind.map(|k| k.of(&n.limits));
                    found(now == number(act, "to"), json!({"limit": now}))
                } else {
                    found(
                        Some(n.paused) == flag(act, "paused"),
                        json!({"paused": n.paused}),
                    )
                })
            }
            CANCEL => {
                let busy = processor.workers().await.map_err(|e| e.to_string())?;
                let on = busy.iter().find(|w| {
                    w.id.as_deref() == text(act, "worker")
                        && w.node_id.as_deref() == text(act, "node")
                });
                // Still on the file it was on: the cancel did not take place.
                let still = on.is_some_and(|w| w.file.as_deref() == text(act, "path"));
                Ok(found(
                    !still,
                    json!({"file": on.and_then(|w| w.file.clone())}),
                ))
            }
            WATCH | FLOW => {
                processor.read_setup().await.map_err(|e| e.to_string())?;
                let library = text(act, "library").unwrap_or_default();
                let Some(l) = processor
                    .setup()
                    .and_then(|s| s.libraries.iter().find(|l| l.id == library).cloned())
                else {
                    return Ok(Confirmation::Absent);
                };
                Ok(if act.action == WATCH {
                    found(
                        Some(l.watching) == flag(act, "on"),
                        json!({"watching": l.watching}),
                    )
                } else {
                    found(
                        l.flow_id.as_deref() == text(act, "flow"),
                        json!({"flow": l.flow_id}),
                    )
                })
            }
            // Nothing shows a scan: one without a clear answer is sent again at the last read.
            _ => Ok(Confirmation::Absent),
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("service".to_string(), json!(act.integration));
        for key in ["service_name", "node_name", "library_name", "file"] {
            if let Some(v) = act.request.get(key).filter(|v| !v.is_null()) {
                out.insert(key.to_string(), v.clone());
            }
        }
        out.insert("label".to_string(), json!(label(act)));
        out
    }

    fn not_done(&self, act: &Act) -> String {
        match act.action.as_str() {
            CANCEL => "Still running",
            SCAN => "Not seen",
            _ => "Not changed",
        }
        .to_string()
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        // What the worker took is one event: a confirmed change. A limit the worker stopped is one
        // too: the steps it took before its no. A limit already where it was asked took nothing.
        let took = steps_of(act) > 0
            && match act.state.as_str() {
                CONFIRMED => true,
                FAILED => act
                    .result
                    .as_ref()
                    .is_some_and(|r| r.get("steps").is_some()),
                _ => false,
            };
        if !took {
            return Ok(());
        }
        let mut body = json!({"service": act.integration, "act": act.action,
                              "steps": steps_of(act), "act_id": act.id});
        if let (Some(into), Value::Object(about)) = (body.as_object_mut(), act.request.clone()) {
            for (key, value) in about {
                if key != "service_name" {
                    into.entry(key).or_insert(value);
                }
            }
        }
        tx.append_one(event(
            "processing_worker_changed",
            "engine",
            &act.integration,
            &act.actor,
            body,
        ))
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act_of(new: NewAct) -> Act {
        Act {
            id: 3,
            integration: new.integration,
            kind: new.kind,
            action: new.action,
            idempotency_key: new.key,
            open_key: new.open_key,
            request_hash: String::new(),
            request: new.request,
            subject_type: None,
            subject_id: None,
            state: "pending".to_string(),
            attempts: 0,
            result: None,
            error: None,
            error_class: None,
            actor: new.actor,
            caused_by: None,
            created_at: chrono::Utc::now(),
            sent_at: None,
            settled_at: None,
        }
    }

    #[test]
    fn each_change_says_what_it_does_and_how_it_is_sent_again() {
        let paused = act_of(
            Change::pause("tdarr", "TNUn37R", "Tdarr-Node-5090", true)
                .act("tdarr", "Tdarr", "user:o"),
        );
        assert_eq!(paused.open_key.as_deref(), Some("pause:tdarr:TNUn37R"));
        assert_eq!(label(&paused), "Pause of Tdarr-Node-5090");
        let limit = act_of(
            Change::limits(
                "tdarr",
                "TNUn37R",
                "Tdarr-Node-5090",
                WorkerKind::TranscodeGpu,
                4,
                6,
            )
            .act("tdarr", "Tdarr", "user:o"),
        );
        assert_eq!(
            limit.open_key.as_deref(),
            Some("limits:tdarr:TNUn37R:transcodeGpu")
        );
        assert_eq!(steps_of(&limit), 2);
        let resend = |action: &str| plan_of(action).resend;
        assert_eq!(
            ACTIONS.map(resend),
            [
                Resend::Never,
                Resend::WhenAbsent,
                Resend::Never,
                Resend::Never,
                Resend::WhenAbsent,
                Resend::WhenAbsent,
                Resend::WhenAbsent
            ]
        );
        assert_eq!(plan_of(REQUEUE).confirm, ConfirmBy::Answer);
        assert!(plan_of(PAUSE).confirm.by_answer() && plan_of(PAUSE).confirm.reads().is_some());
        let watch = act_of(
            Change::watch(
                "tdarr",
                "HushShowHEVC_1080",
                "TV - HUSH HEVC 1080p",
                "/media",
                false,
            )
            .act("tdarr", "Tdarr", "user:o"),
        );
        assert_eq!(
            label(&watch),
            "Folder watching off for TV - HUSH HEVC 1080p"
        );
    }
}
