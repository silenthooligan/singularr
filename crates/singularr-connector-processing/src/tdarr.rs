//! The Tdarr adapter (API v2), read-only, behind [`Processor`]. Tdarr is a worker: it
//! transcodes the files that appear in the folders it watches.
//!
//! Endpoints used, with the key in `x-api-key` when one is configured. With GET:
//! `/api/v2/status` (its version) and `/api/v2/get-nodes` (its nodes: their worker limits,
//! their queue lengths and the workers busy now). With POST, because Tdarr takes the question
//! in a body, and only for questions that read ([`calls`], each with the body that makes it
//! one): `/api/v2/cruddb` in the modes `getAll` and `getById` (its libraries, its flows, its
//! totals, one file by its path), `/api/v2/client/status-tables` for one of its six tables
//! (its queue, in its own order), `/api/v2/list-footprintId-reports` and
//! `/api/v2/read-job-file` (the reports of the jobs it ran on a file, and one report's text),
//! `/api/v2/stats/get-space-saved` and `/api/v2/stats/get-worker-verdict-hist` (its history)
//! and `/api/v2/get-res-stats` (what its server uses now). No other mode of its record store
//! is sent but in the acts below, each in its one form, and `core::outbound` refuses any other.
//! Its job history is not a list Singularr reads as runs: [`Processor::runs`] answers nothing.
//!
//! The libraries and flows are configuration: they are kept in memory and read again only
//! when the port is told to ([`Processor::read_setup`]). The words Tdarr has for where a
//! file's transcode stands are this file's to turn into the product's.
//!
//! Answers are read leniently: a field of an unexpected shape is no value. Of a busy worker
//! only what the service reports is taken; the whole entry is kept beside it.
//!
//! A worker that runs a flow works on a copy of the file in its cache folder, so the file it
//! reports is not the path the file waits at. What ties the two is Tdarr's footprint of the
//! file: the worker's `job` names it, and the record of the waiting file carries it.
//!
//! The processing controller's acts write Tdarr's configuration, and only the part that is
//! Singularr's: the flows and libraries whose ids begin `singularr-` (each written whole,
//! inserted or updated, or removed) and the files of those libraries (handed to a library at
//! once, or their records removed). Each act's form names the id family, so the way out refuses
//! the same call for any other id. The worker's own acts on a library (its flow, its folder
//! watching) take every other library and none of Singularr's: one owner per library.

use crate::{Endpoint, Status};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use singularr_core::flow::compile::STEP_PLUGIN;
use singularr_core::flow::native;
use singularr_core::units;
use singularr_sdk::async_trait;
use singularr_sdk::error::OutboundError;
use singularr_sdk::http::{BodyRule, Calls, Method};
use singularr_sdk::kinds::{
    Acted, DocumentAnswer, DocumentKind, EngineError, FileAnswer, FlowPlugins, Processor,
    ProcessorFlow, ProcessorNode, ProcessorRun, ProcessorStatus, ProcessorWorker, QueuedFile,
    ReportText, SavedBucket, SetupDocuments, VerdictBucket, WorkerAct, WorkerCounts, WorkerFile,
    WorkerFlow, WorkerHistory, WorkerKind, WorkerLibrary, WorkerQueue, WorkerReport,
    WorkerResources, WorkerSetup, WorkerTables, WorkerTotals,
};
use singularr_sdk::manifest::Action;
use std::sync::{Arc, PoisonError, RwLock};

/// The kind of engine Tdarr is, in the engine list.
pub const KIND: &str = "tdarr";
/// What it is in the pipeline: it does the work.
pub const ROLE: &str = "worker";
pub const STATUS_PATH: &str = "/api/v2/status";
const FLOW_PLUGINS_PATH: &str = "/api/v2/search-flow-plugins";
const HEALTH_PLUGINS: [&str; 2] = [native::INPUT, native::HEALTH];

pub const NODES_PATH: &str = "/api/v2/get-nodes";
/// Its record store. One path for every operation: the body's `data.mode` says which.
pub const RECORDS_PATH: &str = "/api/v2/cruddb";
/// The files of one of its tables.
pub const TABLES_PATH: &str = "/api/v2/client/status-tables";
/// The reports of the jobs a worker ran on one file, by the file's footprint.
pub const REPORTS_PATH: &str = "/api/v2/list-footprintId-reports";
/// The text of one report.
pub const REPORT_PATH: &str = "/api/v2/read-job-file";
/// Its history of space saved, and of how its jobs ended.
pub const SAVED_PATH: &str = "/api/v2/stats/get-space-saved";
pub const VERDICTS_PATH: &str = "/api/v2/stats/get-worker-verdict-hist";
/// What its server uses now.
pub const RESOURCES_PATH: &str = "/api/v2/get-res-stats";
/// The modes of the record store that only read.
const READ_MODES: [&str; 2] = ["getAll", "getById"];
/// Its six tables of files: waiting to be transcoded, transcoded or not in need of it,
/// transcode failed, waiting for a health check, healthy, health check failed.
const TABLES: [&str; 6] = ["table1", "table2", "table3", "table4", "table5", "table6"];
pub const LIBRARIES: &str = "LibrarySettingsJSONDB";
pub const FLOWS: &str = "FlowsJSONDB";
pub const STATISTICS: &str = "StatisticsJSONDB";
pub const FILES: &str = "FileJSONDB";
/// Bytes in what Tdarr calls a GB, and an MB.
const GIB: f64 = 1_073_741_824.0;
const MIB: f64 = 1_048_576.0;
/// The files of its queue a read keeps: the first, in its own order.
pub const QUEUE_SHOWN: u32 = 50;
/// What parts a report's name is made of: `<footprint>()<version>()<kind>()<job>()<start>.txt`.
const REPORT_PARTS: &str = "()";

/// The acts: one worker more or fewer, a node's own settings (here only its pause), cancel
/// what a worker is on, set files (here one file back in the queue), scan a library, switch a
/// library's folder watching. A library's flow is set in the record store.
pub const LIMIT_PATH: &str = "/api/v2/alter-worker-limit";
pub const NODE_PATH: &str = "/api/v2/update-node";
pub const CANCEL_PATH: &str = "/api/v2/cancel-worker-item";
pub const REQUEUE_PATH: &str = "/api/v2/bulk-update-files";
pub const SCAN_PATH: &str = "/api/v2/scan-files";
pub const WATCH_PATH: &str = "/api/v2/toggle-folder-watch";
/// Its nodes copy the plugins the server holds.
pub const SYNC_PATH: &str = "/api/v2/sync-plugins";
/// Tdarr's words for its four kinds of worker.
const WORKER_TYPES: [&str; 4] = [
    "transcodegpu",
    "transcodecpu",
    "healthcheckgpu",
    "healthcheckcpu",
];
/// What a file waiting to be transcoded says, in Tdarr's words.
const QUEUED: &str = "Queued";
/// Why a worker's item is cancelled, as the request names it.
const CANCEL_CAUSE: &str = "user";
/// Paths refused whatever the method, GET included: the ones that change something on a GET
/// (the interface's restart, the end of a duplicate search), and everything under admin.
const NEVER: [&str; 3] = [
    "/api/v2/restart-ui",
    "/api/v2/stop-dedupe",
    "/api/v2/admin/",
];

