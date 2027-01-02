//! The processing controller's acts on Tdarr (`.agent/topics/processing-controller.md`, sections 7, 8 and
//! 13), as acts of the outbox: Singularr's flows and libraries written whole or removed, a run's
//! file handed to a library at once, a file's record removed. Each is an action of the worker's
//! adapter (`engines::tdarr`), goes out only while its own action's access is `act` (a new action
//! is read until the owner allows it) and only with the sync on.
//!
//! Every id is Singularr's (`singularr-`): an act of another id fails before anything goes out,
//! and the way out refuses its call too. A library is removed only while no open run lies in its
//! folder (as Tdarr holds it, and as it was written), a flow only once no library runs it and no
//! open run lies in a folder its libraries were written with.
//!
//! What each is confirmed by is a read, never the answer alone: a write by Tdarr holding what was
//! written (Tdarr's own fields aside), a removal by Tdarr holding nothing of the id, a file handed
//! over by its record in the library, a record removed by its absence. A write or a removal a read
//! finds not done at its last read is sent again (writing a document twice, or removing it, does
//! no harm), three sends at most. A file handed over is never sent again: a file queued twice is
//! processed twice.
//!
//! An act of an apply names it (`apply`). Its row hears of each act's end in the transaction that
//! makes it: confirmed, the apply is applied once every act is; failed or cancelled, the apply has
//! failed. Either is one event of the flow. An apply's libraries and removals are enqueued in the
//! transaction that confirms its flow, so none is written for a flow Tdarr did not keep, and the
//! acts of an apply that failed send nothing more.
//!
//! An update that leaves a document otherwise than written (a list Tdarr merges item by item, say)
//! is followed by a replace: the document removed and inserted whole, while no run is open in the
//! folders it serves. A file is handed over, or its record removed, only when it lies both in the
//! library's folder as Tdarr holds it and in the folder that was written; a file Tdarr already
//! holds a record of is not handed over again.

use super::controller::{self, Documents};
use super::store;
use super::worker_acts::{NOT_OFFERED, UNREACHABLE};
use crate::core::journal::{Journal, JournalTx, event};
use crate::core::outbound::OutboundError;
use crate::core::outbox::{
    self, ACCESS, Act, CANCELLED, CONFIRMED, ConfirmBy, Confirmation, Deliver, Delivered,
    EnqueueError, Enqueued, FAILED, Held, Hold, NewAct, Outbox, Plan, REFUSED, Resend, UNAVAILABLE,
};
use crate::engines::service::EngineSet;
use crate::engines::{
    Acted, DocumentAnswer, DocumentKind, EngineError, FileAnswer, Processor, WorkerAct,
};
use crate::processing::sends::{NO_CLEAR_ANSWER, NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use singularr_core::flow::compare;
use singularr_core::flow::compile::{ID_PREFIX, flow_variant};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// The kind of integration these acts are for.
pub const KIND: &str = "worker";
pub const FLOW_WRITE: &str = "flow-write";
pub const LIBRARY_WRITE: &str = "library-write";
pub const FLOW_REMOVE: &str = "flow-remove";
pub const LIBRARY_REMOVE: &str = "library-remove";
pub const ENQUEUE: &str = "enqueue";
pub const RECORD_REMOVE: &str = "record-remove";
/// The actions this delivery sends, as the worker's adapter declares them.
pub const ACTIONS: [&str; 6] = [
    FLOW_WRITE,
    LIBRARY_WRITE,
    FLOW_REMOVE,
    LIBRARY_REMOVE,
    ENQUEUE,
    RECORD_REMOVE,
];
/// The role of a worker service.
const WORKER: &str = "worker";

/// The class of an act whose id is not Singularr's: nothing went out.
pub const NOT_OWNED: &str = "not_owned";
/// The class of a file that does not lie in the folder of the library it is named with.
pub const OUTSIDE: &str = "outside";
/// The class of a library's removal while a run lies open in its folder.
pub const OPEN_RUN: &str = "open_run";
/// The class of a flow's removal while a library runs it.
pub const IN_USE: &str = "in_use";
/// The class of an act whose library Tdarr does not hold.
pub const NO_LIBRARY: &str = "no_library";
/// The selected flow could not be confirmed before sending. No file left the queue.
pub(super) const FLOW_HELD: &str = "flow_held";
/// The class of an act of an apply one of whose acts failed before it: it sends nothing.
pub const STOPPED: &str = "stopped";
/// The class of a file handed to a library while Tdarr holds a record of it already.
pub const RECORDED: &str = "recorded";
/// Why an apply fails whose library another change holds.
const BUSY: &str = "Busy";

/// The journal's kinds of an apply's end.
pub const APPLIED: &str = "processing_flow_applied";
pub const APPLY_FAILED: &str = "processing_flow_apply_failed";

/// A write or a removal is read after 1 s, then 2 s on, twice as long each time: at 1, 3, 7,
/// 15 and 31 s after its send.
const READ_DOCUMENT: ConfirmBy = ConfirmBy::Read {
    first: Duration::from_secs(1),
    every: Duration::from_secs(2),
    window: Duration::from_secs(60),
};
/// A file handed to a library shows in its records within seconds: read at 2, 4, 8, 16 and 32 s.
const READ_RECORD: ConfirmBy = ConfirmBy::Read {
    first: Duration::from_secs(2),
    every: Duration::from_secs(2),
    window: Duration::from_secs(60),
};

/// How an act of this action is confirmed and whether it is sent again.
pub fn plan_of(action: &str) -> Plan {
    match action {
        // A file queued twice is processed twice.
        ENQUEUE => Plan {
            confirm: READ_RECORD,
            resend: Resend::Never,
            hold: Hold::UntilSettled,
        },
        RECORD_REMOVE => Plan {
            confirm: READ_RECORD,
            resend: Resend::WhenAbsent,
            hold: Hold::UntilSettled,
        },
        // Writing a document twice, or removing it twice, does no harm.
        _ => Plan {
            confirm: READ_DOCUMENT,
            resend: Resend::WhenAbsent,
            hold: Hold::UntilSettled,
        },
    }
}

/// Singularr's id: it begins `singularr-` and holds more.
pub fn owned(id: &str) -> bool {
    id.len() > ID_PREFIX.len() && id.starts_with(ID_PREFIX)
}

/// A path lies in a folder: below it, whole segments, with no `.` or `..` segment on the way.
pub fn lies_in(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    !folder.is_empty()
        && path
            .strip_prefix(folder)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|rest| {
                !rest.is_empty()
                    && rest
                        .split('/')
                        .all(|s| !s.is_empty() && s != "." && s != "..")
            })
}