/// What Singularr can do to the worker beyond reading it, when the owner allows it.
pub const ACTIONS: &[Action] = &[
    Action {
        id: "limits",
        label: "Change worker limits",
    },
    Action {
        id: "pause",
        label: "Pause and resume nodes",
    },
    Action {
        id: "cancel",
        label: "Cancel a worker's file",
    },
    Action {
        id: "requeue",
        label: "Requeue a file",
    },
    Action {
        id: "scan",
        label: "Scan a library",
    },
    Action {
        id: "watch",
        label: "Switch folder watching",
    },
    Action {
        id: "flow",
        label: "Assign a flow to a library",
    },
    Action {
        id: "flow-write",
        label: "Write Singularr's flows",
    },
    Action {
        id: "library-write",
        label: "Write Singularr's libraries",
    },
    Action {
        id: "flow-remove",
        label: "Remove Singularr's flows",
    },
    Action {
        id: "library-remove",
        label: "Remove Singularr's libraries",
    },
    Action {
        id: "enqueue",
        label: "Queue files in Singularr's libraries",
    },
    Action {
        id: "record-remove",
        label: "Clear file records in Singularr's libraries",
    },
];

/// The start of every id the controller's acts write: Singularr's own flows and libraries.
const OWNED: &str = singularr_core::flow::compile::ID_PREFIX;
/// The record store's modes that write one document whole.
const WRITE_MODES: [&str; 2] = ["insert", "update"];
/// The mode that removes one document.
pub const REMOVE_MODE: &str = "removeOne";
/// The scan that hands files to a library at once, as its folder watcher would.
const ENQUEUE_MODE: &str = "scanFolderWatcher";

/// A question about the whole server, with no filter: its body is `{"data": {}}`.
fn whole() -> BodyRule {
    BodyRule::new().only("/data", &[])
}

/// The acts, each in the one form the adapter sends it. Where one path does more than one
/// thing, the form is the narrowest that does this act: a node's settings carry its pause
/// alone, the files set are one and only put back in the queue, a scan only finds new files,
/// and the record store takes the update of one library's flow and nothing else. A scan, folder
/// watching and a library's flow take a library that is not Singularr's, and a library's flow a
/// flow that is not Singularr's; the controller's acts take Singularr's ids alone
/// ([`controller_acts`]).
fn acts(calls: Calls) -> Calls {
    controller_acts(worker_acts(calls))
}

/// The worker's own acts, which the owner makes from the worker's page.
fn worker_acts(calls: Calls) -> Calls {
    calls
        .act_with(
            "limits",
            Method::Post,
            LIMIT_PATH,
            BodyRule::new()
                .only("/data", &["nodeID", "process", "workerType"])
                .text("/data/nodeID")
                .one_of("/data/process", &["increase", "decrease"])
                .one_of("/data/workerType", &WORKER_TYPES),
        )
        .act_with(
            "pause",
            Method::Post,
            NODE_PATH,
            BodyRule::new()
                .only("/data", &["nodeID", "nodeUpdates"])
                .text("/data/nodeID")
                .only("/data/nodeUpdates", &["nodePaused"])
                .flag("/data/nodeUpdates/nodePaused"),
        )
        .act_with(
            "cancel",
            Method::Post,
            CANCEL_PATH,
            BodyRule::new()
                .only("/data", &["nodeID", "workerID", "cause"])
                .text("/data/nodeID")
                .text("/data/workerID")
                .one_of("/data/cause", &[CANCEL_CAUSE]),
        )
        .act_with(
            "requeue",
            Method::Post,
            REQUEUE_PATH,
            BodyRule::new()
                .only("/data", &["fileIds", "updatedObj"])
                .texts("/data/fileIds", 1)
                .only("/data/updatedObj", &["TranscodeDecisionMaker"])
                .one_of("/data/updatedObj/TranscodeDecisionMaker", &[QUEUED]),
        )
        .act_with(
            "scan",
            Method::Post,
            SCAN_PATH,
            BodyRule::new()
                .only("/data", &["scanConfig"])
                .only("/data/scanConfig", &["dbID", "mode", "arrayOrPath"])
                .not_starting_with("/data/scanConfig/dbID", OWNED)
                .one_of("/data/scanConfig/mode", &["scanFindNew"])
                .text("/data/scanConfig/arrayOrPath"),
        )
        .act_with(
            "watch",
            Method::Post,
            WATCH_PATH,
            BodyRule::new()
                .only("/data", &["auto", "folder", "dbID", "status"])
                .equals("/data/auto", Value::Bool(false))
                .text("/data/folder")
                .not_starting_with("/data/dbID", OWNED)
                .flag("/data/status"),
        )
        .act_with(
            "flow",
            Method::Post,
            RECORDS_PATH,
            BodyRule::new()
                .only("/data", &["collection", "mode", "docID", "obj"])
                .one_of("/data/collection", &[LIBRARIES])
                .one_of("/data/mode", &["update"])
                .not_starting_with("/data/docID", OWNED)
                .only("/data/obj", &["flowId"])
                .not_starting_with("/data/obj/flowId", OWNED),
        )
}

/// The processing controller's acts: Singularr's flows and libraries written whole or removed,
/// files handed to its libraries and their records removed. Every id begins `singularr-`, a
/// document's own `_id` as well as the one it is written under, and a library written runs one
/// of Singularr's flows. Whether a file lies in the folder of the library it is named with is the
/// delivery's to check: its rule cannot see the library.
fn controller_acts(calls: Calls) -> Calls {
    let write = |collection: &str| {
        BodyRule::new()
            .only("/data", &["collection", "mode", "docID", "obj"])
            .one_of("/data/collection", &[collection])
            .one_of("/data/mode", &WRITE_MODES)
            .starts_with("/data/docID", OWNED)
            .starts_with("/data/obj/_id", OWNED)
    };
    let remove = |collection: &str| {
        BodyRule::new()
            .only("/data", &["collection", "mode", "docID"])
            .one_of("/data/collection", &[collection])
            .one_of("/data/mode", &[REMOVE_MODE])
            .starts_with("/data/docID", OWNED)
    };
    calls
        .act_with("flow-write", Method::Post, RECORDS_PATH, write(FLOWS))
        .act_with(
            "flow-write",
            Method::Post,
            SYNC_PATH,
            BodyRule::new().only("", &["data"]).only("/data", &[]),
        )
        .act_with(
            "library-write",
            Method::Post,
            RECORDS_PATH,
            write(LIBRARIES).starts_with("/data/obj/flowId", OWNED),
        )
        .act_with("flow-remove", Method::Post, RECORDS_PATH, remove(FLOWS))
        .act_with(
            "library-remove",
            Method::Post,
            RECORDS_PATH,
            remove(LIBRARIES),
        )
        .act_with(
            "enqueue",
            Method::Post,
            SCAN_PATH,
            BodyRule::new()
                .only("/data", &["scanConfig"])
                .only("/data/scanConfig", &["dbID", "mode", "arrayOrPath"])
                .starts_with("/data/scanConfig/dbID", OWNED)
                .one_of("/data/scanConfig/mode", &[ENQUEUE_MODE])
                .texts("/data/scanConfig/arrayOrPath", 1),
        )
        .act_with(
            "record-remove",
            Method::Post,
            RECORDS_PATH,
            BodyRule::new()
                .only("/data", &["collection", "mode", "docID"])
                .one_of("/data/collection", &[FILES])
                .one_of("/data/mode", &[REMOVE_MODE])
                .text("/data/docID"),
        )
}

/// The body of an act, as [`calls`] declares it.
fn act_body(act: &WorkerAct) -> (&'static str, Value) {
    match act {
        WorkerAct::Limit { node, kind, up } => (
            LIMIT_PATH,
            json!({"data": {
                "nodeID": node,
                "process": if *up { "increase" } else { "decrease" },
                "workerType": worker_type(*kind),
            }}),
        ),
        WorkerAct::Pause { node, paused } => (
            NODE_PATH,
            json!({"data": {"nodeID": node, "nodeUpdates": {"nodePaused": paused}}}),
        ),
        WorkerAct::Cancel { node, worker } => (
            CANCEL_PATH,
            json!({"data": {"nodeID": node, "workerID": worker, "cause": CANCEL_CAUSE}}),
        ),
        WorkerAct::Requeue { path } => (
            REQUEUE_PATH,
            json!({"data": {"fileIds": [path], "updatedObj": {"TranscodeDecisionMaker": QUEUED}}}),
        ),
        WorkerAct::Scan { library, folder } => (
            SCAN_PATH,
            json!({"data": {"scanConfig": {"dbID": library, "mode": "scanFindNew", "arrayOrPath": folder}}}),
        ),
        WorkerAct::Watch {
            library,
            folder,
            on,
        } => (
            WATCH_PATH,
            json!({"data": {"auto": false, "folder": folder, "dbID": library, "status": on}}),
        ),
        WorkerAct::Flow { library, flow } => (
            RECORDS_PATH,
            json!({"data": {"collection": LIBRARIES, "mode": "update", "docID": library, "obj": {"flowId": flow}}}),
        ),
        WorkerAct::FlowWrite {
            id,
            document,
            insert,
        } => (RECORDS_PATH, written(FLOWS, id, document, *insert)),
        WorkerAct::LibraryWrite {
            id,
            document,
            insert,
        } => (RECORDS_PATH, written(LIBRARIES, id, document, *insert)),
        WorkerAct::FlowRemove { id } => (
            RECORDS_PATH,
            json!({"data": {"collection": FLOWS, "mode": REMOVE_MODE, "docID": id}}),
        ),
        WorkerAct::LibraryRemove { id } => (
            RECORDS_PATH,
            json!({"data": {"collection": LIBRARIES, "mode": REMOVE_MODE, "docID": id}}),
        ),
        WorkerAct::Enqueue { library, paths } => (
            SCAN_PATH,
            json!({"data": {"scanConfig": {"dbID": library, "mode": ENQUEUE_MODE, "arrayOrPath": paths}}}),
        ),
        WorkerAct::RecordRemove { path } => (
            RECORDS_PATH,
            json!({"data": {"collection": FILES, "mode": REMOVE_MODE, "docID": path}}),
        ),
        WorkerAct::PluginSync => (SYNC_PATH, json!({"data": {}})),
    }
}

/// A document written whole under its id: inserted when Tdarr holds none of the id, else updated.
fn written(collection: &str, id: &str, document: &Value, insert: bool) -> Value {
    let mode = if insert {
        WRITE_MODES[0]
    } else {
        WRITE_MODES[1]
    };
    json!({"data": {"collection": collection, "mode": mode, "docID": id, "obj": document}})
}

/// Tdarr's word for a kind of worker.
fn worker_type(kind: WorkerKind) -> &'static str {
    match kind {
        WorkerKind::TranscodeGpu => WORKER_TYPES[0],
        WorkerKind::TranscodeCpu => WORKER_TYPES[1],
        WorkerKind::HealthGpu => WORKER_TYPES[2],
        WorkerKind::HealthCpu => WORKER_TYPES[3],
    }
}

/// The calls beyond GET the adapter makes. Its reads, each with the body that makes it a read:
/// the record store in its reading modes for the four collections it reads (never its users or
/// its keys), one of its six tables (and nothing that tables
/// update), the reports of one footprint and one report's text, its history and its server's
/// resources. Its acts ([`ACTIONS`]), each in its one form. And the paths refused whatever
/// the method. Never declared, whatever is asked: deleting files or reports, restarting the
/// server or a node, removing a library's files, uploading, anything under admin.
pub fn calls() -> Calls {
    let reads = Calls::default()
        .read_with(
            Method::Post,
            RECORDS_PATH,
            BodyRule::new()
                .one_of("/data/collection", &[LIBRARIES, FLOWS, STATISTICS, FILES])
                .one_of("/data/mode", &READ_MODES),
        )
        .read_with(
            Method::Post,
            TABLES_PATH,
            BodyRule::new()
                .only("/data/opts", &["table"])
                .one_of("/data/opts/table", &TABLES),
        )
        .read_with(
            Method::Post,
            REPORTS_PATH,
            BodyRule::new()
                .only("/data", &["footprintId"])
                .text("/data/footprintId"),
        )
        .read_with(
            Method::Post,
            REPORT_PATH,
            BodyRule::new()
                .only("/data", &["footprintId", "jobId", "jobFileId"])
                .text("/data/footprintId")
                .text("/data/jobId")
                .text("/data/jobFileId"),
        )
        .read_with(
            Method::Post,
            FLOW_PLUGINS_PATH,
            BodyRule::new()
                .only("/data", &["pluginType", "string"])
                .one_of("/data/pluginType", &["Community"])
                .one_of("/data/string", &native::PLUGINS),
        )
        .read_with(
            Method::Post,
            FLOW_PLUGINS_PATH,
            BodyRule::new()
                .only("/data", &["pluginType", "string"])
                .one_of("/data/pluginType", &["Local"])
                .one_of("/data/string", &[STEP_PLUGIN]),
        )
        .read_with(Method::Post, SAVED_PATH, whole())
        .read_with(Method::Post, VERDICTS_PATH, whole())
        .read_with(Method::Post, RESOURCES_PATH, whole());
    NEVER
        .iter()
        .fold(acts(reads), |calls, path| calls.never(path))
}