/// The open key of a change of one of Singularr's documents in a Tdarr: one change of it at a
/// time, a write or a removal. It names the collection: a flow and a library can share an id.
pub fn document_key(service: &str, kind: DocumentKind, id: &str) -> String {
    format!("document:{service}:{}:{id}", kind.as_str())
}

/// The acts of the controller, each from what its caller knows.
pub mod new {
    use super::*;

    fn act(
        service: &str,
        action: &str,
        key: String,
        open: String,
        request: Value,
        actor: &str,
    ) -> NewAct {
        NewAct {
            integration: service.to_string(),
            kind: KIND.to_string(),
            action: action.to_string(),
            key,
            ask: None,
            open_key: Some(open),
            request,
            subject: Some(("engine".to_string(), service.to_string())),
            actor: actor.to_string(),
            caused_by: None,
        }
    }

    /// A key of its own, for an act asked alone.
    fn once(what: &str, service: &str, id: &str) -> String {
        format!("{what}:{service}:{id}:{}", uuid::Uuid::new_v4())
    }

    /// A flow written whole, for the apply `apply` of the flow `key`.
    pub fn flow_write(
        service: &str,
        apply: i64,
        key: &str,
        document: &Value,
        actor: &str,
    ) -> NewAct {
        let id = document["_id"].as_str().unwrap_or_default().to_string();
        act(
            service,
            FLOW_WRITE,
            format!("apply:{apply}:flow:{id}"),
            document_key(service, DocumentKind::Flow, &id),
            json!({"id": id, "key": key, "apply": apply, "name": document["name"], "document": document}),
            actor,
        )
    }

    /// A library written whole, for the apply `apply` of the flow `key` when one asks for it, of
    /// the queue root `root`.
    pub fn library_write(
        service: &str,
        apply: Option<i64>,
        key: &str,
        root: &str,
        document: &Value,
        actor: &str,
    ) -> NewAct {
        let id = document["_id"].as_str().unwrap_or_default().to_string();
        let named = match apply {
            Some(a) => format!("apply:{a}:library:{id}"),
            None => once("library-write", service, &id),
        };
        act(
            service,
            LIBRARY_WRITE,
            named,
            document_key(service, DocumentKind::Library, &id),
            json!({"id": id, "key": key, "root": root, "apply": apply, "name": document["name"],
                   "document": document}),
            actor,
        )
    }

    /// A library removed, for the apply `apply` of the flow `key` when one asks for it. Each ask
    /// is an act of its own; the open key keeps two changes of one library from going at once.
    pub fn library_remove(
        service: &str,
        apply: Option<i64>,
        key: &str,
        id: &str,
        actor: &str,
    ) -> NewAct {
        let named = match apply {
            Some(a) => format!("apply:{a}:library:{id}:remove"),
            None => once("remove", service, id),
        };
        act(
            service,
            LIBRARY_REMOVE,
            named,
            document_key(service, DocumentKind::Library, id),
            json!({"id": id, "key": key, "apply": apply}),
            actor,
        )
    }

    /// A flow removed.
    pub fn flow_remove(
        service: &str,
        apply: Option<i64>,
        key: &str,
        id: &str,
        actor: &str,
    ) -> NewAct {
        let named = match apply {
            Some(a) => format!("apply:{a}:flow:{id}:remove"),
            None => once("remove", service, id),
        };
        act(
            service,
            FLOW_REMOVE,
            named,
            document_key(service, DocumentKind::Flow, id),
            json!({"id": id, "key": key, "apply": apply}),
            actor,
        )
    }

    /// A run's file handed to one of Singularr's libraries. `run` names the run when one asks.
    /// Each ask is an act of its own; the open key keeps two of one file from going at once.
    pub fn enqueue(
        service: &str,
        library: &str,
        path: &str,
        run: Option<&str>,
        actor: &str,
    ) -> NewAct {
        act(
            service,
            ENQUEUE,
            once(
                "enqueue",
                service,
                &format!("{library}:{path}:{}", run.unwrap_or("")),
            ),
            format!("record:{service}:{path}"),
            json!({"library": library, "path": path, "file": crate::processing::model::file_name(path), "run": run}),
            actor,
        )
    }

    /// The record of a file of one of Singularr's libraries removed.
    pub fn record_remove(
        service: &str,
        library: &str,
        path: &str,
        run: Option<&str>,
        actor: &str,
    ) -> NewAct {
        act(
            service,
            RECORD_REMOVE,
            once(
                "record-remove",
                service,
                &format!("{library}:{path}:{}", run.unwrap_or("")),
            ),
            format!("record:{service}:{path}"),
            json!({"library": library, "path": path, "file": crate::processing::model::file_name(path), "run": run}),
            actor,
        )
    }
}

fn text<'a>(act: &'a Act, key: &str) -> Option<&'a str> {
    act.request.get(key).and_then(Value::as_str)
}

/// A flow's name, from the Tdarr flow written for it: `Convert to HEVC (Singularr)` is Convert to
/// HEVC.
pub fn flow_name(document: &Value) -> Option<String> {
    let name = document["name"].as_str()?;
    Some(
        name.strip_suffix(" (Singularr)")
            .unwrap_or(name)
            .to_string(),
    )
}

/// The apply an act belongs to.
fn apply_of(act: &Act) -> Option<i64> {
    act.request.get("apply").and_then(Value::as_i64)
}

/// What an act does, as a label: `Write of singularr-convert-hevc`.
pub fn label(act: &Act) -> String {
    label_of(&act.action, &act.request)
}

/// What an act of this action and request does, as a label.
pub fn label_of(action: &str, request: &Value) -> String {
    let text = |key: &str| request.get(key).and_then(Value::as_str);
    let id = || text("id").unwrap_or("a document");
    let file = || text("file").unwrap_or("a file");
    match action {
        FLOW_WRITE | LIBRARY_WRITE => format!("Write of {}", id()),
        FLOW_REMOVE | LIBRARY_REMOVE => format!("Removal of {}", id()),
        ENQUEUE => format!("Queue of {}", file()),
        RECORD_REMOVE => format!("Record removal of {}", file()),
        other => other.to_string(),
    }
}

/// The processing controller's acts: the delivery of its six actions.
pub struct ControllerActs {
    pool: PgPool,
    journal: Journal,
    engines: Arc<EngineSet>,
    /// The integrations' sync runs (`SINGULARR_SYNC_ENABLED`). Off, no act goes out.
    sync: bool,
}

/// This outbox with the controller's acts. `sync` says whether the integrations' sync runs.
pub fn with(
    outbox: Outbox,
    pool: &PgPool,
    journal: &Journal,
    engines: &Arc<EngineSet>,
    sync: bool,
) -> Outbox {
    let delivery: Arc<dyn Deliver> = Arc::new(ControllerActs {
        pool: pool.clone(),
        journal: journal.clone(),
        engines: engines.clone(),
        sync,
    });
    ACTIONS.iter().fold(outbox, |outbox, action| {
        outbox.deliver(KIND, action, delivery.clone())
    })
}

/// The places a document Tdarr holds differs from the one written, by its kind.
fn differences(kind: DocumentKind, written: &Value, live: &Value) -> Vec<compare::Difference> {
    match kind {
        DocumentKind::Flow => compare::flow_differences(written, live),
        DocumentKind::Library => compare::library_differences(written, live),
    }
}

/// A document's folder, without its last `/`. `None` for one without a folder.
fn folder_in(document: &Value) -> Option<String> {
    document["folder"]
        .as_str()
        .map(|f| f.trim_end_matches('/').to_string())
        .filter(|f| !f.is_empty())
}

fn no(error: &str, class: &str) -> Delivered {
    Delivered::No {
        error: error.to_string(),
        class: class.to_string(),
        result: None,
    }
}

/// A read that failed before anything went out: nothing was sent.
fn unread(e: &EngineError) -> Delivered {
    no(&e.to_string(), UNREACHABLE)
}

impl ControllerActs {
    fn worker(&self, act: &Act) -> Option<&Arc<dyn Processor>> {
        self.engines
            .processor(&act.integration)
            .filter(|p| p.role() == WORKER)
    }

    /// The folders of one of Singularr's libraries: as Tdarr holds it now, and as it was last
    /// written (`None` when no apply wrote it). `Err`: the act ends here, nothing went out.
    async fn folders_of(
        &self,
        processor: &Arc<dyn Processor>,
        library: &str,
        enqueue: bool,
        expected_verify: &[String],
        expected_flow: Option<&Value>,
    ) -> Result<(Option<String>, Option<String>), Delivered> {
        if !owned(library) {
            return Err(no("Not Singularr's library", NOT_OWNED));
        }
        let now = match processor.document(DocumentKind::Library, library).await {
            Ok(DocumentAnswer::Known(d)) => {
                if enqueue {
                    let flow_id = d["flowId"]
                        .as_str()
                        .filter(|id| owned(id))
                        .ok_or_else(|| no("Not Singularr's flow", NOT_OWNED))?;
                    if expected_flow.is_some_and(|f| f["_id"] != flow_id) {
                        return Err(no(controller::CHANGED, FLOW_HELD));
                    }
                    match processor.document(DocumentKind::Flow, flow_id).await {
                        Ok(DocumentAnswer::Known(flow))
                            if expected_flow.is_some_and(|f| {
                                !compare::same(&compare::flow_differences(f, &flow))
                            }) =>
                        {
                            return Err(no(controller::CHANGED, FLOW_HELD));
                        }
                        Ok(DocumentAnswer::Absent) if expected_flow.is_some() => {
                            return Err(no(controller::CHANGED, FLOW_HELD));
                        }
                        Ok(DocumentAnswer::NotOffered) | Err(_) if expected_flow.is_some() => {
                            return Err(no(controller::UNCHECKED, FLOW_HELD));
                        }
                        Ok(DocumentAnswer::Known(flow))
                            if guarded_graph(&flow, expected_verify) => {}
                        Err(e) => return Err(unread(&e)),
                        _ => {
                            return Err(no(
                                "Reapply the flow before sending work to its processing node.",
                                OUTSIDE,
                            ));
                        }
                    }
                }
                Some(folder_in(&d))
            }
            Ok(DocumentAnswer::Absent) => None,
            Ok(DocumentAnswer::NotOffered) => return Err(no("Not supported", NOT_OFFERED)),
            Err(e) => return Err(unread(&e)),
        };
        let Some(now) = now else {
            return Err(no("No such library", NO_LIBRARY));
        };
        let written = store::written_library(&self.pool, processor.id(), library)
            .await
            .map_err(|e| no(&e.to_string(), "error"))?
            .as_ref()
            .and_then(folder_in);
        Ok((now, written))
    }

    /// The folders of a flow's libraries as the last apply of it that went through wrote them.
    async fn written_folders_of_flow(
        &self,
        service: &str,
        flow: &str,
    ) -> Result<Vec<String>, Delivered> {
        let Some(key) = flow.strip_prefix(ID_PREFIX) else {
            return Ok(Vec::new());
        };
        // The apply is stored under the parent key. A legacy literal key
        // can look like a variant, so check both sets of folders in that case.
        let parent = key
            .rsplit_once('-')
            .map(|(k, _)| k)
            .filter(|k| matches!(flow_variant(k, flow), Some(Some(_))));
        let mut folders = Vec::new();
        for candidate in std::iter::once(key).chain(parent) {
            let last = store::worker_apply(&self.pool, candidate, service)
                .await
                .map_err(|e| no(&e.to_string(), "error"))?;
            if let Some(a) = last {
                folders.extend(
                    Documents::of_apply(&a)
                        .libraries
                        .iter()
                        .filter_map(|(_, d)| folder_in(d)),
                );
            }
        }
        Ok(folders)
    }

    /// A direct run keeps the flow on its worker even after a folder move.
    /// Folder checks also protect other workers sharing a queue.
    async fn in_use(
        &self,
        folders: &[String],
        flow: Option<(&str, &str)>,
    ) -> Result<bool, Delivered> {
        if folders.is_empty() && flow.is_none() {
            return Ok(false);
        }
        let open = store::open(&self.pool)
            .await
            .map_err(|e| no(&e.to_string(), "error"))?;
        Ok(open.iter().any(|r| {
            flow.is_some_and(|(service, id)| {
                r.integration == service
                    && (r.flow == id
                        || r.flow_key
                            .as_deref()
                            .is_some_and(|key| flow_variant(key, id).is_some()))
            }) || r
                .queue_path
                .as_deref()
                .is_some_and(|p| folders.iter().any(|f| lies_in(p, f)))
        }))
    }