pub struct Tdarr {
    id: String,
    endpoint: Arc<dyn Endpoint>,
    /// Its libraries and flows, as last read.
    setup: RwLock<Option<Arc<WorkerSetup>>>,
    /// Its totals, as last read.
    totals: RwLock<Option<WorkerTotals>>,
    /// The first files of its queue, as last read.
    queue: RwLock<Option<WorkerQueue>>,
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

fn float(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

/// A count, which Tdarr writes as a whole number or as a float (`106.0`). One it has not
/// started is 0, as Tdarr itself shows it.
fn count(v: &Value, key: &str) -> i64 {
    float(v, key).map(|n| n.round() as i64).unwrap_or(0).max(0)
}

/// A size Tdarr gives in GB (of 1024 MB), in bytes.
fn gib(v: &Value, key: &str) -> Option<i64> {
    float(v, key).map(|n| (n * GIB).round() as i64)
}

/// The documents of a `getAll` answer: a list, or one document.
fn documents(answer: &Value) -> Vec<&Value> {
    match answer {
        Value::Array(list) => list.iter().filter(|d| d.is_object()).collect(),
        Value::Object(_) => vec![answer],
        _ => Vec::new(),
    }
}

/// The libraries of a `getAll` answer of the library settings, in the worker's own order of
/// priority.
pub fn libraries(answer: &Value) -> Vec<WorkerLibrary> {
    let mut out: Vec<WorkerLibrary> = documents(answer)
        .into_iter()
        .filter_map(|d| {
            let id = text(d, "_id")?;
            Some(WorkerLibrary {
                name: text(d, "name").unwrap_or_else(|| id.clone()),
                folder: text(d, "folder")?.trim_end_matches(['/', '\\']).to_string(),
                flow_id: text(d, "flowId"),
                priority: int(d, "priority"),
                held: d
                    .get("holdNewFiles")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                watching: d
                    .get("folderWatching")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                transcodes: count(d, "totalTranscodeCount"),
                health_checks: count(d, "totalHealthCheckCount"),
                saved_bytes: gib(d, "sizeDiff").unwrap_or(0),
                id,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (a.priority.is_none(), a.priority)
            .cmp(&(b.priority.is_none(), b.priority))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// The flows of a `getAll` answer of the flows, by name. A flow's steps are the names of its
/// plugins, in the order it lists them.
pub fn flows(answer: &Value) -> Vec<WorkerFlow> {
    let mut out: Vec<WorkerFlow> = documents(answer)
        .into_iter()
        .filter_map(|d| {
            let id = text(d, "_id")?;
            Some(WorkerFlow {
                name: text(d, "name").unwrap_or_else(|| id.clone()),
                about: text(d, "description"),
                steps: d
                    .get("flowPlugins")
                    .and_then(Value::as_array)
                    .map(|plugins| plugins.iter().filter_map(|p| text(p, "name")).collect())
                    .unwrap_or_default(),
                id,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    out
}

/// The totals of a `getAll` answer of the statistics, which hold one document. `None` when
/// it holds none.
pub fn totals(answer: &Value) -> Option<WorkerTotals> {
    let d = documents(answer).into_iter().next()?;
    Some(WorkerTotals {
        files: count(d, "totalFileCount"),
        transcodes: count(d, "totalTranscodeCount"),
        health_checks: count(d, "totalHealthCheckCount"),
        saved_bytes: gib(d, "sizeDiff").unwrap_or(0),
        tables: WorkerTables {
            queue: count(d, "table1Count"),
            done: count(d, "table2Count"),
            failed: count(d, "table3Count"),
            health_queue: count(d, "table4Count"),
            healthy: count(d, "table5Count"),
            health_failed: count(d, "table6Count"),
        },
    })
}

/// Where a file's transcode stands, from Tdarr's own words for it: `Queued`,
/// `Transcode success`, `Transcode error`, `Not required`. `None` for words that are none of
/// these.
pub fn transcode_state(words: &str) -> Option<&'static str> {
    let w = words.trim().to_ascii_lowercase();
    if w.contains("not required") {
        Some("notRequired")
    } else if w.contains("success") {
        Some("done")
    } else if w.contains("error") || w.contains("fail") || w.contains("cancel") {
        Some("failed")
    } else if w.contains("queue") {
        Some("queued")
    } else {
        None
    }
}

/// One file as Tdarr's records hold it. `None` for a document that says nothing of a file.
pub fn file_record(d: &Value) -> Option<WorkerFile> {
    if !d.is_object() || (text(d, "_id").is_none() && text(d, "DB").is_none()) {
        return None;
    }
    let words = text(d, "TranscodeDecisionMaker");
    Some(WorkerFile {
        library: text(d, "DB"),
        state: words.as_deref().and_then(transcode_state),
        words,
        health: text(d, "HealthCheck"),
        old_size: gib(d, "oldSize").filter(|n| *n > 0),
        new_size: gib(d, "newSize").filter(|n| *n > 0),
        transcoded_at: time(d, "lastTranscodeDate"),
        // 0 says that it is not held.
        hold_until: time(d, "holdUntil"),
        footprint: text(d, "footprintId"),
    })
}

/// The first files of one of Tdarr's tables, and how many the table holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TablePage {
    pub total: i64,
    /// Each file by its path, as its record holds it.
    pub files: Vec<(String, WorkerFile)>,
}

/// A `status-tables` answer: `{array, totalCount}`.
pub fn table_page(answer: &Value) -> TablePage {
    let files: Vec<(String, WorkerFile)> = answer
        .get("array")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| Some((text(row, "_id")?, file_record(row)?)))
                .collect()
        })
        .unwrap_or_default();
    TablePage {
        total: int(answer, "totalCount").unwrap_or(files.len() as i64),
        files,
    }
}

/// The files of a `status-tables` answer, in the order it gives them: for the queue, the
/// order the worker takes them in. Its size is the one the file system gave the worker
/// (`statSync.size`), else its own figure in MB.
pub fn queue_files(answer: &Value) -> Vec<QueuedFile> {
    answer
        .get("array")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let path = text(row, "_id").or_else(|| text(row, "file"))?;
                    let stat = row.get("statSync").and_then(|s| int(s, "size"));
                    let size = stat
                        .or_else(|| float(row, "file_size").map(|mb| (mb * MIB).round() as i64))
                        .filter(|n| *n > 0);
                    Some(QueuedFile {
                        library: text(row, "DB"),
                        size,
                        codec: text(row, "video_codec_name"),
                        resolution: text(row, "video_resolution"),
                        bumped: row.get("bumped").and_then(Value::as_bool).unwrap_or(false),
                        hold_until: time(row, "holdUntil"),
                        added: time(row, "createdAt"),
                        path,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A report's name, read for what it says. Tdarr names a job's report
/// `<footprint>()<version>()<kind>()<job>()<start>.txt`, as a busy worker's `job.fileId`
/// shows; a name of another form is kept as it is, with nothing read from it.
pub fn report(name: &str) -> WorkerReport {
    let name = name.trim();
    let stem = name.strip_suffix(".txt").unwrap_or(name);
    let parts: Vec<&str> = stem.split(REPORT_PARTS).map(str::trim).collect();
    let part = |i: usize| {
        parts
            .get(i)
            .filter(|p| !p.is_empty() && parts.len() == 5)
            .map(|p| p.to_string())
    };
    WorkerReport {
        id: name.to_string(),
        version: part(1),
        kind: part(2),
        job: part(3),
        at: part(4)
            .and_then(|ms| ms.parse::<i64>().ok())
            .and_then(DateTime::from_timestamp_millis),
    }
}

/// The reports of a `list-footprintId-reports` answer, a list of names, newest first. An
/// entry that is an object names itself by `name`, `fileName` or `filename`.
pub fn reports(answer: &Value) -> Vec<WorkerReport> {
    let mut out: Vec<WorkerReport> = answer
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|entry| match entry {
                    Value::String(name) => Some(name.trim().to_string()),
                    Value::Object(_) => text(entry, "name")
                        .or_else(|| text(entry, "fileName"))
                        .or_else(|| text(entry, "filename")),
                    _ => None,
                })
                .filter(|name| !name.is_empty())
                .map(|name| report(&name))
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
    out
}

/// A `read-job-file` answer: `{text, isJobRunning, jobReportExists}`.
pub fn report_text(answer: &Value) -> ReportText {
    let text = answer
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    ReportText {
        running: answer
            .get("isJobRunning")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        exists: answer
            .get("jobReportExists")
            .and_then(Value::as_bool)
            .unwrap_or(!text.is_empty()),
        text,
    }
}

/// A `get-res-stats` answer: `{process: {uptime, heapUsedMB, heapTotalMB}, os: {cpuPerc,
/// memUsedGB, memTotalGB}}`, numbers that may come as text.
pub fn resources(answer: &Value) -> WorkerResources {
    let process = answer.get("process").unwrap_or(&Value::Null);
    let os = answer.get("os").unwrap_or(&Value::Null);
    let mib = |v: &Value, key: &str| float(v, key).map(|n| (n * MIB).round() as i64);
    WorkerResources {
        cpu_percent: float(os, "cpuPerc"),
        memory_used: gib(os, "memUsedGB"),
        memory_total: gib(os, "memTotalGB"),
        process_memory: mib(process, "heapUsedMB"),
        process_memory_peak: mib(process, "heapTotalMB"),
        uptime_seconds: float(process, "uptime").map(|n| n.round() as i64),
    }
}

/// The periods of a history answer: `{buckets: [...]}`. `None` for an answer without that
/// list.
fn buckets(answer: &Value) -> Option<Vec<&Value>> {
    let list = answer.get("buckets")?.as_array()?;
    Some(list.iter().filter(|b| b.is_object()).collect())
}

/// A `get-space-saved` answer, period by period: `space_saved` in GB, as Tdarr writes sizes.
pub fn saved_history(answer: &Value) -> Vec<SavedBucket> {
    buckets(answer)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|b| {
            Some(SavedBucket {
                bucket: text(b, "bucket")?,
                saved_bytes: gib(b, "space_saved").unwrap_or(0),
            })
        })
        .collect()
}

/// A `get-worker-verdict-hist` answer, period by period: transcodes that succeeded, failed or
/// were not needed (`tSuc`, `tErr`, `tNq`), health checks that passed or failed (`hSuc`,
/// `hErr`).
pub fn verdict_history(answer: &Value) -> Vec<VerdictBucket> {
    buckets(answer)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|b| {
            Some(VerdictBucket {
                bucket: text(b, "bucket")?,
                transcoded: count(b, "tSuc"),
                transcode_failed: count(b, "tErr"),
                not_required: count(b, "tNq"),
                healthy: count(b, "hSuc"),
                health_failed: count(b, "hErr"),
            })
        })
        .collect()
}

/// A time as the service writes it: Unix milliseconds (or seconds), as a number or as text,
/// or an RFC 3339 text.
fn time(v: &Value, key: &str) -> Option<DateTime<Utc>> {
    let unix = |n: f64| {
        if !n.is_finite() || n <= 0.0 {
            return None;
        }
        // Seconds stay below this for thousands of years; milliseconds passed it in 1973.
        let millis = if n >= 100_000_000_000.0 {
            n
        } else {
            n * 1000.0
        };
        DateTime::from_timestamp_millis(millis as i64)
    };
    match v.get(key)? {
        Value::Number(n) => unix(n.as_f64()?),
        Value::String(s) => {
            let s = s.trim();
            match s.parse::<f64>() {
                Ok(n) => unix(n),
                Err(_) => DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|t| t.with_timezone(&Utc)),
            }
        }
        _ => None,
    }
}

/// A node's limits or queue lengths, by the service's names for its four kinds of worker.
fn counts(v: Option<&Value>) -> WorkerCounts {
    let v = v.unwrap_or(&Value::Null);
    let n = |key: &str| int(v, key).unwrap_or(0).max(0);
    WorkerCounts {
        transcode_gpu: n("transcodegpu"),
        transcode_cpu: n("transcodecpu"),
        health_gpu: n("healthcheckgpu"),
        health_cpu: n("healthcheckcpu"),
    }
}

/// The entries of a node's `workers`: an object by worker id (the key is kept), or a list.
fn worker_entries(node: &Value) -> Vec<(Option<&str>, &Value)> {
    match node.get("workers") {
        Some(Value::Object(map)) => map.iter().map(|(k, w)| (Some(k.as_str()), w)).collect(),
        Some(Value::Array(list)) => list.iter().map(|w| (None, w)).collect(),
        _ => Vec::new(),
    }
}

/// The nodes of a `/get-nodes` answer (an object by node id), by name.
pub fn nodes(answer: &Value) -> Vec<ProcessorNode> {
    let mut out: Vec<ProcessorNode> = answer
        .as_object()
        .map(|map| {
            map.iter()
                .filter(|(_, node)| node.is_object())
                .map(|(key, node)| {
                    let id = text(node, "_id").unwrap_or_else(|| key.clone());
                    ProcessorNode {
                        name: text(node, "nodeName").unwrap_or_else(|| id.clone()),
                        id,
                        paused: node
                            .get("nodePaused")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        busy: worker_entries(node).len() as i64,
                        limits: counts(node.get("workerLimits")),
                        queue: counts(node.get("queueLengths")),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    out
}

/// What the nodes of a `/get-nodes` answer work on now.
pub fn workers(answer: &Value) -> Vec<ProcessorWorker> {
    let Some(map) = answer.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, node) in map {
        let node_id = text(node, "_id").unwrap_or_else(|| key.clone());
        let name = text(node, "nodeName").unwrap_or_else(|| node_id.clone());
        for (worker_key, w) in worker_entries(node) {
            out.push(ProcessorWorker {
                id: text(w, "_id").or_else(|| worker_key.map(str::to_string)),
                node_id: Some(node_id.clone()),
                node: Some(name.clone()),
                file: text(w, "file"),
                percent: float(w, "percentage"),
                fps: float(w, "fps"),
                eta: text(w, "ETA"),
                status: text(w, "status"),
                kind: text(w, "workerType"),
                started_at: time(w, "startTime"),
                // A worker without a job, or a job without a footprint, names none.
                footprint: w.get("job").and_then(|job| text(job, "footprintId")),
                raw: w.clone(),
            });
        }
    }
    out
}

/// The nodes in one line, counts only: `1 node, 0 busy`.
pub fn detail(nodes: &[ProcessorNode]) -> String {
    if nodes.is_empty() {
        return "No nodes".to_string();
    }
    let busy: i64 = nodes.iter().map(|n| n.busy).sum();
    let paused = nodes.iter().filter(|n| n.paused).count();
    let mut parts = vec![
        units::counted(nodes.len() as i64, "node", "nodes"),
        format!("{} busy", units::count(busy)),
    ];
    if paused > 0 {
        parts.push(format!("{} paused", units::count(paused as i64)));
    }
    parts.join(", ")
}

impl Tdarr {
    pub fn new(id: &str, endpoint: Arc<dyn Endpoint>) -> Self {
        Tdarr {
            id: id.to_string(),
            endpoint,
            setup: RwLock::new(None),
            totals: RwLock::new(None),
            queue: RwLock::new(None),
        }
    }

    fn unreadable(&self, what: &'static str, message: impl Into<String>) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: message.into(),
        }
    }

    /// POST a question that only reads, and give the answer's bytes: a record that is not
    /// there is answered with nothing at all.
    async fn ask(&self, path: &str, body: Value) -> Result<Vec<u8>, EngineError> {
        let res = self.endpoint.post(path, &body, Status::Success).await?;
        Ok(res.body)
    }

    /// A question that only reads, its answer as JSON.
    async fn ask_json(
        &self,
        what: &'static str,
        path: &str,
        body: Value,
    ) -> Result<Value, EngineError> {
        let bytes = self.ask(path, body).await?;
        serde_json::from_slice(&bytes).map_err(|e| self.unreadable(what, e.to_string()))
    }

    /// The answer of one of its tables (1 to 6): the first `page_size` files in its own order,
    /// and how many it holds.
    async fn table_answer(&self, table: u8, page_size: u32) -> Result<Value, EngineError> {
        let answer = self
            .ask_json(
                "table",
                TABLES_PATH,
                json!({"data": {
                    "start": 0, "pageSize": page_size, "filters": [], "sorts": [],
                    "opts": {"table": format!("table{table}")}
                }}),
            )
            .await?;
        if answer.get("array").and_then(Value::as_array).is_none() {
            return Err(self.unreadable("table", "the answer has no `array` list"));
        }
        Ok(answer)
    }

    /// Every document of one collection of the record store.
    async fn all(&self, what: &'static str, collection: &str) -> Result<Value, EngineError> {
        let bytes = self
            .ask(
                RECORDS_PATH,
                json!({"data": {"collection": collection, "mode": READ_MODES[0]}}),
            )
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| self.unreadable(what, e.to_string()))
    }

    /// The first `page_size` files of one of its tables (1 to 6: waiting to be transcoded,
    /// transcoded or not in need of it, transcode failed, waiting for a health check, healthy,
    /// health check failed), and how many the table holds.
    pub async fn table(&self, table: u8, page_size: u32) -> Result<TablePage, EngineError> {
        Ok(table_page(&self.table_answer(table, page_size).await?))
    }

    async fn get(&self, what: &'static str, path: &str) -> Result<Value, EngineError> {
        let res = self.endpoint.get(path, Status::Success).await?;
        serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: e.to_string(),
        })
    }
}

/// Numeric Tdarr release components, including its zero-padded patch numbers.
fn release(s: &str) -> Option<[u32; 3]> {
    let mut w = s.split('.');
    let value = [
        w.next()?.parse().ok()?,
        w.next()?.parse().ok()?,
        w.next()?.parse().ok()?,
    ];
    w.next().is_none().then_some(value)
}

/// The newest version of a plugin in a catalog answer (`[[plugin, ...], "Community"]`, or `Local`
/// for the plugins a person installed) that a worker at `server` runs, with the inputs it declares
/// at that version. `None`: the worker does not offer it.
fn newest_plugin(answer: &Value, repo: &str, name: &str, server: &str) -> Option<(String, Value)> {
    let server = release(server)?;
    answer
        .get(0)
        .and_then(Value::as_array)
        .filter(|_| answer.get(1).and_then(Value::as_str) == Some(repo))?
        .iter()
        .filter(|p| p["pluginName"] == name && p["sourceRepo"] == repo)
        .filter(|p| {
            p["requiresVersion"]
                .as_str()
                .is_none_or(|r| release(r).is_some_and(|r| r <= server))
        })
        .filter_map(|p| {
            let v = p["version"].as_str()?;
            Some((release(v)?, v.to_string(), p))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, v, p)| (v, p.get("inputs").cloned().unwrap_or(Value::Null)))
}

/// Validate only the inputs the compiled graph uses, including the installed dropdown choices.
fn check_plugin(answer: &Value, name: &str, mode: &str, server: &str) -> Result<(), String> {
    let start = name == HEALTH_PLUGINS[0];
    let missing =
        || format!("Tdarr needs Community {name} 1.0.0 with the stock health check contract");
    let plugin = answer
        .get(0)
        .and_then(Value::as_array)
        .filter(|_| answer.get(1).and_then(Value::as_str) == Some("Community"))
        .and_then(|items| {
            items.iter().find(|p| {
                p["pluginName"] == name && p["sourceRepo"] == "Community" && p["version"] == "1.0.0"
            })
        })
        .ok_or_else(missing)?;
    let required = plugin["requiresVersion"]
        .as_str()
        .and_then(release)
        .ok_or_else(missing)?;
    if release(server).is_none_or(|v| v < required) {
        return Err(format!(
            "{name} requires Tdarr {}. This worker reports {server}.",
            plugin["requiresVersion"].as_str().unwrap_or_default()
        ));
    }
    let outputs = plugin["outputs"].as_array().ok_or_else(missing)?;
    if plugin["isStartPlugin"] != start || outputs.len() != 1 || outputs[0]["number"] != 1 {
        return Err(missing());
    }
    let inputs = plugin["inputs"].as_array().ok_or_else(missing)?;
    let accepts = |key: &str, value: &str| {
        inputs.iter().any(|p| {
            p["name"] == key
                && p["type"] == "string"
                && p["inputUI"]["options"]
                    .as_array()
                    .is_some_and(|options| options.iter().any(|v| v == value))
        })
    };
    if start {
        // An input node with access checks disabled must never pause a node or require writable media.
        for flag in ["fileAccessChecks", "pauseNodeIfAccessChecksFail"] {
            if !inputs.iter().any(|p| {
                p["name"] == flag
                    && p["type"] == "boolean"
                    && (p["defaultValue"] == "false" || p["defaultValue"] == false)
            }) {
                return Err(missing());
            }
        }
    } else if !matches!(mode, "quick" | "thorough")
        || !accepts("type", mode)
        || !accepts("gpuAcceleration", "none")
    {
        return Err(missing());
    }
    Ok(())
}

#[async_trait]
impl Processor for Tdarr {
    async fn check_health_plugins(&self, mode: &str) -> Result<(), EngineError> {
        let status = self.get("status", STATUS_PATH).await?;
        let version = text(&status, "version").unwrap_or_default();
        for name in HEALTH_PLUGINS {
            let answer = self
                .ask_json(
                    "flow plugins",
                    FLOW_PLUGINS_PATH,
                    json!({"data":{"string":name,"pluginType":"Community"}}),
                )
                .await?;
            check_plugin(&answer, name, mode, &version)
                .map_err(|e| self.unreadable("flow plugins", e))?;
        }
        Ok(())
    }

    async fn flow_plugins(&self, names: &[&str]) -> Result<FlowPlugins, EngineError> {
        let status = self.get("status", STATUS_PATH).await?;
        let server = text(&status, "version").unwrap_or_default();
        let mut versions = std::collections::BTreeMap::new();
        let mut inputs = std::collections::BTreeMap::new();
        for name in names {
            let repo = match *name {
                STEP_PLUGIN => "Local",
                n if native::PLUGINS.contains(&n) => "Community",
                _ => continue,
            };
            let answer = self
                .ask_json(
                    "flow plugins",
                    FLOW_PLUGINS_PATH,
                    json!({"data":{"string":name,"pluginType":repo}}),
                )
                .await?;
            if let Some((v, declared)) = newest_plugin(&answer, repo, name, &server) {
                versions.insert((*name).to_string(), v);
                inputs.insert((*name).to_string(), declared);
            }
        }
        Ok(FlowPlugins {
            server,
            versions,
            inputs,
        })
    }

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
        let status = self.get("status", STATUS_PATH).await?;
        let nodes = nodes(&self.get("nodes", NODES_PATH).await?);
        Ok(ProcessorStatus {
            version: text(&status, "version"),
            detail: detail(&nodes),
            facts: None,
            nodes: Some(nodes),
        })
    }

    /// Tdarr keeps no list of jobs that Singularr reads: what it did to a file is in that
    /// file's own record ([`Processor::file`]).
    async fn runs(&self, _limit: u32) -> Result<Vec<ProcessorRun>, EngineError> {
        Ok(Vec::new())
    }

    async fn workers(&self) -> Result<Vec<ProcessorWorker>, EngineError> {
        Ok(workers(&self.get("nodes", NODES_PATH).await?))
    }

    /// It offers nothing a person chooses from here: what its libraries run is its own
    /// configuration ([`Processor::setup`]).
    fn flows(&self) -> Vec<ProcessorFlow> {
        Vec::new()
    }

    async fn read_setup(&self) -> Result<(), EngineError> {
        let libraries = self.all("libraries", LIBRARIES).await?;
        let flows = self.all("flows", FLOWS).await?;
        // An answer that is no list is not a worker without libraries.
        if !libraries.is_array() || !flows.is_array() {
            return Err(self.unreadable("libraries", "the answer is not a list"));
        }
        // A catalog that does not read says nothing of the step runner: what was seen last stays.
        let step_runner = match self.flow_plugins(&[STEP_PLUGIN]).await {
            Ok(read) => read.versions.get(STEP_PLUGIN).cloned(),
            Err(_) => self.setup().and_then(|s| s.step_runner.clone()),
        };
        let setup = WorkerSetup {
            libraries: self::libraries(&libraries),
            flows: self::flows(&flows),
            documents: SetupDocuments {
                libraries: documents(&libraries).into_iter().cloned().collect(),
                flows: documents(&flows).into_iter().cloned().collect(),
            },
            step_runner,
        };
        *self.setup.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(setup));
        Ok(())
    }

    fn setup(&self) -> Option<Arc<WorkerSetup>> {
        self.setup
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn read_totals(&self) -> Result<(), EngineError> {
        let answer = self.all("statistics", STATISTICS).await?;
        let totals = self::totals(&answer)
            .ok_or_else(|| self.unreadable("statistics", "the answer holds no document"))?;
        *self.totals.write().unwrap_or_else(PoisonError::into_inner) = Some(totals);
        Ok(())
    }

    fn totals(&self) -> Option<WorkerTotals> {
        *self.totals.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// A file by its path, which is its id in Tdarr's records. Tdarr answers a file it has no
    /// record of with an empty body.
    async fn file(&self, path: &str) -> Result<FileAnswer, EngineError> {
        let bytes = self
            .ask(
                RECORDS_PATH,
                json!({"data": {"collection": FILES, "mode": READ_MODES[1], "docID": path}}),
            )
            .await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(FileAnswer::Absent);
        }
        let answer: Value =
            serde_json::from_slice(&bytes).map_err(|e| self.unreadable("file", e.to_string()))?;
        Ok(match file_record(&answer) {
            Some(file) => FileAnswer::Known(file),
            None => FileAnswer::Absent,
        })
    }

    /// A flow or a library by its id, whole. Tdarr answers an id it holds no document of with an
    /// empty body, as it does a file.
    async fn document(&self, kind: DocumentKind, id: &str) -> Result<DocumentAnswer, EngineError> {
        let collection = match kind {
            DocumentKind::Flow => FLOWS,
            DocumentKind::Library => LIBRARIES,
        };
        let bytes = self
            .ask(
                RECORDS_PATH,
                json!({"data": {"collection": collection, "mode": READ_MODES[1], "docID": id}}),
            )
            .await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(DocumentAnswer::Absent);
        }
        let answer: Value = serde_json::from_slice(&bytes)
            .map_err(|e| self.unreadable("document", e.to_string()))?;
        // `null` and an empty document are no document. One of another id, or of another shape,
        // is no answer.
        if answer.is_null() || answer.as_object().is_some_and(|m| m.is_empty()) {
            return Ok(DocumentAnswer::Absent);
        }
        if !answer.is_object() || text(&answer, "_id").as_deref() != Some(id) {
            return Err(self.unreadable("document", "the answer is not the document asked for"));
        }
        Ok(DocumentAnswer::Known(answer))
    }

    async fn reports(&self, footprint: &str) -> Result<Option<Vec<WorkerReport>>, EngineError> {
        let answer = self
            .ask_json(
                "reports",
                REPORTS_PATH,
                json!({"data": {"footprintId": footprint}}),
            )
            .await?;
        if !answer.is_array() {
            return Err(self.unreadable("reports", "the answer is not a list"));
        }
        Ok(Some(reports(&answer)))
    }

    /// The text of a report whose name says its job. Tdarr answers a report it does not have
    /// with 400 and the same shape as a text.
    async fn report(
        &self,
        footprint: &str,
        report: &WorkerReport,
    ) -> Result<Option<ReportText>, EngineError> {
        let Some(job) = report.job.as_deref() else {
            return Ok(None);
        };
        let body =
            json!({"data": {"footprintId": footprint, "jobId": job, "jobFileId": report.id}});
        let res = self
            .endpoint
            .post(REPORT_PATH, &body, Status::Or(&[400]))
            .await?;
        let answer: Value = serde_json::from_slice(&res.body)
            .map_err(|e| self.unreadable("report", e.to_string()))?;
        if !answer.is_object() {
            return Err(self.unreadable("report", "the answer is not an object"));
        }
        Ok(Some(report_text(&answer)))
    }

    async fn read_queue(&self) -> Result<(), EngineError> {
        let answer = self.table_answer(1, QUEUE_SHOWN).await?;
        let files = queue_files(&answer);
        let queue = WorkerQueue {
            total: int(&answer, "totalCount").unwrap_or(files.len() as i64),
            files,
            read_at: Utc::now(),
        };
        *self.queue.write().unwrap_or_else(PoisonError::into_inner) = Some(queue);
        Ok(())
    }

    fn queue(&self) -> Option<WorkerQueue> {
        self.queue
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn resources(&self) -> Result<Option<WorkerResources>, EngineError> {
        let answer = self
            .ask_json("resources", RESOURCES_PATH, json!({"data": {}}))
            .await?;
        if !answer.is_object() {
            return Err(self.unreadable("resources", "the answer is not an object"));
        }
        Ok(Some(resources(&answer)))
    }

    async fn history(&self) -> Result<Option<WorkerHistory>, EngineError> {
        // Tdarr keeps these statistics for Tdarr Pro: a server without it answers 403. That is a
        // history the worker does not offer, not one that could not be read.
        let pro_only = |e: &EngineError| {
            matches!(
                e,
                EngineError::Outbound(OutboundError::Status { status: 403, .. })
            )
        };
        let saved = match self
            .ask_json("space saved", SAVED_PATH, json!({"data": {}}))
            .await
        {
            Ok(v) => v,
            Err(e) if pro_only(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let verdicts = match self
            .ask_json("verdicts", VERDICTS_PATH, json!({"data": {}}))
            .await
        {
            Ok(v) => v,
            Err(e) if pro_only(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        if buckets(&saved).is_none() || buckets(&verdicts).is_none() {
            return Err(self.unreadable("history", "the answer has no `buckets` list"));
        }
        Ok(Some(WorkerHistory {
            saved: saved_history(&saved),
            verdicts: verdict_history(&verdicts),
        }))
    }

    /// One act, in the form [`calls`] declares. Tdarr answers a change it takes with 200, and
    /// one it cannot make (a node that is gone, a worker that did not answer) with 400 and
    /// its words.
    async fn act(&self, act: &WorkerAct) -> Result<Acted, EngineError> {
        let (path, body) = act_body(act);
        let res = self.endpoint.post(path, &body, Status::Or(&[400])).await?;
        if res.status == 400 {
            let words = serde_json::from_slice::<Value>(&res.body)
                .ok()
                .and_then(|v| match v {
                    Value::String(s) => Some(s),
                    other => text(&other, "message").or_else(|| text(&other, "error")),
                })
                .unwrap_or_else(|| res.text());
            return Ok(Acted::Refused(words.trim().to_string()));
        }
        Ok(Acted::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_takes_the_newest_version_this_worker_runs() {
        let answer = json!([[
            {"pluginName": "ffmpegCommandSetVideoEncoder", "sourceRepo": "Community", "version": "1.0.0", "requiresVersion": "2.11.01"},
            {"pluginName": "ffmpegCommandSetVideoEncoder", "sourceRepo": "Community", "version": "2.0.0", "requiresVersion": "3.0.00"},
            {"pluginName": "ffmpegCommandSetVideoEncoder", "sourceRepo": "Community", "version": "3.0.0", "requiresVersion": "9.0.00"},
            {"pluginName": "ffmpegCommandSetVideoEncoder", "sourceRepo": "Local", "version": "5.0.0"},
            {"pluginName": "ffmpegCommandSetVideoEncoderX", "sourceRepo": "Community", "version": "4.0.0"}
        ], "Community"]);
        let name = "ffmpegCommandSetVideoEncoder";
        let version =
            |server: &str| newest_plugin(&answer, "Community", name, server).map(|(v, _)| v);
        assert_eq!(version("3.10.00").as_deref(), Some("2.0.0"));
        assert_eq!(version("2.20.01").as_deref(), Some("1.0.0"));
        assert_eq!(newest_plugin(&answer, "Community", name, "2.0.0"), None);
        assert_eq!(newest_plugin(&answer, "Community", name, "unknown"), None);
        assert_eq!(
            newest_plugin(&json!([[], "Community"]), "Community", name, "3.10.00"),
            None
        );
        assert_eq!(
            newest_plugin(&json!([answer[0], "Local"]), "Community", name, "3.10.00"),
            None
        );
        // A plugin a person installed is found in the local catalog alone, never in the other.
        let local = json!([[
            {"pluginName": STEP_PLUGIN, "sourceRepo": "Local", "version": "1.0.0", "requiresVersion": "2.11.01"},
            {"pluginName": STEP_PLUGIN, "sourceRepo": "Local", "version": "1.10.0", "requiresVersion": "2.11.01"},
            {"pluginName": STEP_PLUGIN, "sourceRepo": "Local", "version": "1.9.0", "requiresVersion": "2.11.01"}
        ], "Local"]);
        assert_eq!(
            newest_plugin(&local, "Local", STEP_PLUGIN, "3.10.00").map(|(v, _)| v),
            Some("1.10.0".to_string())
        );
        assert_eq!(
            newest_plugin(&local, "Community", STEP_PLUGIN, "3.10.00"),
            None
        );
    }

    #[test]
    fn worker_time_and_speed_accept_the_reported_formats() {
        // Milliseconds, seconds, text or a written time.
        let when = Some("2026-11-23T15:01:00Z".parse::<DateTime<Utc>>().unwrap());
        for value in [
            json!(1795446060000_i64),
            json!(1795446060),
            json!("1795446060000"),
            json!("2026-11-23T15:01:00Z"),
        ] {
            assert_eq!(time(&json!({"startTime": value}), "startTime"), when);
        }
        assert_eq!(time(&json!({"startTime": 0}), "startTime"), None);
        assert_eq!(time(&json!({"startTime": "soon"}), "startTime"), None);
        assert_eq!(float(&json!({"fps": "58.5"}), "fps"), Some(58.5));
        assert_eq!(float(&json!({"fps": true}), "fps"), None);
    }
}