    /// One call to the worker, its answer as an act's: `Err` with how the act ends.
    async fn call(
        &self,
        processor: &Arc<dyn Processor>,
        call: &WorkerAct,
    ) -> Result<(), Delivered> {
        match processor.act(call).await {
            Ok(Acted::Done) => Ok(()),
            Ok(Acted::NotOffered) => Err(no("Not supported", NOT_OFFERED)),
            Ok(Acted::Refused(words)) if words.trim().is_empty() => Err(no("Refused", REFUSED)),
            Ok(Acted::Refused(words)) => Err(no(words.trim(), REFUSED)),
            // The way out refused it: the access was taken back while it was on its way.
            Err(EngineError::Outbound(OutboundError::NotAllowed { .. })) => {
                Err(no("Read-only", ACCESS))
            }
            Err(e) if e.act_settled_no() => Err(no(&e.to_string(), UNREACHABLE)),
            Err(_) => Err(Delivered::Unknown {
                error: NO_CLEAR_ANSWER.to_string(),
                result: None,
            }),
        }
    }

    /// Whether a document may be replaced (removed, then inserted): no run is open in a folder it
    /// serves. A flow serves the folders of the libraries that run it, as Tdarr holds them and as
    /// they were last written; a library its own two folders.
    async fn replaceable(
        &self,
        processor: &Arc<dyn Processor>,
        kind: DocumentKind,
        id: &str,
        document: &Value,
    ) -> Result<(), Delivered> {
        let mut folders: Vec<String> = Vec::new();
        match kind {
            DocumentKind::Library => {
                folders.extend(folder_in(document));
                if let Ok(DocumentAnswer::Known(d)) = processor.document(kind, id).await {
                    folders.extend(folder_in(&d));
                }
            }
            DocumentKind::Flow => {
                processor.read_setup().await.map_err(|e| unread(&e))?;
                if let Some(setup) = processor.setup() {
                    folders.extend(
                        setup
                            .documents
                            .libraries
                            .iter()
                            .filter(|l| l["flowId"].as_str() == Some(id))
                            .filter_map(folder_in),
                    );
                }
                folders.extend(self.written_folders_of_flow(processor.id(), id).await?);
            }
        }
        let flow = matches!(kind, DocumentKind::Flow).then_some((processor.id(), id));
        if self.in_use(&folders, flow).await? {
            return Err(no(
                "A run is open: the document is not replaced while Tdarr works on it",
                OPEN_RUN,
            ));
        }
        Ok(())
    }

    /// An apply's flow confirmed (`flow`, the act): once every variant's flow is, its libraries
    /// and removals are enqueued, in the transaction that confirms the last, and named among its
    /// acts. A library another change holds fails the apply. The apply's row is locked here, so
    /// two flows confirmed at once see each other.
    async fn rest_of_apply(
        &self,
        tx: &mut JournalTx,
        apply: i64,
        flow: i64,
    ) -> Result<(), sqlx::Error> {
        let Some(row) = store::apply_for_update(tx.conn(), apply).await? else {
            return Ok(());
        };
        if row.state != "pending" {
            return Ok(());
        }
        let written = Documents::of_apply(&row);
        let flows = 1 + written.more.len();
        if row
            .acts
            .iter()
            .take(flows)
            .any(|a| *a != flow && !row.confirmed.contains(a))
        {
            return Ok(());
        }
        let sender = with(
            Outbox::new(self.pool.clone(), self.journal.clone()),
            &self.pool,
            &self.journal,
            &self.engines,
            self.sync,
        );
        let mut asked: Vec<NewAct> = written
            .libraries
            .iter()
            .map(|(root, d)| {
                new::library_write(
                    &row.integration,
                    Some(apply),
                    &row.key,
                    root,
                    d,
                    &row.applied_by,
                )
            })
            .collect();
        for library in &row.removed {
            asked.push(new::library_remove(
                &row.integration,
                Some(apply),
                &row.key,
                library,
                &row.applied_by,
            ));
        }
        // Another change of one of them on its way: the apply fails, and none of them goes.
        for a in &asked {
            let Some(open) = a.open_key.as_deref() else {
                continue;
            };
            if let Some(holder) = outbox::store::open_by_key(tx.conn(), open).await?
                && !row.acts.contains(&holder.id)
            {
                return self.busy(tx, apply, &label_of(&a.action, &a.request)).await;
            }
        }
        let mut ids = Vec::with_capacity(asked.len());
        for a in asked {
            let what = label_of(&a.action, &a.request);
            match sender.enqueue(tx, a).await {
                Ok(Enqueued::New(act)) => ids.push(act.id),
                // This apply's own act, enqueued before.
                Ok(Enqueued::Same(act)) => {
                    if !row.acts.contains(&act.id) && !ids.contains(&act.id) {
                        ids.push(act.id);
                    }
                }
                Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => {
                    return self.busy(tx, apply, &what).await;
                }
                Err(EnqueueError::Db(e)) => return Err(e),
            }
        }
        store::add_apply_acts(tx.conn(), apply, &ids).await
    }

    /// An apply another change of one of its libraries holds back: failed, one event of the flow.
    async fn busy(&self, tx: &mut JournalTx, apply: i64, what: &str) -> Result<(), sqlx::Error> {
        let failure = json!({"label": what, "reason": BUSY});
        if let Some(failed) = store::fail_apply(tx.conn(), apply, &failure).await? {
            tx.append_one(event(
                APPLY_FAILED,
                "flow",
                &failed.key,
                &failed.applied_by,
                json!({"key": failed.key, "name": flow_name(&failed.flow),
                       "version": failed.version, "kind": failed.kind,
                       "apply": failed.id, "service": failed.integration,
                       "label": what, "reason": BUSY}),
            ))
            .await?;
        }
        Ok(())
    }

    /// The call an act makes, once what it may touch is checked. `Err`: the act ends here and
    /// nothing went out.
    async fn call_of(
        &self,
        processor: &Arc<dyn Processor>,
        act: &Act,
    ) -> Result<Option<WorkerAct>, Delivered> {
        let broken = || no("The act names no change", "error");
        // Recheck older queued acts too, including turning off a library.
        if matches!(
            act.action.as_str(),
            FLOW_WRITE | LIBRARY_WRITE | FLOW_REMOVE | LIBRARY_REMOVE
        ) {
            let key = text(act, "key").ok_or_else(broken)?;
            let mut conn = self
                .pool
                .acquire()
                .await
                .map_err(|e| no(&e.to_string(), "error"))?;
            if act.request["retiring"] == true
                && !store::still_removed(&mut conn, key)
                    .await
                    .map_err(|e| no(&e.to_string(), "error"))?
            {
                return Err(no("The flow is active again", IN_USE));
            }
            if store::overlapping_flow(&mut conn, key, processor.id())
                .await
                .map_err(|e| no(&e.to_string(), "error"))?
            {
                return Err(no("An older flow shares this worker ID", IN_USE));
            }
        }
        match act.action.as_str() {
            FLOW_WRITE | LIBRARY_WRITE => {
                let id = text(act, "id").ok_or_else(broken)?.to_string();
                let document = act.request.get("document").cloned().ok_or_else(broken)?;
                if !owned(&id) || document["_id"].as_str() != Some(id.as_str()) {
                    return Err(no("Not Singularr's document", NOT_OWNED));
                }
                if act.action == LIBRARY_WRITE && !document["flowId"].as_str().is_some_and(owned) {
                    return Err(no("Not Singularr's flow", NOT_OWNED));
                }
                let kind = if act.action == FLOW_WRITE {
                    DocumentKind::Flow
                } else {
                    DocumentKind::Library
                };
                // Inserted when Tdarr holds none of the id, else updated.
                let insert = match processor.document(kind, &id).await {
                    Ok(DocumentAnswer::Absent) => true,
                    Ok(DocumentAnswer::Known(_)) => false,
                    Ok(DocumentAnswer::NotOffered) => {
                        return Err(no("Not supported", NOT_OFFERED));
                    }
                    Err(e) => return Err(unread(&e)),
                };
                Ok(Some(if kind == DocumentKind::Flow {
                    WorkerAct::FlowWrite {
                        id,
                        document,
                        insert,
                    }
                } else {
                    WorkerAct::LibraryWrite {
                        id,
                        document,
                        insert,
                    }
                }))
            }
            LIBRARY_REMOVE => {
                let id = text(act, "id").ok_or_else(broken)?.to_string();
                if !owned(&id) {
                    return Err(no("Not Singularr's library", NOT_OWNED));
                }
                let library = match processor.document(DocumentKind::Library, &id).await {
                    Ok(DocumentAnswer::Known(d)) => d,
                    // Nothing to remove: Tdarr holds no such library.
                    Ok(DocumentAnswer::Absent) => return Ok(None),
                    Ok(DocumentAnswer::NotOffered) => {
                        return Err(no("Not supported", NOT_OFFERED));
                    }
                    Err(e) => return Err(unread(&e)),
                };
                // The runs open in its folder as Tdarr holds it and in the one that was written.
                let mut folders: Vec<String> = folder_in(&library).into_iter().collect();
                let written = store::written_library(&self.pool, processor.id(), &id)
                    .await
                    .map_err(|e| no(&e.to_string(), "error"))?;
                folders.extend(written.as_ref().and_then(folder_in));
                if self.in_use(&folders, None).await? {
                    return Err(no("A run is open in the library's folder", OPEN_RUN));
                }
                Ok(Some(WorkerAct::LibraryRemove { id }))
            }
            FLOW_REMOVE => {
                let id = text(act, "id").ok_or_else(broken)?.to_string();
                if !owned(&id) {
                    return Err(no("Not Singularr's flow", NOT_OWNED));
                }
                // No library runs a flow that is gone: every library Tdarr holds, read now.
                processor.read_setup().await.map_err(|e| unread(&e))?;
                let runs_it = processor.setup().is_some_and(|s| {
                    s.documents
                        .libraries
                        .iter()
                        .any(|l| l["flowId"].as_str() == Some(id.as_str()))
                });
                if runs_it {
                    return Err(no("A library runs the flow", IN_USE));
                }
                // Nor while a run is open in a folder its libraries were written with.
                let folders = self.written_folders_of_flow(processor.id(), &id).await?;
                if self.in_use(&folders, Some((processor.id(), &id))).await? {
                    return Err(no("A run is open for the flow or its folders", OPEN_RUN));
                }
                Ok(Some(WorkerAct::FlowRemove { id }))
            }
            ENQUEUE | RECORD_REMOVE => {
                let library = text(act, "library").ok_or_else(broken)?.to_string();
                let path = text(act, "path").ok_or_else(broken)?.to_string();
                let mut expected_verify = Vec::new();
                let mut expected_flow = None;
                if act.action == ENQUEUE
                    && let Some(run) = text(act, "run")
                {
                    let papers = store::papers(&self.pool, run)
                        .await
                        .map_err(|e| no(&e.to_string(), "error"))?
                        .ok_or_else(broken)?;
                    let native = papers.plan.as_ref().is_some_and(super::runs::native_plan);
                    let plan = papers
                        .plan
                        .and_then(|p| {
                            serde_json::from_value::<singularr_core::flow::run::Plan>(p).ok()
                        })
                        .ok_or_else(|| no("The stored plan is incomplete. Reapply the flow and start a new plan.", OUTSIDE))?;
                    if let Some(reason) = super::runs::launcher_audio_issue(&plan, native)
                        .or_else(|| super::runs::placement_plan_issue(&plan))
                    {
                        return Err(no(reason, OUTSIDE));
                    }
                    let staged = store::one(&self.pool, run)
                        .await
                        .map_err(|e| no(&e.to_string(), "error"))?
                        .filter(|r| {
                            r.integration == processor.id() && r.library.as_ref() == Some(&library)
                        })
                        .ok_or_else(broken)?;
                    expected_flow = Some(
                        controller::applied_graph(&self.pool, &staged)
                            .await
                            .map_err(|e| no(&e.to_string(), "error"))?
                            .ok_or_else(|| no(controller::CHANGED, FLOW_HELD))?,
                    );
                    if native {
                        // The native form: Tdarr's health check, where the plan asks for it.
                        if plan.steps.iter().any(|s| {
                            s.kind == singularr_core::flow::StepKind::Verify
                                && s.settings.get("health").is_some_and(|h| !h.is_null())
                        }) {
                            expected_verify.push(native_health());
                        }
                    } else if plan.output.to != singularr_core::flow::To::CheckOnly {
                        expected_verify.extend(
                            plan.steps
                                .iter()
                                .filter(|s| s.kind == singularr_core::flow::StepKind::Verify)
                                .map(|s| singularr_core::flow::compile::node_id(s.index, s.kind)),
                        );
                    }
                }
                let (now, written) = self
                    .folders_of(
                        processor,
                        &library,
                        act.action == ENQUEUE,
                        &expected_verify,
                        expected_flow.as_ref(),
                    )
                    .await?;
                let Some(written) = written else {
                    return Err(no("The library was never applied", NO_LIBRARY));
                };
                // In the folder Tdarr holds now, and in the one that was written.
                if !now.as_deref().is_some_and(|f| lies_in(&path, f)) || !lies_in(&path, &written) {
                    return Err(no("Outside the library's folder", OUTSIDE));
                }
                let record = match processor.file(&path).await {
                    Ok(FileAnswer::Known(f)) => Some(f),
                    Ok(FileAnswer::Absent) => None,
                    Ok(FileAnswer::NotOffered) => return Err(no("Not supported", NOT_OFFERED)),
                    Err(e) => return Err(unread(&e)),
                };
                if act.action == ENQUEUE {
                    // A record of the path would answer for this enqueue: it is removed first.
                    if record.is_some() {
                        return Err(no("A record of the file is in Tdarr", RECORDED));
                    }
                    if let Some(id) = text(act, "run")
                        && let Some((key, root, hash)) = store::stock_target(&self.pool, id)
                            .await
                            .map_err(|e| no(&e.to_string(), "error"))?
                    {
                        let applied = store::last_apply(&self.pool, &key)
                            .await
                            .map_err(|e| no(&e.to_string(), "error"))?
                            .filter(|a| a.integration == processor.id())
                            .ok_or_else(|| no("The library was never applied", NO_LIBRARY))?;
                        super::controller::check_stock_documents(
                            processor, &key, &root, &hash, &applied,
                        )
                        .await
                        .map_err(|e| match e.as_str() {
                            controller::CHANGED | controller::UNCHECKED => no(&e, FLOW_HELD),
                            _ => no(&e, REFUSED),
                        })?;
                    }
                    return Ok(Some(WorkerAct::Enqueue {
                        library,
                        paths: vec![path],
                    }));
                }
                // A record of another library is not this act's to remove. None: nothing to do.
                match record {
                    Some(f) if f.library.as_deref() != Some(library.as_str()) => {
                        Err(no("The file is another library's", OUTSIDE))
                    }
                    Some(f) => {
                        // A worker on the file keeps its record: a retry would queue the file
                        // a second time beside it.
                        let workers = processor.workers().await.map_err(|e| unread(&e))?;
                        if super::runs::worker_on(&workers, &path, f.footprint.as_deref()).is_some()
                        {
                            return Err(no(super::runs::WORKER_ON_FILE, IN_USE));
                        }
                        Ok(Some(WorkerAct::RecordRemove { path }))
                    }
                    None => Ok(None),
                }
            }
            _ => Err(broken()),
        }
    }
}

#[async_trait]
impl Deliver for ControllerActs {
    fn plan(&self, act: &Act) -> Plan {
        plan_of(&act.action)
    }

    fn held(&self, act: &Act) -> Option<Held> {
        // Recording actions refresh the saved grant under lock at dispatch.
        if (act.subject_type.as_deref() != Some("recording_run")
            || act.request["recording"] != true)
            && !self.engines.access.allows(&act.integration, &act.action)
        {
            return Some(Held::new("Read-only", ACCESS));
        }
        (!self.sync).then(|| Held::new(SYNC_IS_OFF, NO_SYNC))
    }

    /// A file handed to Tdarr may show in its records after the send's answer: while a read of the
    /// enqueue is queued or running, a person's word does not settle it.
    fn settles_by_hand_while_checking(&self, act: &Act) -> bool {
        act.action != ENQUEUE
    }

    async fn send(&self, act: &Act) -> Delivered {
        let Some(processor) = self.worker(act) else {
            return no("Not configured", UNAVAILABLE);
        };
        // An apply whose act failed sends no more of its acts.
        if let Some(apply) = apply_of(act) {
            match store::apply_by_id(&self.pool, apply).await {
                Ok(Some(row)) if row.state == "failed" => return no("Apply stopped", STOPPED),
                Ok(_) => {}
                Err(e) => return no(&e.to_string(), "error"),
            }
        }
        let call = match self.call_of(processor, act).await {
            Ok(Some(call)) => call,
            // Nothing to do: the read that confirms it finds it so.
            Ok(None) => return Delivered::Answered(json!({"sent": false})),
            Err(stop) => return stop,
        };
        let updated = match &call {
            WorkerAct::FlowWrite {
                id,
                document,
                insert: false,
            } => Some((DocumentKind::Flow, id.clone(), document.clone())),
            WorkerAct::LibraryWrite {
                id,
                document,
                insert: false,
            } => Some((DocumentKind::Library, id.clone(), document.clone())),
            _ => None,
        };
        let insert = matches!(
            call,
            WorkerAct::FlowWrite { insert: true, .. }
                | WorkerAct::LibraryWrite { insert: true, .. }
        );
        if act.request["recording"] == true {
            let Ok(mut tx) = self.pool.begin().await else {
                return no("Access unavailable", ACCESS);
            };
            if act.action == ENQUEUE || act.request["then"] == "enqueue" {
                let Some(id) = text(act, "run") else {
                    return no("Missing run", REFUSED);
                };
                if !matches!(store::run_for_update(&mut tx,id).await,Ok(Some(r))
                    if r.recording && r.state==super::model::STAGED && r.act_id==Some(act.id)
                        && r.cancel_asked_at.is_none() && r.queue_path.as_deref()==text(act,"path"))
                {
                    return no("Recording no longer waiting", REFUSED);
                }
            }
            let access = &self.engines.access;
            if access
                .refresh_locked(&mut tx, &act.integration)
                .await
                .is_err()
                || !access.allows(&act.integration, &act.action)
            {
                return no("Read-only", ACCESS);
            }
            let result = self.call(processor, &call).await;
            drop(tx);
            return match result {
                Err(stop) => stop,
                Ok(()) => Delivered::Answered(json!({"sent":true,"insert":insert})),
            };
        }
        // A node copies the plugins the server holds once an hour. A flow with a step of the step
        // runner needs that one there now; without an answer the hour does it.
        if let WorkerAct::FlowWrite { document, .. } = &call
            && document["flowPlugins"]
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(singularr_core::flow::compile::is_step))
        {
            match processor.act(&WorkerAct::PluginSync).await {
                Ok(Acted::Done) => {}
                other => tracing::warn!(?other, "the nodes were not asked to copy the plugins"),
            }
        }
        if let Err(stop) = self.call(processor, &call).await {
            return stop;
        }
        // An update Tdarr took otherwise than written is followed by a replace, so a document
        // converges whatever Tdarr's update does with lists.
        let Some((kind, id, document)) = updated else {
            return Delivered::Answered(json!({"sent": true, "insert": insert}));
        };
        let sent = |error: String, class: &str| Delivered::No {
            error,
            class: class.to_string(),
            result: Some(json!({"sent": true, "insert": false})),
        };
        let differs = match processor.document(kind, &id).await {
            Ok(DocumentAnswer::Known(live)) => !compare::same(&differences(kind, &document, &live)),
            _ => false,
        };
        if !differs {
            return Delivered::Answered(json!({"sent": true, "insert": false}));
        }
        // A replace removes the document first: it needs the removal's write access too.
        let removal = match kind {
            DocumentKind::Flow => FLOW_REMOVE,
            DocumentKind::Library => LIBRARY_REMOVE,
        };
        if !self.engines.access.allows(&act.integration, removal) {
            return sent(
                format!("Tdarr kept it otherwise than written, and {removal} is read-only"),
                ACCESS,
            );
        }
        if let Err(stop) = self.replaceable(processor, kind, &id, &document).await {
            return match stop {
                Delivered::No { error, class, .. } => sent(error, &class),
                other => other,
            };
        }
        let (remove, put) = match kind {
            DocumentKind::Flow => (
                WorkerAct::FlowRemove { id: id.clone() },
                WorkerAct::FlowWrite {
                    id,
                    document,
                    insert: true,
                },
            ),
            DocumentKind::Library => (
                WorkerAct::LibraryRemove { id: id.clone() },
                WorkerAct::LibraryWrite {
                    id,
                    document,
                    insert: true,
                },
            ),
        };
        // Replacement is a second external write, including for acts queued by an older build.
        let need = crate::core::model::Need::act(
            crate::core::model::Area::Processing,
            &act.integration,
            removal,
        );
        match Outbox::key_hold(&self.pool, &act.actor, need).await {
            Ok(None) => {}
            Ok(Some(held)) => return sent(held.error, &held.class),
            Err(_) => return sent("Could not verify the removal grant".to_string(), "error"),
        }
        if let Err(stop) = self.call(processor, &remove).await {
            return match stop {
                Delivered::No { error, class, .. } => sent(error, &class),
                other => other,
            };
        }
        // Removed: whatever the insert answers, the reads find the document or write it again.
        match self.call(processor, &put).await {
            Ok(()) => Delivered::Answered(json!({"sent": true, "insert": false, "replaced": true})),
            Err(_) => Delivered::Unknown {
                error: NO_CLEAR_ANSWER.to_string(),
                result: Some(json!({"sent": true, "replaced": "removed"})),
            },
        }
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let Some(processor) = self.worker(act) else {
            return Err(format!("{} is not configured", act.integration));
        };
        let id = text(act, "id").unwrap_or_default();
        let path = text(act, "path").unwrap_or_default();
        match act.action.as_str() {
            FLOW_WRITE | LIBRARY_WRITE => {
                let kind = if act.action == FLOW_WRITE {
                    DocumentKind::Flow
                } else {
                    DocumentKind::Library
                };
                let written = act.request.get("document").cloned().unwrap_or(Value::Null);
                Ok(
                    match processor
                        .document(kind, id)
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        DocumentAnswer::Known(live) => {
                            let found = if kind == DocumentKind::Flow {
                                compare::flow_differences(&written, &live)
                            } else {
                                compare::library_differences(&written, &live)
                            };
                            if compare::same(&found) {
                                Confirmation::Done(json!({"same": true}))
                            } else {
                                Confirmation::Differs("Not as written".to_string())
                            }
                        }
                        DocumentAnswer::Absent => Confirmation::Absent,
                        DocumentAnswer::NotOffered => Confirmation::NotYet,
                    },
                )
            }
            FLOW_REMOVE | LIBRARY_REMOVE => {
                let kind = if act.action == FLOW_REMOVE {
                    DocumentKind::Flow
                } else {
                    DocumentKind::Library
                };
                Ok(
                    match processor
                        .document(kind, id)
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        DocumentAnswer::Absent => Confirmation::Done(json!({"absent": true})),
                        DocumentAnswer::Known(_) => Confirmation::Absent,
                        DocumentAnswer::NotOffered => Confirmation::NotYet,
                    },
                )
            }
            ENQUEUE => {
                let mut answer = processor.file(path).await.map_err(|e| e.to_string())?;
                // A native flow can end before this read: Tdarr then holds its record under the
                // output the graph moved beside the queue file.
                if matches!(answer, FileAnswer::Absent)
                    && let Some(run) = text(act, "run")
                {
                    let plan = store::papers(&self.pool, run)
                        .await
                        .map_err(|e| e.to_string())?
                        .and_then(|p| p.plan);
                    if let Some(output) = super::runs::native_enqueue_record(plan.as_ref(), path) {
                        answer = processor.file(&output).await.map_err(|e| e.to_string())?;
                    }
                }
                Ok(match answer {
                    FileAnswer::Known(f) if f.library.as_deref() == text(act, "library") => {
                        Confirmation::Done(json!({"state": f.state, "words": f.words}))
                    }
                    FileAnswer::Known(_) => Confirmation::Differs("In another library".to_string()),
                    FileAnswer::Absent if act.request["run"].is_string() => Confirmation::NotYet,
                    FileAnswer::Absent => Confirmation::Absent,
                    FileAnswer::NotOffered => Confirmation::NotYet,
                })
            }
            RECORD_REMOVE => Ok(
                match processor.file(path).await.map_err(|e| e.to_string())? {
                    FileAnswer::Absent => Confirmation::Done(json!({"absent": true})),
                    FileAnswer::Known(_) => Confirmation::Absent,
                    FileAnswer::NotOffered => Confirmation::NotYet,
                },
            ),
            _ => Ok(Confirmation::NotYet),
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("service".to_string(), json!(act.integration));
        for key in ["key", "id", "file", "run"] {
            if let Some(v) = act.request.get(key).filter(|v| !v.is_null()) {
                out.insert(key.to_string(), v.clone());
            }
        }
        out.insert("label".to_string(), json!(label(act)));
        out
    }

    fn not_done(&self, act: &Act) -> String {
        match act.action.as_str() {
            FLOW_WRITE | LIBRARY_WRITE => "Not written",
            ENQUEUE => "Not queued",
            _ => "Not removed",
        }
        .to_string()
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        let settled = match act.state.as_str() {
            CONFIRMED => Some(true),
            FAILED | CANCELLED => Some(false),
            _ => None,
        };
        // Tdarr's configuration changed: what the pages show is read again.
        if settled == Some(true)
            && act.action != ENQUEUE
            && act.action != RECORD_REMOVE
            && let Some(processor) = self.worker(act).cloned()
        {
            tokio::spawn(async move {
                if let Err(e) = processor.read_setup().await {
                    tracing::warn!(service = %processor.id(), error = %e, "the worker's libraries could not be read again");
                }
            });
        }
        // A run's file handed over or its record removed: the run hears of it in this transaction.
        if matches!(act.action.as_str(), ENQUEUE | RECORD_REMOVE)
            && act.request.get("run").and_then(Value::as_str).is_some()
        {
            return super::runs::act_settled(
                tx,
                &self.pool,
                &self.journal,
                &self.engines,
                self.sync,
                act,
            )
            .await;
        }
        let (Some(apply), Some(confirmed)) = (apply_of(act), settled) else {
            return Ok(());
        };
        // The flow Tdarr kept: its apply's libraries and removals go now, in this transaction, and
        // are named among its acts before this one counts.
        if confirmed && act.action == FLOW_WRITE {
            self.rest_of_apply(tx, apply, act.id).await?;
        }
        let failure = (!confirmed).then(|| {
            json!({"act": act.id, "label": label(act),
                   "reason": outbox::reason(act.error_class.as_deref(), act.error.as_deref())})
        });
        let Some(after) =
            store::apply_act_settled(tx.conn(), apply, act.id, confirmed, failure.as_ref()).await?
        else {
            return Ok(());
        };
        match after.state.as_str() {
            "applied" => {
                tx.append_one(event(
                    APPLIED,
                    "flow",
                    &after.key,
                    &after.applied_by,
                    json!({"key": after.key, "name": flow_name(&after.flow), "version": after.version,
                           "hash": after.hash, "kind": after.kind, "apply": after.id,
                           "service": after.integration, "removed": after.removed}),
                ))
                .await?;
            }
            "failed" => {
                tx.append_one(event(
                    APPLY_FAILED,
                    "flow",
                    &after.key,
                    &after.applied_by,
                    json!({"key": after.key, "name": flow_name(&after.flow), "version": after.version,
                           "kind": after.kind, "apply": after.id, "service": after.integration,
                           "act": act.id, "label": label(act),
                           "reason": outbox::reason(act.error_class.as_deref(), act.error.as_deref())}),
                ))
                .await?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// The live graph still holds the checks the plan expects, and places nothing. A graph of the
/// toolkit form holds each verify node, a `runCli` that is on; one of the step runner's form its
/// own plugin, on, at the step the node is named for. A graph of the native form (no
/// `runCli` at all) runs no toolkit verify; `expected_verify` is empty for it, and a stock health
/// check its plan asks for is [`native_health`]'s.
fn guarded_graph(flow: &Value, expected_verify: &[String]) -> bool {
    flow["flowPlugins"].as_array().is_some_and(|nodes| {
        nodes
            .iter()
            .all(|n| !n["id"].as_str().is_some_and(|id| id.ends_with("-place")))
            && expected_verify.iter().all(|id| {
                if let Some(plugin) = id.strip_prefix(NATIVE) {
                    return nodes
                        .iter()
                        .any(|n| n["pluginName"] == plugin && n["fpEnabled"] == true);
                }
                nodes.iter().any(|n| {
                    n["id"].as_str() == Some(id.as_str())
                        && n["fpEnabled"] == true
                        && (n["pluginName"] == "runCli" || step_node(n, id))
                })
            })
    })
}

/// The node `id` of the step runner's form: its plugin, set to the step the id names.
fn step_node(node: &Value, id: &str) -> bool {
    singularr_core::flow::compile::is_step(node)
        && node["inputsDB"]["step"].as_str().is_some_and(|step| {
            id.strip_prefix("step-").and_then(|r| r.split('-').next()) == Some(step)
        })
}

/// An expected node of the native form: a Community plugin of this name, on.
const NATIVE: &str = "native:";

/// What the guard expects of a native graph whose plan asks for Tdarr's health check.
fn native_health() -> String {
    format!("{NATIVE}{}", singularr_core::flow::native::HEALTH)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_native_graph_is_guarded_by_its_health_check() {
        let expected = vec![super::native_health()];
        let mut live = serde_json::json!({"flowPlugins":[
            {"id":"n1-inputFile","pluginName":"inputFile","fpEnabled":true},
            {"id":"n2-runHealthCheck","pluginName":"runHealthCheck","fpEnabled":true}]});
        assert!(super::guarded_graph(&live, &expected));
        assert!(super::guarded_graph(&live, &[]));
        live["flowPlugins"][1]["fpEnabled"] = false.into();
        assert!(!super::guarded_graph(&live, &expected));
        live["flowPlugins"][1]["id"] = "step-1-place".into();
        assert!(!super::guarded_graph(&live, &[]));
    }

    #[test]
    fn controlled_enqueue_requires_each_live_verify_node() {
        let planned = vec!["step-3-verify".to_string()];
        let mut live = serde_json::json!({"flowPlugins":[{"id":"step-3-verify","pluginName":"runCli","fpEnabled":true}]});
        assert!(super::guarded_graph(&live, &planned));
        live["flowPlugins"][0]["fpEnabled"] = false.into();
        assert!(!super::guarded_graph(&live, &planned));
        live["flowPlugins"] = serde_json::json!([]);
        assert!(!super::guarded_graph(&live, &planned));
        // The step runner's node is the check's only at its own step, from its own folder.
        let node = |step: &str, repo: &str| {
            serde_json::json!({"flowPlugins":[{"id":"step-3-verify","pluginName":"singularrStep",
                "sourceRepo":repo,"fpEnabled":true,"inputsDB":{"step":step}}]})
        };
        assert!(super::guarded_graph(&node("3", "Local"), &planned));
        assert!(!super::guarded_graph(&node("2", "Local"), &planned));
        assert!(!super::guarded_graph(&node("3", "Community"), &planned));
    }

    use super::*;

    #[test]
    fn a_path_lies_in_a_folder_by_whole_segments() {
        assert!(lies_in("/q/convert/r1/a.mkv", "/q/convert"));
        assert!(lies_in("/q/convert/a.mkv", "/q/convert/"));
        for (path, folder) in [
            ("/q/convert", "/q/convert"),
            ("/q/convert/", "/q/convert"),
            ("/q/convert-other/a.mkv", "/q/convert"),
            ("/q/convert/../other/a.mkv", "/q/convert"),
            ("/q/convert/./a.mkv", "/q/convert"),
            ("/q/convert//a.mkv", "/q/convert"),
            ("/q/a.mkv", ""),
            ("q/convert/a.mkv", "/q/convert"),
        ] {
            assert!(!lies_in(path, folder), "{path} in {folder}");
        }
        assert!(owned("singularr-a") && !owned("singularr-") && !owned("bridge_a"));
        assert_eq!(plan_of(ENQUEUE).resend, Resend::Never);
        assert_eq!(plan_of(FLOW_WRITE).resend, Resend::WhenAbsent);
        // No act is confirmed by its answer alone: a read finds what Tdarr holds.
        assert!(ACTIONS.iter().all(|a| !plan_of(a).confirm.by_answer()));
        // A flow and a library of one id are two documents.
        assert_ne!(
            document_key("tdarr", DocumentKind::Flow, "singularr-a-plex"),
            document_key("tdarr", DocumentKind::Library, "singularr-a-plex")
        );
    }
}
