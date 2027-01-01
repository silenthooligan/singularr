//! The processing controller's runs (`.agent/topics/processing-controller.md`, section 8, part P4): one
//! file through one flow version, from its plan to its close.
//!
//! - **Start.** A run is stored `queued` with its plan (`singularr_core::flow::run::plan`), in
//!   its class (`hand`, `rule`, `batch`). A source that an open run holds, Singularr's or a
//!   bridge's, is refused, as `already_staged` is today.
//! - **Queue.** The runs pass ([`RunsJob`], every few seconds) admits queued runs into Tdarr:
//!   `hand` first, then `rule`, then `batch`, first in first out inside a class, at most the
//!   class's limit in Tdarr and at most the node's workers plus one in all (settings). A class or
//!   the whole queue can be paused.
//! - **Stage.** The run folder `<queue root>/<flow key>/<run id>/`: `run.json` (schema 2) first,
//!   then the link to the library file under its own name, so Tdarr never finds the file without
//!   its run.json. Then the act `enqueue` hands the queue path to the flow's library for the
//!   run's root. While `enqueue` is read-only the run stops at staged, with the reason. A run a
//!   person started carries its source's content from the start; a run a rule queued has it read
//!   here, and kept with the run.
//! - **Follow.** Tdarr's record of the queue path, the worker on it (by its footprint), and the
//!   evidence files in the run folder as they appear (`steps/<index>-<kind>.json`, then
//!   `result.json`) move the run and its steps. Tdarr done or not required with `result.json`
//!   ok: handing back (`super::handback` takes it from there), or not needed. Tdarr's error or a
//!   result not ok: failed, with the step and its reason. A record gone with no worker past the
//!   stuck setting: failed, class `lost`.
//! - **Native.** A run of a flow the native form wrote (S3 of #254) is enqueued in its variant's
//!   library, its queue file named `<name>.source` so the graph's output, moved beside it under
//!   `<name>.<container>`, never takes its place. Tdarr's own plugins write no evidence: once
//!   Tdarr is done with the file, Singularr writes `result.json` from the one file the graph
//!   moved into the run folder.
//! - **Close.** The run folder removed (owned roots only), the act `record-remove` for the queue
//!   path, the closing event in the journal with sizes, times and Tdarr's job reports. A failed
//!   run keeps its folder for a retry, for as long as the setting says, then the pass removes it.
//! - **Retry and cancel.** A retry after a failure in Tdarr removes Tdarr's record and hands the
//!   run over again: the toolkit skips the steps its evidence says are done. A cancel uses Tdarr's
//!   `cancel` act when a worker is on the run, then closes it.

use super::controller_acts::{self, ENQUEUE, RECORD_REMOVE, lies_in};
use super::model::{
    CANCELLED, FAILED, HANDING_BACK, IN_TDARR, NOT_NEEDED, QUEUED, Run, STAGED, WAITING, WORKING,
    file_name,
};
use super::store::{self, NewControllerRun, StepRow};
use super::worker_acts;
use crate::core::journal::{Journal, JournalTx, NewEvent, event};
use crate::core::outbox::{self, Act, EnqueueError, Enqueued, Outbox};
use crate::core::runtime::{Cx, Done, Failed, Handler};
use crate::engines::service::EngineSet;
use crate::engines::{EngineError, FileAnswer, Processor, ProcessorWorker};
use crate::settings::Settings;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use singularr_core::flow::compile::{Root, variant_flow_id, variant_library_id};
use singularr_core::flow::run::{self as flow_run, Plan, RunFile, Source};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The queue classes, in the order their runs reach Tdarr.
pub const CLASSES: [&str; 3] = ["hand", "rule", "batch"];
pub const HAND: &str = "hand";
/// The class of a run a processing rule started.
pub const RULE: &str = "rule";

/// The runs pass: its handler in the runtime and its schedule.
pub const KIND: &str = "processing.runs";
pub const JOB: &str = "singularr:processing-runs";
/// How often the runs pass looks at the queue and at what Tdarr does with the runs.
pub const EVERY: std::time::Duration = std::time::Duration::from_secs(15);

/// The journal's kinds of a controller run: it started (queued), it moved (staged, handed to
/// Tdarr, handing back, retried), it closed.
pub const STARTED: &str = "processing_run_started";
pub const CHANGED: &str = "processing_run_changed";
pub const CLOSED: &str = "processing_run_closed";

/// The settings of the queue: each class's limit in Tdarr, the limit in all (0: the node's
/// workers plus one), whether the queue or a class is paused, and how long a failed run keeps its
/// folder for a retry.
pub const LIMIT_HAND: &str = "jobs.processing.limitHand";
pub const LIMIT_RULE: &str = "jobs.processing.limitRule";
pub const LIMIT_BATCH: &str = "jobs.processing.limitBatch";
pub const LIMIT_ALL: &str = "jobs.processing.limitAll";
pub const PAUSED: &str = "jobs.processing.paused";
pub const PAUSED_HAND: &str = "jobs.processing.pausedHand";
pub const PAUSED_RULE: &str = "jobs.processing.pausedRule";
pub const PAUSED_BATCH: &str = "jobs.processing.pausedBatch";
pub const KEEP_FAILED: &str = "jobs.processing.keepFailed";
/// The defaults of section 8: 2 by hand, 3 by rule, 2 by batch.
pub const LIMIT_DEFAULTS: [u64; 3] = [2, 3, 2];
pub const KEEP_FAILED_DEFAULT: u64 = 7 * 86_400;

/// Where the toolkit's versions are, read-only (`SINGULARR_TOOLKIT`): `current` names the version
/// a run is staged with.
pub const TOOLKIT_ENV: &str = "SINGULARR_TOOLKIT";
pub const TOOLKIT_DEFAULT: &str = "/toolkit";

/// Why a run stops at staged while Tdarr's `enqueue` is read-only (copy rule 10).
pub const NEEDS_ENQUEUE: &str = "Needs write access to Tdarr";

/// Why a retry, or a retry's record removal, waits: a Tdarr worker is on the run's file, and
/// queueing it again would put a second worker on it.
pub const WORKER_ON_FILE: &str = "A worker is on the file";

/// The classes of a failure.
pub const LOST: &str = "lost";
pub const STEP: &str = "step";
pub const TDARR: &str = "tdarr";
pub const STAGE: &str = "stage";
pub const ENQUEUE_FAILED: &str = "enqueue";
/// A place a pass left half done: the run waits for a person.
pub const PLACE: &str = "place";

/// The queue as its settings say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueSettings {
    pub hand: u64,
    pub rule: u64,
    pub batch: u64,
    /// The limit in all. 0: the node's workers plus one.
    pub all: u64,
    pub paused: bool,
    pub paused_hand: bool,
    pub paused_rule: bool,
    pub paused_batch: bool,
}

impl QueueSettings {
    pub fn of(settings: &Settings) -> QueueSettings {
        let int = |key: &str, default: u64| settings.value(key).as_u64().unwrap_or(default);
        let flag = |key: &str| settings.value(key).as_bool().unwrap_or(false);
        QueueSettings {
            hand: int(LIMIT_HAND, LIMIT_DEFAULTS[0]),
            rule: int(LIMIT_RULE, LIMIT_DEFAULTS[1]),
            batch: int(LIMIT_BATCH, LIMIT_DEFAULTS[2]),
            all: int(LIMIT_ALL, 0),
            paused: flag(PAUSED),
            paused_hand: flag(PAUSED_HAND),
            paused_rule: flag(PAUSED_RULE),
            paused_batch: flag(PAUSED_BATCH),
        }
    }

    /// A class's limit in Tdarr.
    pub fn limit(&self, class: &str) -> u64 {
        match class {
            "hand" => self.hand,
            "rule" => self.rule,
            _ => self.batch,
        }
    }

    /// A class is paused, or the whole queue.
    pub fn paused(&self, class: &str) -> bool {
        self.paused
            || match class {
                "hand" => self.paused_hand,
                "rule" => self.paused_rule,
                _ => self.paused_batch,
            }
    }

    /// The limit in all: the setting, else the node's workers plus one.
    pub fn in_all(&self, workers: u64) -> u64 {
        if self.all > 0 {
            self.all
        } else {
            workers.max(1) + 1
        }
    }
}

pub(crate) fn held_for_flow(r: &Run) -> bool {
    r.state == STAGED
        && r.act_id.is_none()
        && r.cancel_asked_at.is_none()
        && matches!(
            r.detail.as_deref(),
            Some(super::controller::CHANGED | super::controller::UNCHECKED)
        )
}

/// Which queued runs go to Tdarr now, by id, in the order they go: `hand`, `rule`, `batch`, the
/// oldest first in each, while their class is under its limit and not paused and all of them are
/// under the limit in all. `open` is the controller's open runs in queue order.
pub fn admit(open: &[Run], q: &QueueSettings, workers: u64) -> Vec<String> {
    admit_ready(open, q, workers, &[])
}

/// A held flow uses no worker slot. Once the flow matches again, the run competes
/// for the same slots as a new run, in its original queue order.
fn admit_ready(open: &[Run], q: &QueueSettings, workers: u64, ready: &[String]) -> Vec<String> {
    let in_tdarr = |r: &Run| IN_TDARR.contains(&r.state.as_str()) && !held_for_flow(r);
    let all = q.in_all(workers);
    let mut total = open.iter().filter(|r| in_tdarr(r)).count() as u64;
    let mut out = Vec::new();
    for class in CLASSES {
        if q.paused(class) {
            continue;
        }
        let of_class = |r: &&Run| r.class.as_deref() == Some(class);
        let held = open.iter().filter(of_class).filter(|r| in_tdarr(r)).count() as u64;
        let room = q.limit(class).saturating_sub(held) as usize;
        for r in open
            .iter()
            .filter(of_class)
            .filter(|r| r.state == QUEUED || (held_for_flow(r) && ready.contains(&r.id)))
            .take(room)
        {
            if total >= all {
                break;
            }
            out.push(r.id.clone());
            total += 1;
        }
    }
    out
}

/// The queue root a file is staged under: of the roots the flow serves that lie on the file's own
/// dataset (`same_dataset`), the one whose path shares the longest leading folders with the
/// file's: the hand-back is then a rename. `None` when the flow serves no root on its dataset.
pub fn root_for<'r>(
    path: &str,
    roots: &'r [Root],
    served: &[String],
    same_dataset: impl Fn(&Root) -> bool,
) -> Option<&'r Root> {
    let segments = |p: &str| -> Vec<String> {
        p.split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let file = segments(path);
    roots
        .iter()
        .filter(|r| served.contains(&r.id) && same_dataset(r))
        .map(|r| {
            let shared = segments(&r.path)
                .iter()
                .zip(&file)
                .take_while(|(a, b)| a == b)
                .count();
            (shared, r)
        })
        .max_by_key(|(shared, _)| *shared)
        .map(|(_, r)| r)
}

/// Whether two paths lie on one dataset: the same device, as this process sees them (bind mounts
/// of one dataset share it). False when either cannot be read.
pub fn same_dataset(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

/// The recycle folder of a run whose output's `place` moves its source: `_discard/<day>/recycle`
/// beside the queue root, never under it (the toolkit adds the run id). `None` for a root with no
/// folder above it.
pub fn recycle_of(root_path: &str, day: DateTime<Utc>) -> Option<String> {
    let parent = Path::new(root_path.trim_end_matches('/')).parent()?;
    let parent = parent.to_str().filter(|p| *p != "/" && !p.is_empty())?;
    Some(format!(
        "{parent}/_discard/{}/recycle",
        day.format("%Y%m%d")
    ))
}

/// A new run id in the ledger's form: the time now and eight hex digits of a random id.
pub fn new_run_id(now: DateTime<Utc>) -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    flow_run::run_id(&now.format("%Y%m%dT%H%M%SZ").to_string(), &hex[..8])
}

/// The version `current` names in the toolkit's folder, when the folder can be read.
pub fn toolkit_current(folder: &Path) -> Option<String> {
    let target = std::fs::read_link(folder.join("current")).ok()?;
    let name = target.file_name()?.to_str()?.to_string();
    let plain = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    (plain && folder.join(&name).is_dir()).then_some(name)
}

/// The toolkit's folder as the environment names it.
pub fn toolkit_folder() -> PathBuf {
    std::env::var_os(TOOLKIT_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(TOOLKIT_DEFAULT))
}

/// A source's fingerprint as the ledger takes it: `sha256:` and the SHA-256 of its size in
/// decimal, then its sixteen sample blocks (`flow_run::sample_offsets`).
pub fn fingerprint(path: &Path, size: u64) -> std::io::Result<String> {
    fingerprint_file(&std::fs::File::open(path)?, size)
}

pub(crate) fn fingerprint_file(mut file: &std::fs::File, size: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let before = file.metadata()?;
    if !before.is_file() || before.len() != size {
        return Err(std::io::Error::other("File size or type changed"));
    }
    let mut hash = Sha256::new();
    hash.update(size.to_string().as_bytes());
    let mut buf = vec![0u8; flow_run::SAMPLE_BLOCK as usize];
    for (at, len) in flow_run::sample_offsets(size) {
        file.seek(SeekFrom::Start(at))?;
        let mut left = len;
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let got = file.read(&mut buf[..want])?;
            if got == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
            }
            hash.update(&buf[..got]);
            left -= got as u64;
        }
    }
    let after = file.metadata()?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        return Err(std::io::Error::other(
            "File changed during fingerprint read",
        ));
    }
    Ok(format!("sha256:{}", hex::encode(hash.finalize())))
}

pub async fn source_print(path: &str, size: i64) -> std::io::Result<String> {
    let path = PathBuf::from(path);
    let size = u64::try_from(size).map_err(std::io::Error::other)?;
    tokio::task::spawn_blocking(move || fingerprint(&path, size))
        .await
        .map_err(std::io::Error::other)?
}

/// What a run is started with: its plan and everything `run.json` says beside it.
#[derive(Debug, Clone)]
pub struct Ask<'a> {
    /// The worker it is handed to.
    pub service: &'a str,
    pub flow_key: &'a str,
    pub flow_name: &'a str,
    pub flow_version: i32,
    pub steps_hash: &'a str,
    pub class: &'a str,
    /// Keep a manual conversion in its own folder after verification.
    pub trial: Option<&'a crate::catalog::store::TrialSource>,
    pub plan: &'a Plan,
    /// The settings the person chose, as asked.
    pub chosen: &'a Value,
    pub source_path: &'a str,
    pub source_size: i64,
    pub planned_print: Option<&'a str>,
    pub root: &'a Root,
    pub title_id: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    /// The manager's ids, for `run.json`'s `manager`.
    pub manager: Option<Value>,
    pub original_language: Option<&'a str>,
    pub actor: &'a str,
}

/// The extension of a native run's queue file ([`singularr_core::flow::native::INPUT_EXTENSION`]).
pub const NATIVE_INPUT: &str = singularr_core::flow::native::INPUT_EXTENSION;

/// The containers Tdarr's Set container gives generated timestamps (`-fflags +genpts`), by the
/// container Tdarr reads from the queue file's extension.
pub const GENPTS_CONTAINERS: [&str; 4] = singularr_core::flow::native::GENPTS_CONTAINERS;

/// The queue file's name of a native run for a library file's name: its stem, then
/// [`NATIVE_INPUT`], so the output moved beside it as `<stem>.<container>` never replaces it. A
/// source whose container Set container gives timestamps keeps its own name: Tdarr reads the
/// container from it, and no output container is one of them.
pub fn native_queue_name(file: &str) -> String {
    let stem = match file.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && GENPTS_CONTAINERS
                    .iter()
                    .any(|c| ext.eq_ignore_ascii_case(c)) =>
        {
            return file.to_string();
        }
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file,
    };
    format!("{stem}.{NATIVE_INPUT}")
}

/// The container a native run's output is made in, by its stored plan: its Container step's
/// format, else Matroska.
pub fn native_container(plan: &Value) -> String {
    plan["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["kind"] == "container")
        .and_then(|s| s["settings"]["format"].as_str())
        .unwrap_or("mkv")
        .to_string()
}

/// Where the graph moves a native run's output: beside the queue file, its stem with the
/// output's container. `None` where that would be the queue file itself.
pub fn native_output(input: &Path, container: &str) -> Option<PathBuf> {
    if !matches!(container, "mp4" | "mkv") {
        return None;
    }
    let stem = input.file_stem()?.to_str()?;
    let out = input.with_file_name(format!("{stem}.{container}"));
    (out != input).then_some(out)
}

/// The file whose Tdarr record says whether Tdarr is done with a native run while its record of
/// the queue file is gone or not finished: the output the graph moved beside it. Tdarr keys a
/// transcoded file by its output once the flow ends. `None` while no output is there (Tdarr not
/// done, or a retry's attempt cleared).
pub fn native_record_path(input: &Path, container: &str) -> Option<String> {
    native_output(input, container)
        .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
        .and_then(|p| p.to_str().map(str::to_string))
}

/// The file whose Tdarr record answers the enqueue of a native run when Tdarr holds no record of
/// its queue file: a short flow can end, and Tdarr key the file by its output, before the
/// enqueue's first read. `None` for a plan of the step runner, and while no output is there.
pub fn native_enqueue_record(plan: Option<&Value>, path: &str) -> Option<String> {
    let plan = plan.filter(|p| native_plan(p))?;
    native_record_path(Path::new(path), &native_container(plan))
}

/// Remove a native run's last attempt from its folder: its result.json and the output the graph
/// moved there. A retry runs from the first node again, and is judged by what it makes alone.
fn clear_native_attempt(folder: &Path, input: &Path, container: &str) -> std::io::Result<()> {
    let output = native_output(input, container)
        .filter(|p| p.parent() == Some(folder))
        .ok_or_else(|| std::io::Error::other("Invalid native output path"))?;
    for path in [
        output,
        folder.join("result.json"),
        folder.join(".result.json.part"),
    ] {
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

/// Resolve the run against the configured root. Work only through the pinned directory
/// handle, even if a directory gets replaced while the worker is finishing.
pub(super) async fn native_job<T: Send + 'static>(
    roots: &[Root],
    run: &Run,
    work: impl FnOnce(&Path, &Path) -> std::io::Result<T> + Send + 'static,
) -> Result<T, String> {
    let invalid = "The native run folder does not match its queue root";
    let (Some(flow), Some(folder), Some(queue)) = (&run.flow_key, &run.run_folder, &run.queue_path)
    else {
        return Err(invalid.into());
    };
    let root = roots
        .iter()
        .find(|r| {
            Some(&r.id) == run.root.as_ref()
                && Path::new(folder) == Path::new(&r.path).join(flow).join(&run.job_id)
        })
        .ok_or(invalid)?;
    let file = Path::new(queue).file_name().ok_or(invalid)?.to_owned();
    if Path::new(queue) != Path::new(folder).join(&file) {
        return Err(invalid.into());
    }
    let (root, flow, job) = (PathBuf::from(&root.path), flow.clone(), run.job_id.clone());
    tokio::task::spawn_blocking(move || {
        singularr_platform::queue_directory::with_job(&root, &flow, &job, |dir| {
            work(dir, &dir.join(file))
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// Where a run goes in Tdarr: its flow's and its library's ids, its queue file's name in the run
/// folder, and its variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueuedIn {
    pub flow: String,
    pub library: String,
    pub queue_name: String,
    pub variant: Option<String>,
}

/// Where a run of the flow `key` at the root `root` goes: a native run in its plan's variant's
/// flow and library, under a queue name the output never takes; any other in the flow's own,
/// under the file's name.
pub fn enqueued_in(
    key: &str,
    root: &str,
    variant: Option<&str>,
    native: bool,
    file: &str,
) -> EnqueuedIn {
    let variant = variant.filter(|_| native);
    EnqueuedIn {
        flow: variant_flow_id(key, variant),
        library: variant_library_id(key, variant, root),
        queue_name: if native {
            native_queue_name(file)
        } else {
            file.to_string()
        },
        variant: variant.map(str::to_string),
    }
}

/// The stored plan is of a native run ([`Plan::native`]).
pub fn native_plan(plan: &Value) -> bool {
    plan[FRAME]["native"] == true
}

/// Recheck a resolved plan, including plans saved before the launcher
/// restriction was enforced. Native runs use Tdarr's own audio plugins, and the step runner adds
/// the track itself.
pub fn launcher_audio_issue(plan: &Plan, native: bool) -> Option<&'static str> {
    (!native
        && !plan.runner
        && plan.steps.iter().any(|s| {
            s.kind == singularr_core::flow::StepKind::Audio
                && s.settings["codec"] == "copy"
                && !s.settings["compat"].is_null()
        }))
    .then_some(
        "Copied audio with a compatibility track needs native Tdarr plugins or the step runner.",
    )
}

/// How a start ended.
#[derive(Debug, Clone)]
pub enum Started {
    SourceChanged,
    /// A pending or newer application changed the graph after the plan was read.
    GraphChanged,
    /// Stored queued.
    Queued(Box<Run>),
    /// An open run holds the source already: Singularr's (`run`) or a service's.
    Held {
        run: Option<String>,
        by: String,
    },
}

/// The run folder of a run: `<queue root>/<flow key>/<run id>`.
pub fn run_folder(root: &Root, key: &str, run: &str) -> String {
    format!("{}/{key}/{run}", root.path.trim_end_matches('/'))
}

/// Store a run queued, with its event. A source an open run holds is refused: the controller's
/// own (the partial unique index decides a race), and a service's the table holds.
pub async fn start(pool: &PgPool, journal: &Journal, a: &Ask<'_>) -> Result<Started, sqlx::Error> {
    if let Some(open) = store::open_of_any_source(pool, a.source_path)
        .await?
        .into_iter()
        .next()
    {
        return Ok(Started::Held {
            run: Some(open.id.clone()),
            by: open.integration.clone(),
        });
    }
    let Ok(content) = source_content(a).await else {
        return Ok(Started::SourceChanged);
    };
    let mut tx = journal.begin(pool).await?;
    let started = queue_in(&mut tx, pool, a, content).await?;
    if matches!(started, Started::Queued(_)) {
        tx.commit().await?;
    }
    Ok(started)
}

/// A run's source is not the file planned, changed while it was read, or cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceChanged;

/// The source as a run is stored with it, read before the run's transaction: its content, or
/// `None` for a flow that only checks.
pub async fn source_content(
    a: &Ask<'_>,
) -> Result<Option<singularr_platform::placement::Content>, SourceChanged> {
    if a.plan.output.to == singularr_core::flow::To::CheckOnly {
        return Ok(None);
    }
    let Some(sample) = a.planned_print else {
        return Err(SourceChanged);
    };
    content_of(a.source_path, a.source_size, sample)
        .await
        .map(Some)
}

/// The whole content of a source whose sampled print is still `sample`: read once, and refused
/// when the file changed while it was read.
async fn content_of(
    path: &str,
    size: i64,
    sample: &str,
) -> Result<singularr_platform::placement::Content, SourceChanged> {
    let path = PathBuf::from(path);
    let sample = sample.to_owned();
    let checked = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        use singularr_platform::placement::{Content, same_version};
        use std::io::Seek;
        let mut opened = std::fs::File::open(&path)?;
        let initial = opened.metadata()?;
        let size = u64::try_from(size).map_err(std::io::Error::other)?;
        if fingerprint_file(&opened, size)? != sample {
            return Ok(None);
        }
        opened.rewind()?;
        let content = Content::read(&opened)?;
        Ok((same_version(&initial, &opened.metadata()?)?
            && same_version(&initial, &std::fs::metadata(path)?)?)
        .then_some(content))
    })
    .await;
    match checked {
        Ok(Ok(Some(content))) => Ok(content),
        _ => Err(SourceChanged),
    }
}

/// The grants a run's hand-back needs, as Process asks them of its caller before it creates work:
/// the manager's `import-file`, and for Radarr with steps after the import its `edit`; the change
/// of a library's files where Singularr manages it. None for a flow that only checks. `Err` names
/// what the plan lacks.
pub fn handback_acts<'a>(
    plan: &Plan,
    manager: Option<&'a Value>,
) -> Result<Vec<crate::core::model::Need<'a>>, &'static str> {
    use crate::core::model::{Area, Need};
    if plan.output.to == singularr_core::flow::To::CheckOnly {
        return Ok(Vec::new());
    }
    let manager = manager.ok_or("The plan has no manager.")?;
    if manager["type"] == super::handback::LIBRARY {
        return Ok(vec![super::handback::LIBRARY_NEED]);
    }
    let id = manager["integration"]
        .as_str()
        .ok_or("The plan has no manager integration.")?;
    let act = |action| Need::act(Area::Processing, id, action);
    let mut acts = vec![act(crate::engines::arr::IMPORT_FILE)];
    if manager["type"] == "radarr" && !plan.output.after.is_empty() {
        acts.push(act(crate::engines::arr::EDIT));
    }
    Ok(acts)
}

/// Store a run queued with its event in the caller's transaction, its source read before
/// ([`source_content`]). The caller commits a run [`Started::Queued`] and nothing else.
pub async fn queue_in(
    tx: &mut JournalTx,
    pool: &PgPool,
    a: &Ask<'_>,
    content: Option<singularr_platform::placement::Content>,
) -> Result<Started, sqlx::Error> {
    queue_source(tx, pool, a, content, None).await
}

pub(crate) async fn queue_source(
    tx: &mut JournalTx,
    pool: &PgPool,
    a: &Ask<'_>,
    content: Option<singularr_platform::placement::Content>,
    recording: Option<(&crate::homemovies::facts::Recording, i64)>,
) -> Result<Started, sqlx::Error> {
    if a.trial.is_some()
        && (a.class != HAND
            || !(a.plan.native || a.plan.runner)
            || a.plan.output.to == singularr_core::flow::To::CheckOnly
            || placement_plan_issue(a.plan).is_some())
    {
        return Err(sqlx::Error::Protocol(
            "A trial needs a manual conversion with verification, made without a launcher.".into(),
        ));
    }
    let run = new_run_id(Utc::now());
    let id = super::model::run_id(a.service, &run);
    let folder = run_folder(a.root, a.flow_key, &run);
    let file = file_name(a.source_path);
    let at = enqueued_in(
        a.flow_key,
        &a.root.id,
        a.plan.variant.as_deref(),
        a.plan.native,
        file,
    );
    let queue_path = format!("{folder}/{}", at.queue_name);
    let variant = at.variant.as_deref();
    // The plan as stored carries what the stage writes into run.json beside it: the manager's
    // ids, the title's original language, the steps hash.
    let mut plan = serde_json::to_value(a.plan).unwrap_or(Value::Null);
    plan[FRAME] = json!({"manager": a.manager, "original_language": a.original_language,
                         "source_fingerprint": a.planned_print, "source_content": content, "steps_hash": a.steps_hash,
                         "native": a.plan.native});
    if let Some(id) = a.title_id
        && let Some(title) = sqlx::query_scalar::<_, String>(
            "SELECT kind || '-' || tmdb_id::text FROM titles WHERE id = $1 AND tmdb_id > 0",
        )
        .bind(id)
        .fetch_optional(tx.conn())
        .await?
    {
        plan[FRAME]["protection_title"] = json!(title);
    }
    if let Some((recording, apply)) = recording {
        if !store::same_worker_apply(tx.conn(), a.flow_key, a.flow_version, a.service, apply)
            .await?
        {
            return Ok(Started::GraphChanged);
        }
        plan[FRAME]["recording"] = json!(recording);
        plan[FRAME]["recording_apply"] = json!(apply);
    }
    if let Some(source) = a.trial {
        plan[FRAME]["trial_source"] = json!(source);
    }
    if a.plan.output.to == singularr_core::flow::To::CheckOnly {
        store::lock_flow(tx.conn(), a.flow_key).await?;
        if !store::stock_graph_current(tx.conn(), a.flow_key, a.service, a.steps_hash).await? {
            return Ok(Started::GraphChanged);
        }
    }
    let stored = store::insert_controller_run(
        tx.conn(),
        &NewControllerRun {
            id: &id,
            integration: a.service,
            job_id: &run,
            flow: &at.flow,
            flow_key: a.flow_key,
            flow_name: a.flow_name,
            flow_version: a.flow_version,
            class: a.class,
            trial: a.trial.is_some(),
            plan: &plan,
            chosen: a.chosen,
            source_path: a.source_path,
            source_size: a.source_size,
            title_id: a.title_id,
            season: a.season,
            episode: a.episode,
            requested_by: a.actor,
            root: &a.root.id,
            library: &at.library,
            run_folder: &folder,
            queue_path: &queue_path,
            variant,
        },
    )
    .await?;
    if !stored {
        let open = store::open_of_any_source(pool, a.source_path).await?;
        return Ok(Started::Held {
            run: open.first().map(|r| r.id.clone()),
            by: open
                .first()
                .map(|r| r.integration.clone())
                .unwrap_or_else(|| a.service.to_string()),
        });
    }
    let steps: Vec<(i32, String)> = a
        .plan
        .steps
        .iter()
        .map(|s| (s.index as i32, s.kind.id().to_string()))
        .collect();
    store::put_steps(tx.conn(), &id, &steps).await?;
    let Some(row) = store::run_for_update(tx.conn(), &id).await? else {
        return Err(sqlx::Error::RowNotFound);
    };
    tx.append_one(run_event(
        STARTED,
        &row,
        a.actor,
        json!({"steps_hash": a.steps_hash}),
    ))
    .await?;
    Ok(Started::Queued(Box::new(row)))
}

/// The member of a stored plan that holds what run.json says beside the plan.
pub const FRAME: &str = "frame";

/// A saved plan can predate the guarded writer and its verification requirement.
pub fn placement_plan_issue(plan: &Plan) -> Option<&'static str> {
    use singularr_core::flow::StepKind;
    if plan.steps.iter().any(|step| step.kind == StepKind::Place) {
        Some("Reapply this processing flow and start a new plan for the placement worker.")
    } else if plan.output.to != singularr_core::flow::To::CheckOnly
        && !plan.steps.iter().any(|step| step.kind == StepKind::Verify)
    {
        Some("Add a Verify step, reapply this flow, and start a new plan.")
    } else {
        None
    }
}

/// A journal event of a run: on its title when it has one, else on the run.
pub fn run_event(kind: &str, run: &Run, actor: &str, extra: Value) -> NewEvent {
    if run.recording {
        return event(
            kind,
            "recording_run",
            &run.id,
            actor,
            json!({
                "run":run.id,"service":run.integration,"state":run.state,"recording":true
            }),
        );
    }
    let mut body = json!({
        "run": run.id,
        "service": run.integration,
        "flow": run.flow_key,
        "flow_name": run.flow_name,
        "version": run.flow_version,
        "class": run.class,
        "state": run.state,
        "file": run.source_path.as_deref().map(file_name),
        "title_id": run.title_id,
        "detail": run.detail,
        "failure": run.failure,
        "step": run.failed_step,
    });
    if let (Some(map), Some(more)) = (body.as_object_mut(), extra.as_object()) {
        for (k, v) in more {
            map.insert(k.clone(), v.clone());
        }
    }
    if run.trial {
        body["trial"] = json!(true);
    }
    match run.title_id {
        Some(id) => event(kind, "title", id, actor, body),
        None => event(kind, "processing_run", &run.id, actor, body),
    }
}

/// Everything the runs pass needs.
#[derive(Clone)]
pub struct RunsDeps {
    pub pool: PgPool,
    pub journal: Journal,
    pub engines: Arc<EngineSet>,
    pub settings: Arc<Settings>,
    /// The processing controller's flows folder: its controller file names the queue roots.
    pub flows: Option<String>,
    /// The integrations' sync runs: off, no act goes out.
    pub sync: bool,
}

impl RunsDeps {
    /// The runs pass's needs, from the processing passes': it runs with the sync, as they do.
    pub fn of(p: &super::service::ProcessingDeps) -> RunsDeps {
        RunsDeps {
            pool: p.pool.clone(),
            journal: p.journal.clone(),
            engines: p.engines.clone(),
            settings: p.settings.clone(),
            flows: p.flows.clone(),
            sync: true,
        }
    }

    pub(crate) fn outbox(&self) -> Outbox {
        crate::lifecycle::jobs::outbox(&self.pool, &self.journal, &self.engines, self.sync)
    }

    /// The processing setup in force: the controller file's, with the settings' queue roots and
    /// library template where it names none (`flows::setup`).
    pub(crate) async fn controller(&self) -> Option<singularr_core::flow::compile::Controller> {
        super::flows::setup(self.flows.as_deref(), &self.settings, false)
            .await
            .controller
            .clone()
    }

    /// The queue roots in force: the controller file's, or the settings'.
    pub(crate) async fn roots(&self) -> Vec<Root> {
        self.controller().await.map(|c| c.roots).unwrap_or_default()
    }
}

/// What a pass did, for the Jobs page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassDone {
    pub staged: usize,
    pub handed: usize,
    pub moved: usize,
    pub closed: usize,
    pub cleared: usize,
}

/// The read-only error a pass ends with.
fn db(e: sqlx::Error) -> String {
    e.to_string()
}

/// One pass of the controller's runs over one worker: admit and stage what the queue lets go, hand
/// staged runs to Tdarr (a paused class waits), follow the runs in Tdarr, and close what a close
/// left behind. While the workspace is held after a restore the pass does nothing: no run starts,
/// none is handed over or back, no original is released, and the worker is not called.
pub async fn pass(deps: &RunsDeps, processor: &Arc<dyn Processor>) -> Result<PassDone, String> {
    let mut done = PassDone::default();
    if crate::core::hold::held(&deps.pool)
        .await
        .map_err(db)?
        .is_some()
    {
        return Ok(done);
    }
    let open: Vec<Run> = store::controller_open(&deps.pool)
        .await
        .map_err(db)?
        .into_iter()
        .filter(|r| r.integration == processor.id())
        .collect();
    let q = QueueSettings::of(&deps.settings);
    let workers = match processor.status().await {
        Ok(s) => s
            .nodes
            .unwrap_or_default()
            .iter()
            .map(|n| (n.limits.transcode_gpu + n.limits.transcode_cpu).max(0) as u64)
            .sum(),
        Err(_) => 1,
    };
    let roots = deps.roots().await;
    let mut ready = Vec::new();
    for held in open
        .iter()
        .filter(|r| held_for_flow(r) && !q.paused(r.class.as_deref().unwrap_or(HAND)))
    {
        match super::controller::flow_hold(&deps.pool, processor, held)
            .await
            .map_err(db)?
        {
            Some(why) => store::flow_hold_detail(&deps.pool, held, why)
                .await
                .map_err(db)?,
            None => ready.push(held.id.clone()),
        }
    }
    let admitted = admit_ready(&open, &q, workers, &ready);
    for id in &admitted {
        let Some(run) = open.iter().find(|r| &r.id == id && r.state == QUEUED) else {
            continue;
        };
        match Box::pin(stage(deps, run, &roots)).await {
            Ok(true) => done.staged += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!(run = %id, error = %e, "a run could not be staged"),
        }
    }
    // Staged runs with no act on its way go to Tdarr: just staged, waiting for write access, or a
    // retry whose record goes first. A paused class waits; a cancel asked waits for nothing more.
    for run in store::controller_open(&deps.pool).await.map_err(db)? {
        if run.integration != processor.id() || run.state != STAGED {
            continue;
        }
        if let Some(id) = run.act_id {
            // Tdarr can acknowledge an enqueue before its file record becomes readable.
            // Adopt the original queue entry when seen, including after the reads timed out.
            if let Some(act) = outbox::act(&deps.pool, id).await.map_err(db)?
                && act.action == ENQUEUE
                && act.state == outbox::UNKNOWN
                && act.request["run"].as_str() == Some(run.id.as_str())
            {
                deps.outbox()
                    .confirm(id, act.attempts, outbox::READS)
                    .await?;
            }
            continue;
        }
        if run.cancel_asked_at.is_some() || q.paused(run.class.as_deref().unwrap_or(HAND)) {
            continue;
        }
        if held_for_flow(&run) && !admitted.contains(&run.id) {
            continue;
        }
        match Box::pin(hand_over(deps, &run)).await {
            Ok(true) => done.handed += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!(run = %run.id, error = %e, "a run was not handed to Tdarr"),
        }
    }
    // The runs in Tdarr, and the ones a cancel waits on with no act on its way.
    let in_tdarr: Vec<Run> = store::controller_open(&deps.pool)
        .await
        .map_err(db)?
        .into_iter()
        .filter(|r| {
            r.integration == processor.id()
                && (r.state == WAITING
                    || r.state == WORKING
                    || (r.cancel_asked_at.is_some()
                        && r.act_id.is_none()
                        && !(r.trial && r.state == super::model::VERIFYING)))
        })
        .collect();
    // Tdarr's worker list unread leaves the runs in Tdarr as they are until the next pass. The
    // hand-back pass and the sweep go on whatever Tdarr answers: an earlier import's withdrawal
    // never waits on the worker (review r4 12).
    if !in_tdarr.is_empty() {
        match processor.workers().await {
            Ok(workers) => {
                for run in &in_tdarr {
                    match follow(deps, processor, run, &workers).await {
                        Ok(Moved::Closed) => done.closed += 1,
                        Ok(Moved::Yes) => done.moved += 1,
                        Ok(Moved::No) => {}
                        Err(e) => {
                            tracing::warn!(run = %run.id, error = %e, "a run was not followed")
                        }
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "Tdarr's workers were not read"),
        }
    }
    // The runs Tdarr finished: their output handed back (part P5).
    // Keep the nested verification and placement futures off the runner's stack.
    done.moved += Box::pin(super::handback::pass(deps, processor.id())).await?;
    done.cleared = sweep(deps).await.map_err(db)?;
    // The originals the placement worker keeps, released once the owner's retention passed.
    if let Err(e) = super::handback::release_retained(deps).await {
        tracing::warn!(error = %e, "retained originals were not released");
    }
    Ok(done)
}

/// The role a run's class stands for, as run.json's `requested_by` names it: a person's run is the
/// owner's, a rule's and a batch's are theirs. Never an address.
pub fn requester(class: Option<&str>, actor: Option<&str>) -> &'static str {
    if actor.is_some_and(|actor| actor.starts_with("key:")) {
        return "key";
    }
    match class {
        Some("rule") => "rule",
        Some("batch") => "batch",
        _ => "owner",
    }
}

/// A run that cannot be staged fails, with why, so it holds no slot of its class.
async fn fail_stage(deps: &RunsDeps, run: &Run, why: &str) -> Result<(), String> {
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    if let Some(failed) = store::fail_run(tx.conn(), &run.id, None, STAGE, why)
        .await
        .map_err(db)?
    {
        tx.append_one(run_event(CLOSED, &failed, "sync", json!({})))
            .await
            .map_err(db)?;
    }
    tx.commit().await.map_err(db)?;
    Ok(())
}

/// Make a run's folder and write its run.json and its link: run.json first, so Tdarr never finds
/// the file without it. The run is staged before anything is written, so a cancel meanwhile finds
/// it staged and its close removes what was written; a run no longer queued is left as it is. A
/// folder that is there already (a retry) keeps what it holds: the toolkit skips the steps done.
/// A run that cannot be staged fails with why. Answers whether it was staged.
pub async fn stage(deps: &RunsDeps, run: &Run, roots: &[Root]) -> Result<bool, String> {
    let root = roots
        .iter()
        .find(|r| Some(r.id.as_str()) == run.root.as_deref())
        .cloned();
    let (Some(root), Some(folder), Some(queue_path), Some(source)) = (
        root,
        run.run_folder.clone(),
        run.queue_path.clone(),
        run.source_path.clone(),
    ) else {
        fail_stage(deps, run, "No queue root").await?;
        return Err("the run names no queue root of the controller file".to_string());
    };
    // Only under the root's folder for the flow: never anywhere else.
    let flow_folder = format!(
        "{}/{}",
        root.path.trim_end_matches('/'),
        run.flow_key.as_deref().unwrap_or_default()
    );
    if !lies_in(&folder, &flow_folder)
        || Path::new(&folder).parent() != Some(Path::new(&flow_folder))
        || !lies_in(&queue_path, &folder)
    {
        fail_stage(deps, run, "No queue root").await?;
        return Err(format!("{folder} is not a run folder under {flow_folder}"));
    }
    let papers = store::papers(&deps.pool, &run.id).await.map_err(db)?;
    let plan: Option<Plan> = papers
        .as_ref()
        .and_then(|p| p.plan.clone())
        .and_then(|p| serde_json::from_value(p).ok());
    let Some(plan) = plan else {
        fail_stage(deps, run, "No plan").await?;
        return Err("the run's plan does not read".to_string());
    };
    let frame = papers
        .as_ref()
        .and_then(|p| p.plan.as_ref())
        .and_then(|p| p.get(FRAME).cloned())
        .unwrap_or(Value::Null);
    let kept = papers
        .as_ref()
        .and_then(|p| p.run_json.clone())
        .filter(|j| j.get("schema").is_some());
    {
        let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
        if store::move_run(tx.conn(), &run.id, &[QUEUED], STAGED, None)
            .await
            .map_err(db)?
            .is_none()
        {
            return Ok(false);
        }
        tx.commit().await.map_err(db)?;
    }
    let size = run.source_size.unwrap_or_default();
    if let Some(reason) =
        launcher_audio_issue(&plan, frame["native"] == true).or_else(|| placement_plan_issue(&plan))
    {
        fail_stage(deps, run, reason).await?;
        return Ok(false);
    }
    let fp = match source_print(&source, size).await {
        Ok(v) => v,
        Err(_) => {
            fail_stage(deps, run, "Source changed or unreadable").await?;
            return Ok(false);
        }
    };
    if plan.output.to != singularr_core::flow::To::CheckOnly
        && (frame["source_fingerprint"].as_str() != Some(fp.as_str())
            || kept
                .as_ref()
                .is_some_and(|j| j["source"]["fingerprint"].as_str() != Some(fp.as_str())))
    {
        fail_stage(
            deps,
            run,
            "Source changed. Review the file and start a new run.",
        )
        .await?;
        return Ok(false);
    }
    if frame.get("recording").is_some()
        && (deps
            .engines
            .access
            .refresh_actions(&deps.pool, &run.integration)
            .await
            .is_err()
            || !deps
                .engines
                .access
                .allows(&run.integration, super::controller_acts::ENQUEUE)
            || !super::handback::recording_allowed(&deps.pool, &deps.engines, run, &frame, &plan)
                .await)
    {
        fail_stage(
            deps,
            run,
            "Check the recording and its placement permission again.",
        )
        .await?;
        return Ok(false);
    }
    if !run.trial
        && plan.output.to != singularr_core::flow::To::CheckOnly
        && let Some(file) = super::handback::LibraryFile::of(&frame)
    {
        if let Some(why) =
            super::handback::library_refused(&deps.pool, &deps.engines, run, &file).await?
        {
            fail_stage(deps, run, why).await?;
            return Ok(false);
        }
    } else if !run.trial
        && plan.output.to != singularr_core::flow::To::CheckOnly
        && let Some(manager) = frame["manager"]["integration"].as_str()
    {
        let Some(engine) = deps.engines.arr(manager) else {
            fail_stage(deps, run, "Manager unavailable").await?;
            return Ok(false);
        };
        if plan.output.recycles()
            && !deps
                .engines
                .access
                .allows(manager, crate::engines::arr::IMPORT_FILE)
        {
            fail_stage(
                deps,
                run,
                "Manager write access required to replace this file",
            )
            .await?;
            return Ok(false);
        }
        let snapshot = json!({"path": source, "size": size, "fingerprint": fp});
        let verdict = super::handback::identity(engine, &frame, &snapshot, None).await;
        if !matches!(verdict, Ok(ref v) if v.verdict == super::handback::MATCH) {
            fail_stage(
                deps,
                run,
                "Manager source changed or unavailable. Review a new plan.",
            )
            .await?;
            return Ok(false);
        }
    }
    let mut written = match kept {
        Some(j) => j,
        None => {
            let toolkit = if plan.output.to == singularr_core::flow::To::CheckOnly {
                None
            } else {
                toolkit_current(&toolkit_folder())
            };
            // The day of the stage: the prune empties `_discard/<day>` a week after.
            let recycle = recycle_of(&root.path, Utc::now());
            let created = run.created_at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
            let steps_hash = frame["steps_hash"].as_str().unwrap_or_default().to_string();
            let manager = Some(frame["manager"].clone()).filter(|m| !m.is_null());
            flow_run::run_json(
                &RunFile {
                    run: &run.job_id,
                    created: &created,
                    trigger: run.class.as_deref().unwrap_or(HAND),
                    requested_by: requester(run.class.as_deref(), run.requested_by.as_deref()),
                    flow: run.flow_key.as_deref().unwrap_or_default(),
                    version: run.flow_version.unwrap_or_default(),
                    steps_hash: &steps_hash,
                    toolkit: toolkit.as_deref(),
                    source: Source {
                        path: &source,
                        size: size as u64,
                        fingerprint: Some(&fp),
                        root: &root.id,
                    },
                    manager,
                    original_language: frame["original_language"].as_str(),
                    file: file_name(&queue_path),
                    recycle: recycle.as_deref(),
                },
                &plan,
            )
        }
    };
    if matches!(
        plan.output.to,
        singularr_core::flow::To::InPlace | singularr_core::flow::To::Folder
    ) {
        // An older node graph must never be given permission to place a processed file.
        written["output"]["to"] = json!("manager");
        if let Some(output) = written["output"].as_object_mut() {
            for key in ["folder", "remove_source", "recycle"] {
                output.remove(key);
            }
        }
    }
    if run.trial {
        written["trial"] = json!(true);
        written["manager"] = Value::Null;
        written["output"] = json!({"to": "trial"});
    }
    // The languages spoken, for a flow that confirms them. A retry keeps what was heard, and asks
    // again where nothing was.
    let unheard = written["heard"].as_object().is_none_or(|h| h.is_empty());
    if plan.runner && unheard {
        let whisper = deps.engines.subtitles.as_ref();
        let whisper = whisper.and_then(|s| s.whisper.as_deref());
        let original = frame["original_language"].as_str();
        if let Some(heard) = super::speech::heard(whisper, &source, &plan, original).await {
            written["heard"] = heard;
        }
    }
    let (top, dir, link, src, doc) = (
        PathBuf::from(&root.path),
        PathBuf::from(&folder),
        PathBuf::from(&queue_path),
        PathBuf::from(&source),
        written.clone(),
    );
    // A run a rule queued was not read whole when it was queued: its source is read here, once
    // its sampled print matched the plan's, and kept with the run as the source it was given.
    let mut read_now = None;
    let expected = match serde_json::from_value::<singularr_platform::placement::Content>(
        frame["source_content"].clone(),
    ) {
        Ok(content) => Some(content),
        Err(_)
            if plan.output.to != singularr_core::flow::To::CheckOnly
                && run.class.as_deref() == Some(RULE) =>
        {
            let Ok(content) = content_of(&source, size, &fp).await else {
                fail_stage(deps, run, "Source changed or unreadable").await?;
                return Ok(false);
            };
            read_now = Some(content.clone());
            Some(content)
        }
        Err(_) => None,
    };
    // A cancellation can close a recording while the flow or permission
    // checks wait. Serialize filesystem creation with cleanup, including
    // when this future is dropped and the blocking copy finishes later.
    let staging = if run.recording {
        let mut tx = deps.pool.begin().await.map_err(db)?;
        let current = store::run_for_update(&mut tx, &run.id).await.map_err(db)?;
        if !current.is_some_and(|r| {
            r.state == STAGED
                && r.cancel_asked_at.is_none()
                && r.folder_removed_at.is_none()
                && r.act_id.is_none()
        }) {
            return Ok(false);
        }
        Some(tx)
    } else {
        None
    };
    let wrote = tokio::task::spawn_blocking(move || {
        let _staging = staging;
        write_run_folder(&top, &dir, &link, &src, &doc, expected.as_ref())
    })
    .await
    .map_err(|e| e.to_string())?;
    let file = match wrote {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!(run = %run.id, error = %e, "a run folder could not be written");
            fail_stage(deps, run, "Cannot stage the approved source. Check queue space and permissions or review a new plan.").await?;
            return Err(format!("the run folder could not be written: {e}"));
        }
    };
    // Read the approved staged copy in the background, before enqueueing it for conversion: its
    // picture's running time and its tracks, what the hand-back verifies the output against.
    let runtime = if plan.output.to == singularr_core::flow::To::CheckOnly {
        None
    } else {
        let Ok(measured) = crate::core::media::measure_tracks(&file, Path::new(&queue_path)).await
        else {
            fail_stage(
                deps,
                run,
                "Cannot measure the source video. The queued file was kept for review.",
            )
            .await?;
            return Ok(false);
        };
        Some((
            measured.video_seconds,
            super::handback::measured_tracks(&measured),
        ))
    };
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    if let Some((seconds, tracks)) = runtime {
        store::set_source_video_seconds(tx.conn(), &run.id, seconds)
            .await
            .map_err(db)?;
        store::set_source_tracks(tx.conn(), &run.id, &json!(tracks))
            .await
            .map_err(db)?;
    }
    if let Some(content) = &read_now {
        store::set_source_content(tx.conn(), &run.id, content)
            .await
            .map_err(db)?;
    }
    store::set_run_json(tx.conn(), &run.id, &written)
        .await
        .map_err(db)?;
    let now = store::run_for_update(tx.conn(), &run.id)
        .await
        .map_err(db)?;
    if let Some(r) = now.as_ref().filter(|r| r.state == STAGED) {
        tx.append_one(run_event(CHANGED, r, "sync", json!({"folder": folder})))
            .await
            .map_err(db)?;
    }
    tx.commit().await.map_err(db)?;
    // Canceled while it was written: what was written goes with its close.
    if let Some(r) = now.filter(|r| !r.is_open()) {
        close(deps, &r).await?;
        return Ok(false);
    }
    Ok(true)
}

/// The run folder on disk under its queue root, which is never made here: the flow's folder and the
/// run folder made when they are not there (group-writable and setgid, so the node, another user,
/// writes in them and Singularr removes what it wrote), and refused when they are there as anything
/// but a folder (a link included); run.json written whole (a temporary file of its own name,
/// renamed); the link last.
fn write_run_folder(
    root: &Path,
    dir: &Path,
    link: &Path,
    source: &Path,
    doc: &Value,
    expected: Option<&singularr_platform::placement::Content>,
) -> std::io::Result<std::fs::File> {
    use std::io::Write;
    if !std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the queue root is not there",
        ));
    }
    let flow_dir = dir
        .parent()
        .ok_or_else(|| std::io::Error::other("a run folder has a flow folder"))?;
    for d in [flow_dir, dir] {
        match std::fs::symlink_metadata(d) {
            Ok(m) if m.file_type().is_dir() => {}
            Ok(_) => {
                return Err(std::io::Error::other(format!(
                    "{} is not a folder",
                    d.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(d)?;
                set_mode(d, 0o2775);
            }
            Err(e) => return Err(e),
        }
    }
    let run_json = dir.join("run.json");
    if std::fs::symlink_metadata(&run_json).is_err() {
        let tmp = dir.join(format!(".run.json.{}.tmp", uuid::Uuid::new_v4().simple()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(doc).unwrap_or_default())?;
        file.sync_all()?;
        drop(file);
        set_mode(&tmp, 0o664);
        std::fs::rename(&tmp, &run_json)?;
    }
    #[cfg(target_os = "linux")]
    if let Some(content) = expected {
        return singularr_platform::placement::stage_input(root, link, source, content);
    }
    if doc["output"]["to"] == "check_only" {
        if std::fs::symlink_metadata(link).is_err() {
            symlink(source, link)?;
        }
        return std::fs::File::open(link);
    }
    let _ = expected;
    Err(std::io::Error::other(
        "a verified processing input requires a new source plan on Linux",
    ))
}

#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_mode(_p: &Path, _mode: u32) {}

#[cfg(unix)]
fn symlink(source: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, link)
}

#[cfg(not(unix))]
fn symlink(_source: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("links need a Unix host"))
}

/// Hand a staged run to Tdarr: the act `enqueue` on the flow's library for the run's root, or for
/// a retry first `record-remove` of its record (its confirmation enqueues the run). While the
/// action is read-only the run stays staged with the reason. A staged run whose run.json was never
/// kept (its process stopped between the two) is queued again, to be staged anew. Answers whether
/// an act was enqueued.
pub async fn hand_over(deps: &RunsDeps, run: &Run) -> Result<bool, String> {
    let (Some(library), Some(path)) = (run.library.as_deref(), run.queue_path.as_deref()) else {
        return Ok(false);
    };
    let papers = store::papers(&deps.pool, &run.id).await.map_err(db)?;
    let written = papers
        .as_ref()
        .and_then(|p| p.run_json.as_ref())
        .is_some_and(|j| j.get("schema").is_some());
    // A peer can restore access to a staged recording. Retry the same
    // handoff without requiring another approval just to refresh this cache.
    if run.recording {
        deps.engines
            .access
            .refresh_actions(&deps.pool, &run.integration)
            .await
            .map_err(db)?;
    }
    // Do the worker read outside the transaction. Delivery checks again before sending.
    if written
        && deps.engines.access.allows(&run.integration, ENQUEUE)
        && let Some(processor) = deps.engines.processor(&run.integration)
        && let Some(why) = super::controller::flow_hold(&deps.pool, processor, run)
            .await
            .map_err(db)?
    {
        store::flow_hold_detail(&deps.pool, run, why)
            .await
            .map_err(db)?;
        return Ok(false);
    }
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    if !written {
        store::move_run(tx.conn(), &run.id, &[STAGED], QUEUED, None)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(false);
    }
    // Serialize the handoff with Restore. The graph may already match while the
    // libraries are still being written. Wait for the entire restore to settle.
    if let Some(plan) = papers.as_ref().and_then(|p| p.plan.as_ref())
        && plan["output"]["to"] == "check_only"
    {
        let key = run.flow_key.as_deref().unwrap_or_default();
        let hash = plan[FRAME]["steps_hash"].as_str().unwrap_or_default();
        store::lock_flow(tx.conn(), key).await.map_err(db)?;
        if !store::stock_graph_current(tx.conn(), key, &run.integration, hash)
            .await
            .map_err(db)?
        {
            return Ok(false);
        }
    }
    // A native retry waits until Tdarr has acknowledged record removal. Hold the
    // run lock through cleanup and enqueue, including on a repeated scheduler pass.
    let mut again;
    let run = if run.record_first && run.record_removed_at.is_some() {
        let Some(current) = store::run_for_update(tx.conn(), &run.id)
            .await
            .map_err(db)?
        else {
            return Ok(false);
        };
        if current.state != STAGED
            || current.act_id.is_some()
            || !current.record_first
            || current.record_removed_at.is_none()
            || current.cancel_asked_at.is_some()
            || current.queue_path != run.queue_path
            || current.library != run.library
        {
            return Ok(false);
        }
        let plan = store::papers_in(tx.conn(), &run.id)
            .await
            .map_err(db)?
            .and_then(|p| p.plan)
            .filter(native_plan)
            .ok_or("Missing native retry plan")?;
        let container = native_container(&plan);
        if let Err(e) = native_job(&deps.roots().await, &current, move |dir, file| {
            clear_native_attempt(dir, file, &container)
        })
        .await
        {
            tracing::warn!(run = %run.id, error = %e, "could not clear previous native attempt");
            if let Some(failed) = store::fail_run(
                tx.conn(),
                &run.id,
                None,
                ENQUEUE_FAILED,
                "Could not remove the previous output. Check the queue folder before retrying.",
            )
            .await
            .map_err(db)?
            {
                tx.append_one(run_event(CLOSED, &failed, "sync", json!({"retry": true})))
                    .await
                    .map_err(db)?;
            }
            tx.commit().await.map_err(db)?;
            return Ok(false);
        }
        store::set_record_first(tx.conn(), &run.id, false)
            .await
            .map_err(db)?;
        again = current;
        again.record_first = false;
        &again
    } else {
        run
    };
    // The owner can cancel during the worker read. Attach no action to a
    // recording that closed, moved on or already has another send.
    if run.recording
        && !store::run_for_update(tx.conn(), &run.id)
            .await
            .map_err(db)?
            .is_some_and(|r| {
                r.state == STAGED
                    && r.act_id.is_none()
                    && r.cancel_asked_at.is_none()
                    && r.queue_path == run.queue_path
                    && r.library == run.library
            })
    {
        return Ok(false);
    }
    let handed = enqueue_in(&deps.engines, &deps.outbox(), &mut tx, run, library, path)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(handed)
}

/// The act that hands a staged run over, in the caller's transaction: `enqueue`, or for a retry
/// `record-remove` with `then: enqueue`. While its action is read-only the run stays staged with
/// why.
async fn enqueue_in(
    engines: &Arc<EngineSet>,
    sender: &Outbox,
    tx: &mut JournalTx,
    run: &Run,
    library: &str,
    path: &str,
) -> Result<bool, sqlx::Error> {
    let action = if run.record_first {
        RECORD_REMOVE
    } else {
        ENQUEUE
    };
    if !engines.access.allows(&run.integration, action) {
        if run.detail.as_deref() != Some(NEEDS_ENQUEUE) {
            store::move_run(tx.conn(), &run.id, &[STAGED], STAGED, Some(NEEDS_ENQUEUE)).await?;
        }
        return Ok(false);
    }
    let actor = run.requested_by.as_deref().unwrap_or("sync");
    let mut act = if run.record_first {
        let mut act = controller_acts::new::record_remove(
            &run.integration,
            library,
            path,
            Some(&run.id),
            actor,
        );
        act.request["then"] = json!("enqueue");
        act
    } else {
        controller_acts::new::enqueue(&run.integration, library, path, Some(&run.id), actor)
    };
    if run.recording {
        act.subject = Some(("recording_run".into(), run.id.clone()));
        act.request["recording"] = json!(true);
        act.request["file"] = Value::Null;
    }
    if run.trial {
        act.request["trial"] = json!(true);
    }
    match sender.enqueue(tx, act).await {
        Ok(Enqueued::New(a) | Enqueued::Same(a)) => {
            store::set_run_act(tx.conn(), &run.id, Some(a.id)).await?;
            if run.detail.is_some() {
                store::move_run(tx.conn(), &run.id, &[STAGED], STAGED, None).await?;
            }
            Ok(true)
        }
        // Another act of the file on its way: the next pass asks again.
        Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => Ok(false),
        Err(EnqueueError::Db(e)) => Err(e),
    }
}

/// An act of a run settled (`controller_acts`' delivery calls this in the transaction that settles
/// it). A close's record removal marks the record gone. Every other act hands a staged run over,
/// and a run no longer staged (canceled, closed) takes nothing from it: an enqueue confirmed moves
/// the run to waiting; one that failed fails the run, or, for an action read-only or the sync off,
/// leaves it staged with why; a retry's record removal enqueues the run, in this transaction. A
/// cancel asked while the act was on its way closes the run now, canceled; the sweep removes its
/// folder and the record the act may have made.
pub async fn act_settled(
    tx: &mut JournalTx,
    pool: &PgPool,
    journal: &Journal,
    engines: &Arc<EngineSet>,
    sync: bool,
    act: &Act,
) -> Result<(), sqlx::Error> {
    let Some(id) = act.request.get("run").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(run) = store::run_for_update(tx.conn(), id).await? else {
        return Ok(());
    };
    if !run.controller || run.act_id != Some(act.id) {
        return Ok(());
    }
    let confirmed = act.state == outbox::CONFIRMED;
    let settled = confirmed || matches!(act.state.as_str(), outbox::FAILED | outbox::CANCELLED);
    if !settled {
        return Ok(());
    }
    store::set_run_act(tx.conn(), id, None).await?;
    let reason = outbox::reason(act.error_class.as_deref(), act.error.as_deref());
    let then_enqueue = act.request.get("then").and_then(Value::as_str) == Some("enqueue");
    if act.action == RECORD_REMOVE && confirmed {
        store::record_removed(tx.conn(), id).await?;
    }
    // The record an enqueue made: a close removes it, whatever became of the run.
    if act.action == ENQUEUE && confirmed {
        store::seen_in_tdarr(tx.conn(), id).await?;
    }
    if (act.action == RECORD_REMOVE && !then_enqueue) || run.state != STAGED {
        return Ok(());
    }
    if run.cancel_asked_at.is_some() {
        if let Some(c) = store::move_run(tx.conn(), id, &[STAGED], CANCELLED, None).await? {
            let jobs = jobs_of(pool, id).await?;
            tx.append_one(run_event(CLOSED, &c, "sync", closing(&c, None, &jobs)))
                .await?;
            store::sweep_soon(tx.conn(), id).await?;
        }
        return Ok(());
    }
    match (act.action.as_str(), confirmed) {
        (ENQUEUE, true) => {
            if let Some(moved) = store::move_run(tx.conn(), id, &[STAGED], WAITING, None).await? {
                tx.append_one(run_event(CHANGED, &moved, "sync", json!({"act": act.id})))
                    .await?;
            }
        }
        (ENQUEUE, false) if act.error_class.as_deref() == Some(controller_acts::FLOW_HELD) => {
            store::move_run(tx.conn(), id, &[STAGED], STAGED, act.error.as_deref()).await?;
        }
        (ENQUEUE, false) => {
            // Read-only or the sync off by the send: it waits staged for the access.
            if matches!(
                act.error_class.as_deref(),
                Some(outbox::ACCESS) | Some(super::sends::NO_SYNC)
            ) {
                store::move_run(tx.conn(), id, &[STAGED], STAGED, Some(NEEDS_ENQUEUE)).await?;
            } else if let Some(failed) =
                store::fail_run(tx.conn(), id, None, ENQUEUE_FAILED, &reason).await?
            {
                tx.append_one(run_event(CLOSED, &failed, "sync", json!({"act": act.id})))
                    .await?;
            }
        }
        (RECORD_REMOVE, true) => {
            // A native retry needs the configured queue root to clear its previous
            // attempt. The next handover owns both that cleanup and the enqueue.
            if store::papers_in(tx.conn(), id)
                .await?
                .and_then(|p| p.plan)
                .as_ref()
                .is_some_and(native_plan)
            {
                return Ok(());
            }
            store::set_record_first(tx.conn(), id, false).await?;
            let mut again = run.clone();
            again.record_first = false;
            again.act_id = None;
            let sender = crate::lifecycle::jobs::outbox(pool, journal, engines, sync);
            if let (Some(library), Some(path)) = (run.library.as_deref(), run.queue_path.as_deref())
            {
                enqueue_in(engines, &sender, tx, &again, library, path).await?;
            }
        }
        (RECORD_REMOVE, false) => {
            if let Some(failed) = store::fail_run(
                tx.conn(),
                id,
                None,
                TDARR,
                &format!("Record not removed: {reason}"),
            )
            .await?
            {
                tx.append_one(run_event(CLOSED, &failed, "sync", json!({"act": act.id})))
                    .await?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The Tdarr jobs a run's steps ran in, once each, in step order.
pub(crate) async fn jobs_of(pool: &PgPool, run: &str) -> Result<Vec<String>, sqlx::Error> {
    let mut jobs: Vec<String> = Vec::new();
    for s in store::steps_of(pool, run).await? {
        if let Some(j) = s.tdarr_job.filter(|j| !jobs.contains(j)) {
            jobs.push(j);
        }
    }
    Ok(jobs)
}

/// The facts of a closing event: sizes, times, Tdarr's job reports (the jobs its steps ran in),
/// the step it failed at and result.json's words.
fn closing(run: &Run, result: Option<&Value>, jobs: &[String]) -> Value {
    json!({
        "source_size": run.source_size,
        "output_size": result.and_then(|r| r["output"]["size"].as_i64()),
        "handed_at": run.handed_at,
        "took": run.finished_at.map(|f| (f - run.created_at).num_seconds()),
        "jobs": jobs,
        "reason": result.and_then(|r| r["reason"].as_str()),
        "toolkit": result.and_then(|r| r["toolkit"].as_str()),
        "node": result.and_then(|r| r["node"].as_str()),
    })
}

enum RecoveryEvidence {
    PendingPlacement,
    WorkerOutput(Value),
}

/// The worker may have finished between the last database read and a cancellation.
/// Inspect its durable result under the same directory handle used for cleanup.
fn recovery_evidence(dir: &Path, incomplete: bool) -> std::io::Result<Option<RecoveryEvidence>> {
    let moves = dir.join("place.moves.json").try_exists()?;
    if !moves && !incomplete {
        return Ok(None);
    }
    let result_path = dir.join("result.json");
    let result: Value = match result_path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_file() => {
            serde_json::from_slice(&std::fs::read(result_path)?)?
        }
        Ok(_) => return Err(std::io::Error::other("unexpected worker result file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(e) => return Err(e),
    };
    if moves && result["placed"].is_null() {
        return Ok(Some(RecoveryEvidence::PendingPlacement));
    }
    if incomplete
        && result["output"]["path"]
            .as_str()
            .is_some_and(|path| !path.is_empty())
    {
        return Ok(Some(RecoveryEvidence::WorkerOutput(result)));
    }
    Ok(None)
}

/// Close a run in Tdarr and on disk: its folder removed (only a run folder under one of the
/// controller's queue roots), then the act `record-remove` for its queue path while the action has
/// write access and no act of the run is on its way (Tdarr may hold a record whatever the run knows
/// of it). A run folder holding a place half done is kept, and the run fails for a person to look
/// at: its moves record is what finishes or undoes the place. Each part is done once; the sweep
/// tries again what is left.
pub async fn close(deps: &RunsDeps, run: &Run) -> Result<(), String> {
    let roots = deps.roots().await;
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    let Some(current) = store::lock_cleanup(tx.conn(), &run.id).await.map_err(db)? else {
        return Ok(());
    };
    if current.state != run.state || current.finished_at != run.finished_at {
        return Ok(());
    }
    let run = &current;
    store::touch_run(tx.conn(), &run.id).await.map_err(db)?;
    if run.folder_removed_at.is_none()
        && let (Some(folder), Some(flow)) = (&run.run_folder, &run.flow_key)
    {
        let root = roots.iter().find(|r| {
            Some(r.id.as_str()) == run.root.as_deref()
                && Path::new(folder) == Path::new(&r.path).join(flow).join(&run.job_id)
        });
        if let Some(root) = root {
            let (root, flow, job) = (PathBuf::from(&root.path), flow.clone(), run.job_id.clone());
            let incomplete = matches!(
                run.state.as_str(),
                FAILED | CANCELLED | super::model::REFUSED
            );
            // The owner gave up the run's files, its output with them. A placement half done still
            // keeps them, and a trial places nothing.
            let (given_up, trial) = (run.files_unwanted_at.is_some(), run.trial);
            let removed = tokio::task::spawn_blocking(move || {
                singularr_platform::queue_directory::remove_unless(&root, &flow, &job, |dir| {
                    if given_up && trial {
                        return Ok(None);
                    }
                    recovery_evidence(dir, incomplete && !given_up)
                })
            })
            .await
            .map_err(|e| e.to_string())?;
            match removed {
                Ok(None) => {
                    store::folder_removed(tx.conn(), &run.id)
                        .await
                        .map_err(db)?;
                }
                Ok(Some(RecoveryEvidence::PendingPlacement)) => {
                    if let Some(f) =
                        store::fail_closed(tx.conn(), &run.id, PLACE, "Place not finished")
                            .await
                            .map_err(db)?
                    {
                        tx.append_one(run_event(
                            CLOSED,
                            &f,
                            "sync",
                            json!({"place": "not finished"}),
                        ))
                        .await
                        .map_err(db)?;
                    }
                    tx.commit().await.map_err(db)?;
                    return Ok(());
                }
                Ok(Some(RecoveryEvidence::WorkerOutput(result))) => {
                    // Capture the worker receipt for future sweeps. Only name a local output
                    // if it resolves inside the run; the receipt itself still prevents cleanup.
                    let output = result["output"]["path"].as_str().and_then(|p| {
                        super::handback::output_at(run, p).map(|(_, size)| (p, size))
                    });
                    store::set_result(tx.conn(), &run.id, &result, output)
                        .await
                        .map_err(db)?;
                    store::note_run(
                        tx.conn(),
                        &run.id,
                        Some("Worker output retained for recovery"),
                    )
                    .await
                    .map_err(db)?;
                }
                Err(e) => {
                    tracing::warn!(run = %run.id, error = %e, "a run folder could not be removed")
                }
            }
        } else {
            tracing::warn!(run = %run.id, folder, "a run folder outside its queue root is left alone");
        }
    }
    if run.record_removed_at.is_none()
        && run.act_id.is_none()
        && deps.engines.access.allows(&run.integration, RECORD_REMOVE)
        && let (Some(library), Some(path)) = (run.library.as_deref(), run.queue_path.as_deref())
    {
        let mut act = controller_acts::new::record_remove(
            &run.integration,
            library,
            path,
            Some(&run.id),
            "sync",
        );
        if run.recording {
            act.subject = Some(("recording_run".into(), run.id.clone()));
            act.request["recording"] = json!(true);
            act.request["file"] = Value::Null;
        }
        if run.trial {
            act.request["trial"] = json!(true);
        }
        match deps.outbox().enqueue(&mut tx, act).await {
            Ok(enqueued) => {
                store::set_run_act(tx.conn(), &run.id, Some(enqueued.act().id))
                    .await
                    .map_err(db)?;
            }
            Err(EnqueueError::Mismatch(_)) => {}
            Err(EnqueueError::Db(e)) => return Err(db(e)),
        }
    }
    tx.commit().await.map_err(db)?;
    Ok(())
}

/// How long the sweep waits before it tries a close again, in seconds.
const SWEEP_AGAIN_SECS: i64 = 300;

/// Close again what a close left behind: every closed run of the controller's whose folder or
/// Tdarr record is still there, a failed one once its retry is no longer offered (the setting
/// `jobs.processing.keepFailed`), every other at once; each at most every five minutes. Answers
/// how many were tried.
async fn sweep(deps: &RunsDeps) -> Result<usize, sqlx::Error> {
    let keep = deps
        .settings
        .value(KEEP_FAILED)
        .as_u64()
        .unwrap_or(KEEP_FAILED_DEFAULT)
        .min(315_360_000);
    let now = Utc::now();
    let left = store::controller_leftovers(
        &deps.pool,
        now - Duration::seconds(keep as i64),
        now - Duration::seconds(SWEEP_AGAIN_SECS),
        20,
    )
    .await?;
    for run in &left {
        if let Err(e) = close(deps, run).await {
            tracing::warn!(run = %run.id, error = %e, "a run's close was not finished");
        }
    }
    Ok(left.len())
}

/// Remove the files of a closed trial, or of a run that failed, was refused or was canceled: its run
/// folder with the output, and Tdarr's record of the queued file. The run stays, with what was
/// measured. What cannot be removed now the sweep tries again.
pub async fn remove_files(deps: &RunsDeps, id: &str, actor: &str) -> Result<Run, RetryError> {
    let run = store::one(&deps.pool, id)
        .await?
        .filter(|r| r.controller)
        .ok_or_else(|| Refused::NotFound(id.to_string()))?;
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let Some(given) = store::give_up_files(tx.conn(), id).await? else {
        return Err(Refused::NotNow(
            if run.is_open() {
                "The run is still going"
            } else if run.files_unwanted_at.is_some() || run.folder_removed_at.is_some() {
                "The files were removed before"
            } else if run.act_id.is_some() {
                "An action of this run is still on its way"
            } else if run.failure.as_deref() == Some(PLACE) {
                "This run did not finish placing its file. Look at both files first"
            } else {
                "This run cleans up after itself"
            }
            .into(),
        )
        .into());
    };
    tx.append_one(run_event(
        CHANGED,
        &given,
        actor,
        json!({"files": "removed"}),
    ))
    .await?;
    tx.commit().await?;
    if let Err(e) = close(deps, &given).await {
        tracing::warn!(run = %run.id, error = %e, "a run's files are not removed, tried again later");
    }
    Ok(store::one(&deps.pool, id).await?.unwrap_or(given))
}

/// Why a retry or a cancel is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("There is no run `{0}`.")]
    NotFound(String),
    #[error("{0}")]
    NotNow(String),
    #[error("{0}")]
    ReadOnly(String),
}

/// A unique violation: another open run of the file holds it.
fn held_by_another(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "23505")
}

/// Check before reading a worker and again inside the transaction that reopens
/// the run. A protection set during a slow worker read must stop the retry too.
async fn check_retry(
    conn: &mut sqlx::PgConnection,
    deps: &RunsDeps,
    run: &Run,
) -> Result<(), RetryError> {
    if super::protections::retry_protected(conn, &deps.engines, run).await? {
        return Err(Refused::ReadOnly(super::protections::PROTECTED.to_string()).into());
    }
    Ok(())
}

/// Protect the last read through commit, including a concurrent first INSERT
/// with no row to lock. This short shared lock allows other readers and retries.
/// Take it only after all worker reads and the conditional run update.
pub(super) async fn finish_retry(
    tx: &mut JournalTx,
    deps: &RunsDeps,
    run: &Run,
) -> Result<(), RetryError> {
    sqlx::query("LOCK TABLE processing_protections IN SHARE MODE")
        .execute(tx.conn())
        .await?;
    check_retry(tx.conn(), deps, run).await
}

/// Retry a run that failed: queued again in its class, marked so that once it is admitted Tdarr's
/// record of its file is removed first (a no-op when Tdarr holds none) and then it is handed over;
/// the toolkit skips the steps done. Refused while a Tdarr worker is on the file: an enqueue Tdarr
/// took after its last read (or after a person said it was not sent) may be working it, and a
/// second queue of the file would run beside it. The record removal checks the workers again. A
/// hand-back's retry needs no worker: it reads only the manager.
pub async fn retry(
    deps: &RunsDeps,
    processor: Option<&Arc<dyn Processor>>,
    id: &str,
    actor: &str,
) -> Result<Run, RetryError> {
    let run = store::one(&deps.pool, id)
        .await?
        .filter(|r| r.controller)
        .ok_or_else(|| Refused::NotFound(id.to_string()))?;
    if run.state != FAILED {
        return Err(Refused::NotNow("Only a failed run can be retried".to_string()).into());
    }
    if run.files_unwanted_at.is_some() {
        return Err(Refused::NotNow("The files of this run were removed".to_string()).into());
    }
    check_retry(&mut *deps.pool.acquire().await?, deps, &run).await?;
    if run.trial {
        let source = run.source_path.as_deref().unwrap_or_default();
        if !store::open_of_any_source(&deps.pool, source)
            .await?
            .is_empty()
        {
            return Err(Refused::NotNow("The file has an open run".into()).into());
        }
        // Never send a retained output through the native retry that clears the folder.
        let mut tx = deps.journal.begin(&deps.pool).await?;
        let again = match store::retry_trial(tx.conn(), id, actor).await {
            Ok(Some(again)) => again,
            Ok(None) => {
                return Err(Refused::NotNow(
                    "Only a failed trial verification can be retried.".into(),
                )
                .into());
            }
            Err(e) if held_by_another(&e) => {
                return Err(Refused::NotNow("The file has an open run".into()).into());
            }
            Err(e) => return Err(e.into()),
        };
        finish_retry(&mut tx, deps, &again).await?;
        tx.append_one(run_event(CHANGED, &again, actor, json!({"retry": true})))
            .await?;
        tx.commit().await?;
        return Ok(again);
    }
    // A hand-back that failed is handed back again: no new encode.
    if run
        .failure
        .as_deref()
        .is_some_and(|f| super::handback::RETRIED.contains(&f))
    {
        return super::handback::retry(deps, &run, actor).await;
    }
    if !deps.engines.access.allows(&run.integration, RECORD_REMOVE) {
        return Err(Refused::ReadOnly(NEEDS_ENQUEUE.to_string()).into());
    }
    let Some(processor) = processor.filter(|p| p.id() == run.integration) else {
        return Err(Refused::NotNow(format!("{} is not configured", run.integration)).into());
    };
    if let Some(path) = run.queue_path.as_deref() {
        let footprint = match processor.file(path).await? {
            FileAnswer::Known(f) => f.footprint,
            _ => None,
        };
        if worker_on(&processor.workers().await?, path, footprint.as_deref()).is_some() {
            return Err(Refused::NotNow(WORKER_ON_FILE.to_string()).into());
        }
    }
    let source = run.source_path.as_deref().unwrap_or_default();
    if store::open_of_any_source(&deps.pool, source)
        .await?
        .iter()
        .any(|r| r.id != run.id)
    {
        return Err(Refused::NotNow("The file has an open run".to_string()).into());
    }
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let stored = store::papers_in(tx.conn(), id).await?.and_then(|p| p.plan);
    if let Some(value) = &stored
        && let Ok(plan) = serde_json::from_value::<Plan>(value.clone())
        && let Some(reason) = launcher_audio_issue(&plan, native_plan(value))
    {
        return Err(Refused::NotNow(reason.to_string()).into());
    }
    if let Some(plan) = &stored
        && plan["output"]["to"] == "check_only"
    {
        let key = run.flow_key.as_deref().unwrap_or_default();
        let hash = plan[FRAME]["steps_hash"].as_str().unwrap_or_default();
        store::lock_flow(tx.conn(), key).await?;
        if !store::stock_graph_current(tx.conn(), key, &run.integration, hash).await? {
            return Err(Refused::NotNow(
                "The health flow changed. Review the flow and start a new run.".into(),
            )
            .into());
        }
    }
    let again = match store::requeue_run(tx.conn(), id, actor).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Err(Refused::NotNow("Only a failed run can be retried".to_string()).into());
        }
        Err(e) if held_by_another(&e) => {
            return Err(Refused::NotNow("The file has an open run".to_string()).into());
        }
        Err(e) => return Err(e.into()),
    };
    finish_retry(&mut tx, deps, &again).await?;
    tx.append_one(run_event(CHANGED, &again, actor, json!({"retry": true})))
        .await?;
    tx.commit().await?;
    Ok(store::one(&deps.pool, id).await?.unwrap_or(again))
}

/// Why a retry or a cancel did not go through.
#[derive(Debug, thiserror::Error)]
pub enum RetryError {
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// Cancel an open run, a run handing back included (for a hand-back that cannot go on). An act of
/// the run on its way (an enqueue, a retry's record removal, an import) settles first: the cancel
/// is asked, and the settlement closes the run canceled. A hand-back's import not sent yet is
/// canceled now, so nothing goes to the manager. Once the import went through the cancel stops
/// nothing: the profile change after it still goes, the cancel is noted on the run, and the
/// hand-back closes it imported. A worker on it: Tdarr's `cancel` act (refused while read-only),
/// and the run closes once no worker is on it. Else canceled and closed now.
pub async fn cancel(
    deps: &RunsDeps,
    processor: &Arc<dyn Processor>,
    id: &str,
    actor: &str,
) -> Result<Run, RetryError> {
    let run = store::one(&deps.pool, id)
        .await?
        .filter(|r| r.controller && r.integration == processor.id())
        .ok_or_else(|| Refused::NotFound(id.to_string()))?;
    if !run.is_open() {
        return Err(Refused::NotNow("Only an open run can be canceled".to_string()).into());
    }
    if let Some(act) = run.act_id
        && let Some(a) = outbox::act(&deps.pool, act)
            .await?
            .filter(|a| outbox::HOLDING.contains(&a.state.as_str()))
    {
        let cancel_pending_import = a.state == outbox::PENDING
            && (super::handback::is_recording(&a)
                || super::handback::is_processed(&a)
                || (a.kind == super::handback::KIND
                    && a.action == crate::engines::arr::IMPORT_FILE
                    && a.request["phase"] != "rescan"));
        if cancel_pending_import {
            let need = if super::handback::is_processed(&a) {
                super::handback::LIBRARY_NEED
            } else {
                crate::core::model::Need::act(
                    crate::core::model::Area::Processing,
                    &a.integration,
                    &a.action,
                )
            };
            if let Some(held) = outbox::Outbox::key_hold(&deps.pool, actor, need).await? {
                return Err(Refused::ReadOnly(held.error).into());
            }
        }
        let mut conn = deps.pool.acquire().await?;
        store::cancel_asked(&mut conn, id).await?;
        // A profile change follows an import that went through: it still goes, the run says so.
        if a.kind == super::handback::KIND
            && (a.action == crate::engines::arr::EDIT || a.request["phase"] == "rescan")
        {
            store::note_run(&mut conn, id, Some(super::handback::CANCEL_NOTE)).await?;
        }
        drop(conn);
        // A hand-back's import not sent yet goes no further: its cancel closes the run.
        if cancel_pending_import {
            deps.outbox().cancel(a.id, actor).await?;
        }
        return Ok(store::one(&deps.pool, id).await?.unwrap_or(run));
    }
    let path = run.queue_path.clone().unwrap_or_default();
    let (workers, footprint) = if IN_TDARR.contains(&run.state.as_str()) {
        let footprint = match processor.file(&path).await {
            Ok(FileAnswer::Known(f)) => f.footprint,
            _ => None,
        };
        (processor.workers().await?, footprint)
    } else {
        (Vec::new(), None)
    };
    let mut on = worker_on(&workers, &path, footprint.as_deref()).cloned();
    let mut tx = deps.journal.begin(&deps.pool).await?;
    // A placement can attach while the worker status is being read. Never
    // close over an unseen action or lose the receipt for an actual write.
    let current = store::run_for_update(tx.conn(), id)
        .await?
        .filter(Run::is_open)
        .ok_or_else(|| Refused::NotNow("The run has already closed".into()))?;
    if run.trial && current.trial && current.state == super::model::VERIFYING {
        on = None;
    } else if current.state != run.state || current.act_id != run.act_id {
        return Err(Refused::NotNow("The run moved on".into()).into());
    }
    store::cancel_asked(tx.conn(), id).await?;
    if let Some(w) = on {
        if current.recording {
            deps.engines
                .access
                .refresh_locked(tx.conn(), &run.integration)
                .await?;
        }
        if !deps
            .engines
            .access
            .allows(&run.integration, worker_acts::CANCEL)
        {
            return Err(Refused::ReadOnly(NEEDS_ENQUEUE.to_string()).into());
        }
        let (Some(node), Some(worker)) = (w.node_id.as_deref(), w.id.as_deref()) else {
            return Err(Refused::NotNow("The worker names no node".to_string()).into());
        };
        let job = if current.recording {
            Some(
                worker_acts::job_of(&w)
                    .filter(|j| !j.trim().is_empty())
                    .ok_or_else(|| {
                        Refused::NotNow("The worker did not identify its current job.".into())
                    })?,
            )
        } else {
            None
        };
        let mut act = worker_acts::Change::cancel(
            &run.integration,
            node,
            w.node.as_deref(),
            worker,
            job.as_deref(),
            w.file.as_deref(),
        )
        .act(&run.integration, &run.integration, actor);
        act.key = format!("cancel:{id}:{}", uuid::Uuid::new_v4());
        if run.recording {
            act.request["run"] = json!(id);
            act.subject = Some(("recording_run".into(), run.id.clone()));
            act.request["recording"] = json!(true);
            act.request["file"] = Value::Null;
        }
        if run.trial {
            act.request["run"] = json!(id);
            act.request["trial"] = json!(true);
        }
        match deps.outbox().enqueue(&mut tx, act).await {
            Ok(_) | Err(EnqueueError::Mismatch(_)) => {}
            Err(EnqueueError::Db(e)) => return Err(e.into()),
        }
        tx.commit().await?;
        return Ok(store::one(&deps.pool, id).await?.unwrap_or(run));
    }
    // An import that went through (looked at again in this transaction, after any act's
    // settlement): the hand-back goes on, its profile change included, and closes the run
    // imported with the cancel noted.
    if run.state == HANDING_BACK && super::handback::went_through_in(tx.conn(), id).await? {
        store::note_run(tx.conn(), id, Some(super::handback::CANCEL_NOTE)).await?;
        tx.commit().await?;
        return Ok(store::one(&deps.pool, id).await?.unwrap_or(run));
    }
    let Some(closed) = store::move_run(
        tx.conn(),
        id,
        &[
            QUEUED,
            STAGED,
            WAITING,
            WORKING,
            HANDING_BACK,
            super::model::VERIFYING,
        ],
        CANCELLED,
        None,
    )
    .await?
    else {
        return Err(Refused::NotNow("The run moved on".to_string()).into());
    };
    let jobs = jobs_of(&deps.pool, id).await?;
    tx.append_one(run_event(
        CLOSED,
        &closed,
        actor,
        closing(&closed, None, &jobs),
    ))
    .await?;
    tx.commit().await?;
    // What is left the sweep removes.
    if let Err(e) = close(deps, &closed).await {
        tracing::warn!(run = %id, error = %e, "a canceled run's close was not finished");
    }
    Ok(store::one(&deps.pool, id).await?.unwrap_or(closed))
}

/// What a follow did to a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moved {
    No,
    Yes,
    Closed,
}

/// A JSON file of the run folder, when it reads.
fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The result of a native run, written to its folder's result.json: the output is the file the
/// graph moves beside the queue file, its stem with the plan's container ([`native_output`]),
/// above zero bytes. Only the expected output of this attempt can establish success.
fn native_result(folder: &Path, input: &Path, container: &str, named: &Path, trial: bool) -> Value {
    use std::io::Write;
    let at = folder.join("result.json");
    let output = native_output(input, container);
    let metadata = output
        .as_ref()
        .and_then(|p| std::fs::symlink_metadata(p).ok())
        .filter(std::fs::Metadata::is_file);
    let size = metadata.as_ref().map(std::fs::Metadata::len);
    let mut result = if !input.is_file() {
        json!({"ok": false, "reason": "The queue file is gone from the run folder"})
    } else {
        match (output, size) {
            (Some(p), Some(size)) if size > 0 => json!({"ok": true, "form": "native",
                                   "output": {"path": named.join(p.file_name().unwrap_or_default()).to_string_lossy(), "size": size}}),
            (_, Some(_)) => {
                json!({"ok": false, "reason": format!("Tdarr's output .{container} in the run folder is empty")})
            }
            _ => {
                json!({"ok": false, "reason": format!("Tdarr moved no .{container} output into the run folder")})
            }
        }
    };
    if trial && result["ok"] == true {
        let Some(version) = metadata
            .as_ref()
            .and_then(|m| super::handback::trial_version(m).ok())
        else {
            return json!({"ok":false, "reason":"Cannot identify the native trial output"});
        };
        result["output"]["version"] = version;
    }
    let part = folder.join(format!(".result.{}.tmp", uuid::Uuid::new_v4().simple()));
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        let save = file
            .write_all(result.to_string().as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| std::fs::rename(&part, &at));
        if save.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        save
    })();
    if let Err(e) = written {
        tracing::warn!(folder = %folder.display(), error = %e, "could not save the native result");
        return json!({"ok": false, "reason": "Could not save the native result"});
    }
    result
}

/// The evidence of each step of a run as its folder holds it now, by index, and its result.json.
fn evidence_of(folder: &Path, steps: &[StepRow]) -> (Vec<Option<Value>>, Option<Value>) {
    let ev = steps
        .iter()
        .map(|s| {
            read_json(
                &folder
                    .join("steps")
                    .join(format!("{}-{}.json", s.index, s.kind)),
            )
        })
        .collect();
    (ev, read_json(&folder.join("result.json")))
}

/// A time as the toolkit writes it.
fn at(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str().and_then(|s| s.parse().ok())
}

/// The steps as the evidence says, the step after the newest evidence `working` while a worker is
/// on the run.
pub fn steps_now(steps: &[StepRow], evidence: &[Option<Value>], worked_on: bool) -> Vec<StepRow> {
    let newest = evidence.iter().rposition(Option::is_some);
    let next = newest.map_or(0, |i| i + 1);
    steps
        .iter()
        .zip(evidence)
        .enumerate()
        .map(|(i, (s, ev))| {
            let mut s = s.clone();
            match ev {
                Some(e) => {
                    s.state = if e["ok"].as_bool() != Some(true) {
                        "failed"
                    } else if e["skipped"].as_bool() == Some(true) {
                        "skipped"
                    } else {
                        "done"
                    }
                    .to_string();
                    s.started = at(&e["started"]);
                    s.ended = at(&e["ended"]);
                    // Only the controller may record the outcome of its own checks.
                    let mut evidence = e.clone();
                    if let Some(fields) = evidence.as_object_mut() {
                        fields.remove("handback");
                    } else {
                        evidence = json!({"ok": false, "reason": "Invalid worker step record"});
                    }
                    s.evidence = Some(evidence);
                }
                None if worked_on && i == next => {
                    s.state = WORKING.to_string();
                    s.ended = None;
                }
                None => {
                    s.state = "waiting".to_string();
                    s.ended = None;
                }
            }
            s
        })
        .collect()
}

/// The worker on a run: its queue path, or the footprint Tdarr's record of the file carries.
pub(crate) fn worker_on<'w>(
    workers: &'w [ProcessorWorker],
    path: &str,
    footprint: Option<&str>,
) -> Option<&'w ProcessorWorker> {
    workers.iter().find(|w| {
        w.file.as_deref().map(str::trim) == Some(path)
            || (footprint.is_some() && w.footprint.as_deref() == footprint)
    })
}

/// Follow one run in Tdarr: its record, the worker on it, its evidence and result.json.
pub async fn follow(
    deps: &RunsDeps,
    processor: &Arc<dyn Processor>,
    run: &Run,
    workers: &[ProcessorWorker],
) -> Result<Moved, String> {
    let (Some(path), Some(folder)) = (run.queue_path.as_deref(), run.run_folder.as_deref()) else {
        return Ok(Moved::No);
    };
    // A cancel asked once the import went through stops nothing: the hand-back pass finishes the
    // run, its profile change included, and closes it imported.
    if run.state == HANDING_BACK
        && run.cancel_asked_at.is_some()
        && super::handback::went_through(&deps.pool, &run.id)
            .await
            .map_err(db)?
    {
        return Ok(Moved::No);
    }
    let record = match processor.file(path).await {
        Ok(FileAnswer::Known(f)) => Some(f),
        Ok(FileAnswer::Absent) => None,
        Ok(FileAnswer::NotOffered) => return Ok(Moved::No),
        Err(e) => return Err(e.to_string()),
    };
    let steps = store::steps_of(&deps.pool, &run.id).await.map_err(db)?;
    // A native health check has one verify row and no toolkit Result step. Confirm its immutable
    // stored plan before treating a native verdict as completion.
    let stored = store::papers(&deps.pool, &run.id)
        .await
        .map_err(db)?
        .and_then(|p| p.plan);
    let stock = matches!(steps.as_slice(),[s] if s.kind=="verify")
        && stored
            .as_ref()
            .is_some_and(|p| p["output"]["to"] == "check_only");
    let belongs = |f: &crate::engines::WorkerFile| {
        run.library.as_deref().is_some_and(|id| !id.is_empty()) && f.library == run.library
    };
    let record = record.filter(|f| !run.trial || belongs(f));
    let native_run = stored.as_ref().is_some_and(native_plan);
    let container = stored.as_ref().map(native_container).unwrap_or_default();
    // A native run's output beside the queue file: Tdarr's record of it decides while the queue
    // file's record is gone or not finished.
    let settled = record
        .as_ref()
        .and_then(|f| f.state)
        .is_some_and(|s| matches!(s, "done" | "notRequired" | "failed"));
    let output = if native_run && !settled {
        native_record_path(Path::new(path), &container)
    } else {
        None
    };
    let record = match output {
        Some(output) => match processor.file(&output).await {
            Ok(FileAnswer::Known(f)) if !run.trial || belongs(&f) => Some(f),
            Ok(_) => record,
            Err(e) => return Err(e.to_string()),
        },
        None => record,
    };
    let record = record.filter(|f| !stock || (run.library.is_some() && f.library == run.library));
    let footprint = record.as_ref().and_then(|f| f.footprint.clone());
    let worker = worker_on(workers, path, footprint.as_deref());
    let (mut evidence, result) = if stock || native_run {
        (vec![None; steps.len()], None)
    } else {
        let dir = PathBuf::from(folder);
        let rows = steps.clone();
        tokio::task::spawn_blocking(move || evidence_of(&dir, &rows))
            .await
            .map_err(|e| e.to_string())?
    };
    // The native form: once Tdarr is done with the file, result.json is Singularr's to write, from
    // what the graph moved into the run folder; each step then reads done by it.
    let finished = record
        .as_ref()
        .and_then(|f| f.state)
        .is_some_and(|s| matches!(s, "done" | "notRequired"));
    let result = match result {
        None if native_run && finished && worker.is_none() && run.cancel_asked_at.is_none() => {
            let dir = PathBuf::from(folder);
            let container = container.clone();
            let trial = run.trial;
            let written = native_job(&deps.roots().await, run, move |pinned, input| {
                Ok(native_result(pinned, input, &container, &dir, trial))
            })
            .await?;
            if written["ok"] == true {
                let ended = json!({"ok": true, "source": "tdarr", "ended": Utc::now()});
                for e in evidence.iter_mut().filter(|e| e.is_none()) {
                    *e = Some(ended.clone());
                }
            }
            Some(written)
        }
        Some(result) if run.trial && finished => {
            Some(super::handback::trial_result(deps, run, result).await)
        }
        other => other,
    };
    let native = if stock && worker.is_none() && run.cancel_asked_at.is_none() {
        stock_verdict(record.as_ref())
    } else {
        None
    };
    if let Some((ok, why)) = native {
        evidence[0] = Some(
            json!({"ok":ok,"reason":why,"ended":Utc::now(),"source":"tdarr","plugin":"runHealthCheck"}),
        );
    }
    // The job the steps that appeared now ran in: the newest report of the file.
    let fresh = steps
        .iter()
        .zip(&evidence)
        .any(|(s, e)| e.is_some() && s.evidence.is_none());
    let job = match (&footprint, fresh) {
        (Some(f), true) => processor
            .reports(f)
            .await
            .ok()
            .flatten()
            .and_then(|r| r.first().and_then(|r| r.job.clone().or(Some(r.id.clone())))),
        _ => None,
    };
    let mut now = steps_now(&steps, &evidence, worker.is_some());
    for s in &mut now {
        if s.evidence.is_some() && s.tdarr_job.is_none() {
            s.tdarr_job.clone_from(&job);
        }
    }
    let mut jobs: Vec<String> = Vec::new();
    for j in now.iter().filter_map(|s| s.tdarr_job.clone()) {
        if !jobs.contains(&j) {
            jobs.push(j);
        }
    }

    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    if run.trial {
        let current = store::run_for_update(tx.conn(), &run.id)
            .await
            .map_err(db)?;
        if !current.is_some_and(|r| {
            r.trial && r.state == run.state && r.cancel_asked_at == run.cancel_asked_at
        }) {
            return Ok(Moved::No);
        }
    }
    for s in &now {
        store::set_step(tx.conn(), s).await.map_err(db)?;
    }
    if let Some(r) = &result {
        let output = r["output"]["path"]
            .as_str()
            .map(|p| (p, r["output"]["size"].as_i64().unwrap_or_default()));
        store::set_result(tx.conn(), &run.id, r, output)
            .await
            .map_err(db)?;
    }
    let state_of_record = record.as_ref().filter(|_| !stock).and_then(|f| f.state);
    if record.is_some() || worker.is_some() {
        store::seen_in_tdarr(tx.conn(), &run.id).await.map_err(db)?;
    }
    let moved = match native {
        Some((true, why)) => Next::Close(super::model::CHECKED, Some(why.into())),
        Some((false, why)) => Next::Fail(Some(0), TDARR, why.into()),
        None => decide(
            run,
            worker.is_some(),
            record.is_some(),
            state_of_record,
            result.as_ref(),
            &now,
            Utc::now(),
            super::service::stuck_after(&deps.settings),
        ),
    };
    let mut outcome = Moved::No;
    match moved {
        Next::Stay => {}
        Next::To(state) => {
            if let Some(m) = store::move_run(tx.conn(), &run.id, &[WAITING, WORKING], state, None)
                .await
                .map_err(db)?
            {
                if state == HANDING_BACK || state == super::model::VERIFYING {
                    tx.append_one(run_event(CHANGED, &m, "sync", json!({"result": result})))
                        .await
                        .map_err(db)?;
                }
                outcome = Moved::Yes;
            }
        }
        Next::Close(state, why) => {
            if let Some(m) = store::move_run(
                tx.conn(),
                &run.id,
                &[WAITING, WORKING, STAGED, QUEUED, HANDING_BACK],
                state,
                why.as_deref(),
            )
            .await
            .map_err(db)?
            {
                tx.append_one(run_event(
                    CLOSED,
                    &m,
                    "sync",
                    closing(&m, result.as_ref(), &jobs),
                ))
                .await
                .map_err(db)?;
                outcome = Moved::Closed;
            }
        }
        Next::Fail(step, class, why) => {
            if let Some(m) = store::fail_run(tx.conn(), &run.id, step, class, &why)
                .await
                .map_err(db)?
            {
                tx.append_one(run_event(
                    CLOSED,
                    &m,
                    "sync",
                    closing(&m, result.as_ref(), &jobs),
                ))
                .await
                .map_err(db)?;
                outcome = Moved::Closed;
            }
        }
    }
    tx.commit().await.map_err(db)?;
    // A run that closed for good (not a failure, which keeps its folder for a retry) leaves Tdarr.
    if outcome == Moved::Closed
        && let Some(after) = store::one(&deps.pool, &run.id).await.map_err(db)?
        && after.state != FAILED
    {
        close(deps, &after).await?;
    }
    Ok(outcome)
}

/// A completed transcode job plus the explicit native health outcome of the same queued file.
fn stock_verdict(record: Option<&crate::engines::WorkerFile>) -> Option<(bool, &'static str)> {
    let f = record?;
    match (f.state?, f.health.as_deref()) {
        ("failed", _) => Some((false, "Tdarr failed the health check")),
        ("done" | "notRequired", Some("Success")) => Some((true, "Tdarr health check passed")),
        ("done" | "notRequired", _) => {
            Some((false, "Tdarr finished without a successful health check"))
        }
        _ => None,
    }
}

/// Where a followed run goes next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    Stay,
    To(&'static str),
    Close(&'static str, Option<String>),
    Fail(Option<i32>, &'static str, String),
}

/// Where a run in Tdarr goes, from what was read: a worker on it, Tdarr's record and its state,
/// result.json and the steps as their evidence says. Pure, for the tests.
#[allow(clippy::too_many_arguments)]
pub fn decide(
    run: &Run,
    worked_on: bool,
    recorded: bool,
    record_state: Option<&str>,
    result: Option<&Value>,
    steps: &[StepRow],
    now: DateTime<Utc>,
    stuck_after: Duration,
) -> Next {
    if run.cancel_asked_at.is_some() {
        return if worked_on {
            Next::Stay
        } else {
            Next::Close(CANCELLED, None)
        };
    }
    if worked_on {
        return if run.state == WORKING {
            Next::Stay
        } else {
            Next::To(WORKING)
        };
    }
    let failed_step = || {
        steps.iter().rfind(|s| s.state == "failed").map(|s| {
            (
                s.index,
                s.evidence
                    .as_ref()
                    .and_then(|e| e["reason"].as_str().map(str::to_string)),
            )
        })
    };
    match (recorded, record_state) {
        (true, Some("done" | "notRequired")) => match result {
            Some(r)
                if r["ok"].as_bool() == Some(true) && r["not_needed"].as_bool() == Some(true) =>
            {
                Next::Close(NOT_NEEDED, r["reason"].as_str().map(str::to_string))
            }
            Some(r) if r["ok"].as_bool() == Some(true) && run.trial => {
                Next::To(super::model::VERIFYING)
            }
            Some(r) if r["ok"].as_bool() == Some(true) => Next::To(HANDING_BACK),
            Some(r) => Next::Fail(
                r["step"].as_i64().map(|s| s as i32),
                STEP,
                r["reason"]
                    .as_str()
                    .unwrap_or("The result is not ok")
                    .to_string(),
            ),
            None => Next::Fail(None, STEP, "No result.json".to_string()),
        },
        (true, Some("failed")) => match (result, failed_step()) {
            (Some(r), _) if r["ok"].as_bool() == Some(false) => Next::Fail(
                r["step"].as_i64().map(|s| s as i32),
                STEP,
                r["reason"].as_str().unwrap_or("Step failed").to_string(),
            ),
            (_, Some((i, why))) => Next::Fail(
                Some(i),
                STEP,
                why.unwrap_or_else(|| "Step failed".to_string()),
            ),
            _ => Next::Fail(None, TDARR, "Tdarr failed the job".to_string()),
        },
        (true, _) => {
            if run.state == WAITING {
                Next::Stay
            } else {
                Next::To(WAITING)
            }
        }
        (false, _) => {
            let seen = run
                .seen_in_tdarr_at
                .or(run.handed_at)
                .unwrap_or(run.created_at);
            if now - seen > stuck_after {
                Next::Fail(None, LOST, "Not in Tdarr".to_string())
            } else {
                Next::Stay
            }
        }
    }
}

/// What a probe says of a file, for the plan: the main video's frame, its Dolby Vision profile
/// and its bitrate, the file's bitrate, the audio tracks' languages and the default track's.
pub fn probe_facts(p: &crate::core::media::Probe, f: &mut flow_run::Facts) {
    let bits = |text: Option<&str>| text.and_then(|b| b.trim().parse::<u64>().ok());
    let video = p.primary_video();
    if let Some(v) = video {
        // The file can have been replaced since the manager parsed its release.
        // Prefer the current primary video stream, never an attached cover.
        if let Some(codec) = v.codec_name.as_deref()
            && let Some(known) =
                singularr_core::policy::MediaInfo::from_arr(codec, "", "", None, "").video_codec
        {
            f.release.video_codec = Some(known);
        }
        f.width = v.width;
        f.height = v.height;
        f.dolby_vision_profile = v
            .side_data_list
            .iter()
            .filter(|d| d["side_data_type"].as_str() == Some("DOVI configuration record"))
            .find_map(|d| d["dv_profile"].as_u64())
            .and_then(|p| u8::try_from(p).ok());
        let tagged = v
            .tags
            .iter()
            .find(|(k, _)| {
                k.eq_ignore_ascii_case("BPS") || k.to_ascii_uppercase().starts_with("BPS-")
            })
            .map(|(_, b)| b.as_str());
        f.video_kbps = bits(v.bit_rate.as_deref())
            .or_else(|| bits(tagged))
            .and_then(|b| u32::try_from(b / 1000).ok());
    }
    let seconds = p.format.seconds().filter(|s| *s > 0.0);
    f.bitrate_kbps = bits(p.format.bit_rate.as_deref())
        .and_then(|b| u32::try_from(b / 1000).ok())
        .or_else(|| {
            let size = f.ctx.size_bytes? as f64;
            Some((size * 8.0 / seconds? / 1000.0) as u32)
        });
    let audio: Vec<&crate::core::media::Stream> = p
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("audio"))
        .collect();
    f.audio_languages = Vec::new();
    for lang in audio.iter().filter_map(|s| s.tags.get("language")) {
        if !f.audio_languages.contains(lang) {
            f.audio_languages.push(lang.clone());
        }
    }
    f.audio_untagged = audio.iter().any(|s| {
        s.tags
            .get("language")
            .is_none_or(|l| l.trim().is_empty() || l.eq_ignore_ascii_case("und"))
    });
    f.default_audio_language = audio
        .iter()
        .find(|s| s.disposition.get("default").copied() == Some(1))
        .and_then(|s| s.tags.get("language").cloned());
}

/// `processing.runs`: one pass of the controller's runs over every worker the controller writes
/// to ([`pass`]).
pub struct RunsJob(pub RunsDeps);

#[async_trait]
impl Handler for RunsJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let deps = RunsDeps {
            journal: self.0.journal.fenced(Arc::new(cx.lease.clone())),
            ..self.0.clone()
        };
        let mut lines = Vec::new();
        for processor in deps
            .engines
            .processors
            .iter()
            .filter(|p| p.kind() == super::controller::WORKER)
        {
            let done = pass(&deps, processor).await.map_err(Failed::from)?;
            lines.push(format!(
                "{}: {} staged, {} handed, {} moved, {} closed",
                processor.id(),
                done.staged,
                done.handed,
                done.moved,
                done.closed
            ));
        }
        Ok(Done::from(lines.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_step_cannot_supply_controller_verification() {
        let step = StepRow {
            run: "trial".into(),
            index: 0,
            kind: "verify".into(),
            state: "waiting".into(),
            started: None,
            ended: None,
            evidence: None,
            tdarr_job: None,
        };
        for malformed in [json!(true), json!([]), Value::Null, json!("not a step")] {
            let steps = steps_now(std::slice::from_ref(&step), &[Some(malformed)], false);
            assert_eq!(steps[0].state, "failed");
            assert_eq!(steps[0].evidence.as_ref().unwrap()["ok"], false);
        }
        for ok in [true, false] {
            let incoming = json!({"ok":ok, "reason":"worker note",
                "handback":{"ok":true,"checks":[{"check":"size","ok":true}]}});
            let steps = steps_now(std::slice::from_ref(&step), &[Some(incoming)], false);
            assert_eq!(steps[0].state, if ok { "done" } else { "failed" });
            assert_eq!(
                steps[0].evidence,
                Some(json!({"ok":ok, "reason":"worker note"}))
            );
        }
    }

    /// A native run's queue file never shares a name with what the graph moves beside it, and
    /// its result.json names the one output, or says why not.
    #[test]
    fn a_native_run_reads_its_output_beside_a_queue_file_it_never_replaces() {
        assert_eq!(native_queue_name("Movie.2001.mkv"), "Movie.2001.source");
        assert_eq!(native_queue_name("noext"), "noext.source");
        assert_eq!(native_queue_name(".hidden"), ".hidden.source");
        for container in ["mkv", "mp4", "webm"] {
            assert_ne!(
                native_queue_name("Movie.2001.mkv"),
                format!("Movie.2001.{container}")
            );
        }
        let dir = std::env::temp_dir().join(format!("singularr-native-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("Movie.2001.source");
        std::fs::write(&input, b"in").unwrap();
        std::fs::write(dir.join("run.json"), b"{}").unwrap();
        let none = native_result(&dir, &input, "mkv", &dir, false);
        assert_eq!(none["ok"], false);
        assert_eq!(
            none["reason"],
            "Tdarr moved no .mkv output into the run folder"
        );
        // A stale success cannot substitute for the output.
        std::fs::write(dir.join("result.json"), r#"{"ok":true}"#).unwrap();
        assert_eq!(native_result(&dir, &input, "mkv", &dir, false), none);
        std::fs::remove_file(dir.join("result.json")).unwrap();
        // Only `<stem>.<container>` above zero bytes is the output: any other file is not.
        std::fs::write(dir.join("Other.mkv"), b"output").unwrap();
        assert_eq!(native_result(&dir, &input, "mkv", &dir, false)["ok"], false);
        std::fs::remove_file(dir.join("result.json")).unwrap();
        std::fs::write(dir.join("Movie.2001.mkv"), b"").unwrap();
        assert_eq!(
            native_result(&dir, &input, "mkv", &dir, false)["reason"],
            "Tdarr's output .mkv in the run folder is empty"
        );
        std::fs::remove_file(dir.join("result.json")).unwrap();
        std::fs::write(dir.join("Movie.2001.mkv"), b"output").unwrap();
        let one = native_result(&dir, &input, "mkv", &dir, false);
        assert_eq!(one["ok"], true);
        assert_eq!(one["output"]["size"], 6);
        assert!(
            one["output"]["path"]
                .as_str()
                .unwrap()
                .ends_with("Movie.2001.mkv")
        );
        assert_eq!(read_json(&dir.join("result.json")), Some(one));
        std::fs::remove_file(dir.join("result.json")).unwrap();
        std::fs::write(dir.join("Movie.2001.mp4"), b"x").unwrap();
        assert_eq!(native_result(&dir, &input, "mp4", &dir, false)["ok"], true);
        std::fs::remove_file(dir.join("result.json")).unwrap();
        std::fs::remove_file(&input).unwrap();
        assert_eq!(
            native_result(&dir, &input, "mkv", &dir, false)["reason"],
            "The queue file is gone from the run folder"
        );
        // A native run goes to its variant's flow and library; any other to the flow's own.
        let two = enqueued_in("conv", "media", Some("v0000000b"), true, "Movie.mkv");
        assert_eq!(
            (
                two.flow.as_str(),
                two.library.as_str(),
                two.queue_name.as_str()
            ),
            (
                "singularr-conv-v0000000b",
                "singularr-conv-v0000000b-media",
                "Movie.source"
            )
        );
        assert_eq!(two.variant.as_deref(), Some("v0000000b"));
        let one = enqueued_in("conv", "media", None, true, "Movie.mkv");
        assert_eq!(
            (one.flow.as_str(), one.library.as_str()),
            ("singularr-conv", "singularr-conv-media")
        );
        let toolkit = enqueued_in("conv", "media", Some("v0000000b"), false, "Movie.mkv");
        assert_eq!(
            (
                toolkit.library.as_str(),
                toolkit.queue_name.as_str(),
                toolkit.variant
            ),
            ("singularr-conv-media", "Movie.mkv", None)
        );
        let mut plan = json!({"steps": []});
        assert!(!native_plan(&plan));
        plan[FRAME] = json!({"native": true});
        assert!(native_plan(&plan));
        assert_eq!(native_container(&plan), "mkv");
        let mp4 = json!({"steps": [{"kind": "container", "settings": {"format": "mp4"}}]});
        assert_eq!(native_container(&mp4), "mp4");
        // A ts, avi or mpg source keeps its own name, so Tdarr's Set container reads its
        // container and gives it timestamps; no output container takes that name.
        assert_eq!(native_queue_name("Show.S01E01.ts"), "Show.S01E01.ts");
        assert_eq!(native_queue_name("Old.AVI"), "Old.AVI");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Finding 7 of review 1: a retry of a native run is judged by its new attempt, not by the
    /// result.json or the output of the one before.
    #[test]
    fn a_retry_after_a_not_ok_result_is_judged_by_the_new_attempt() {
        let dir = std::env::temp_dir().join(format!("singularr-native-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("Film.source");
        std::fs::write(&input, b"in").unwrap();
        std::fs::write(dir.join("run.json"), b"{}").unwrap();
        // Failed cleanup must prevent the next attempt. Never leave the job directory.
        std::fs::create_dir(dir.join("Film.mkv")).unwrap();
        assert!(clear_native_attempt(&dir, &input, "mkv").is_err());
        std::fs::remove_dir(dir.join("Film.mkv")).unwrap();
        assert!(clear_native_attempt(&dir, &input, "../other").is_err());
        assert!(clear_native_attempt(&dir, &dir.join("nested/Film.source"), "mkv").is_err());
        // The first attempt made nothing: not ok.
        assert_eq!(native_result(&dir, &input, "mkv", &dir, false)["ok"], false);
        // The retry: the attempt is cleared, Tdarr makes the output, and that is what is read.
        clear_native_attempt(&dir, &input, "mkv").unwrap();
        std::fs::write(dir.join("Film.mkv"), b"new encode").unwrap();
        let again = native_result(&dir, &input, "mkv", &dir, false);
        assert_eq!(again["ok"], true, "{again}");
        assert_eq!(again["output"]["size"], 10);
        // A second retry: the old output goes too, so the size read is the new encode's.
        clear_native_attempt(&dir, &input, "mkv").unwrap();
        assert!(!dir.join("Film.mkv").exists() && !dir.join("result.json").exists());
        assert!(input.is_file() && dir.join("run.json").is_file());
        std::fs::write(dir.join("Film.mkv"), b"x").unwrap();
        assert_eq!(
            native_result(&dir, &input, "mkv", &dir, false)["output"]["size"],
            1
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Tdarr keys a transcoded file by its output: once the native graph moved the output beside
    /// the queue file, the output is the file whose record is asked; before, none.
    #[test]
    fn tdarr_is_asked_for_the_output_once_the_graph_moved_it() {
        let dir = std::env::temp_dir().join(format!("singularr-record-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("Film.source");
        std::fs::write(&input, b"in").unwrap();
        assert_eq!(native_record_path(&input, "mkv"), None);
        std::fs::create_dir(dir.join("Film.mp4")).unwrap();
        assert_eq!(native_record_path(&input, "mp4"), None);
        std::fs::write(dir.join("Film.mkv"), b"out").unwrap();
        let asked = native_record_path(&input, "mkv").expect("the output");
        assert!(asked.ends_with("Film.mkv"), "{asked}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A native flow that ended before the enqueue's first read: Tdarr's record of the output
    /// answers the enqueue. A plan of the step runner, or no output yet, asks for none.
    #[test]
    fn an_enqueue_is_answered_by_the_output_once_a_native_flow_ended() {
        let dir = std::env::temp_dir().join(format!("singularr-enqueue-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("Film.source");
        std::fs::write(&input, b"in").unwrap();
        let path = input.to_str().unwrap();
        let mut plan = json!({"steps": [{"kind": "container", "settings": {"format": "mp4"}}]});
        plan[FRAME] = json!({"native": true});
        assert_eq!(native_enqueue_record(Some(&plan), path), None);
        std::fs::write(dir.join("Film.mp4"), b"out").unwrap();
        let asked = native_enqueue_record(Some(&plan), path).expect("the output");
        assert!(asked.ends_with("Film.mp4"), "{asked}");
        plan[FRAME] = json!({});
        assert_eq!(native_enqueue_record(Some(&plan), path), None);
        assert_eq!(native_enqueue_record(None, path), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The placement worker binds its receipts to the print the controller records.
    #[test]
    fn the_worker_and_the_controller_print_a_file_alike() {
        let dir = std::env::temp_dir().join(format!("singularr-print-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, size) in [("small", 3u64), ("large", (17u64 << 20) + 5)] {
            let path = dir.join(name);
            let bytes: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(
                fingerprint(&path, size).unwrap(),
                singularr_platform::placement::sampled_print(&std::fs::File::open(&path).unwrap())
                    .unwrap()
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    fn root(id: &str, path: &str) -> Root {
        Root {
            id: id.to_string(),
            path: path.to_string(),
            cache: String::new(),
            reserved: Vec::new(),
        }
    }

    #[test]
    fn a_stock_job_needs_an_explicit_native_health_verdict_and_a_finished_transcode() {
        for (state, health, want) in [
            ("Queued", "Success", None),
            ("Not required", "Success", Some(true)),
            ("Not required", "Queued", Some(false)),
            ("Transcode error", "Success", Some(false)),
        ] {
            let record = crate::engines::tdarr::file_record(
                &json!({"_id":"test","TranscodeDecisionMaker":state,"HealthCheck":health}),
            );
            assert_eq!(stock_verdict(record.as_ref()).map(|x| x.0), want);
        }
    }

    #[test]
    fn a_file_is_staged_under_the_root_of_its_own_dataset() {
        let roots = [
            root("plex", "/srv/main/bridge/queue"),
            root("jellyfin", "/srv/side/bridge/queue"),
        ];
        let both = ["plex".to_string(), "jellyfin".to_string()];
        // A path's dataset is its second folder here: /srv/main, /srv/side.
        let on = |p: &str| {
            let dataset = p.split('/').nth(2).unwrap_or_default().to_string();
            move |r: &Root| r.path.split('/').nth(2) == Some(dataset.as_str())
        };
        let at = |p: &str| root_for(p, &roots, &both, on(p)).map(|r| r.id.clone());
        assert_eq!(
            at("/srv/main/movies/A (2001)/A.mkv").as_deref(),
            Some("plex")
        );
        assert_eq!(at("/srv/side/unsorted/B.mkv").as_deref(), Some("jellyfin"));
        assert_eq!(at("/other/C.mkv"), None);
        // A root the flow does not serve is never one, nor one on another dataset.
        let plex = ["plex".to_string()];
        assert_eq!(
            root_for(
                "/srv/side/movies/D.mkv",
                &roots,
                &plex,
                on("/srv/side/movies/D.mkv")
            ),
            None
        );
        assert_eq!(
            root_for(
                "/srv/main/movies/D.mkv",
                &roots,
                &plex,
                on("/srv/main/movies/D.mkv")
            )
            .map(|r| r.id.as_str()),
            Some("plex")
        );
        let day: DateTime<Utc> = "2026-11-28T12:00:00Z".parse().unwrap();
        assert_eq!(
            recycle_of("/srv/main/bridge/queue", day).as_deref(),
            Some("/srv/main/bridge/_discard/20261128/recycle")
        );
        assert_eq!(recycle_of("/queue", day), None);
        assert!(flow_run::is_run_id(&new_run_id(day)));
        assert!(new_run_id(day).starts_with("20261128T120000Z-"));
    }

    #[test]
    fn a_probe_gives_the_frame_the_profile_the_bitrates_and_the_languages() {
        let probe: crate::core::media::Probe = serde_json::from_value(json!({
            "format": {"format_name": "matroska,webm", "duration": "100.0", "size": "125000000"},
            "streams": [
                {"index": 0, "codec_type": "video", "codec_name": "mjpeg", "width": 600, "height": 900,
                 "disposition": {"attached_pic": 1}},
                {"index": 1, "codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 1600,
                 "tags": {"BPS-eng": "28000000"},
                 "side_data_list": [{"side_data_type": "DOVI configuration record", "dv_profile": 8}]},
                {"index": 2, "codec_type": "audio", "tags": {"language": "eng"}, "disposition": {"default": 1}},
                {"index": 3, "codec_type": "audio", "tags": {"language": "fra"}},
                {"index": 4, "codec_type": "audio", "tags": {"language": "eng"}}
            ]
        }))
        .unwrap();
        let mut f = flow_run::Facts {
            ctx: singularr_core::policy::EvalContext {
                size_bytes: Some(125_000_000),
                ..Default::default()
            },
            ..Default::default()
        };
        probe_facts(&probe, &mut f);
        use singularr_core::release::VideoCodec;
        assert_eq!(f.release.video_codec, Some(VideoCodec::H265));
        f.release.video_codec = Some(VideoCodec::H264);
        probe_facts(&probe, &mut f);
        assert_eq!(f.release.video_codec, Some(VideoCodec::H265));
        // The cover art is no main video; a 3840x1600 picture is of the 2160p class.
        assert_eq!((f.width, f.height), (Some(3840), Some(1600)));
        assert_eq!(f.class(), Some(singularr_core::flow::Height::P2160));
        assert_eq!(f.dolby_vision_profile, Some(8));
        assert_eq!(f.video_kbps, Some(28_000));
        // No bitrate in the container: its size over its running time.
        assert_eq!(f.bitrate_kbps, Some(10_000));
        assert_eq!(f.audio_languages, ["eng", "fra"]);
        assert_eq!(f.default_audio_language.as_deref(), Some("eng"));
    }

    fn queued(id: &str, class: &str, state: &str) -> Run {
        let mut r = Run::listed(
            "tdarr",
            &crate::engines::ProcessorRun {
                job_id: id.to_string(),
                flow: "singularr-a".to_string(),
                trigger: class.to_string(),
                state: state.to_string(),
                created: Utc::now(),
                updated: None,
                finished: None,
                queue_path: None,
                source: None,
                output: None,
                result: None,
                manager_file_id: None,
                replaced: Vec::new(),
                detail: None,
                events: Vec::new(),
                raw: Value::Null,
            },
            super::super::model::Link::default(),
            Utc::now(),
        );
        r.controller = true;
        r.class = Some(class.to_string());
        r
    }

    #[test]
    fn the_queue_admits_by_class_in_order_within_the_limits() {
        let q = QueueSettings {
            hand: 2,
            rule: 3,
            batch: 2,
            all: 0,
            paused: false,
            paused_hand: false,
            paused_rule: false,
            paused_batch: false,
        };
        let open = vec![
            queued("h1", "hand", QUEUED),
            queued("h2", "hand", QUEUED),
            queued("h3", "hand", QUEUED),
            queued("r1", "rule", QUEUED),
            queued("b1", "batch", QUEUED),
        ];
        // One worker: two in all. The hand class goes first, in order.
        let ids = |v: Vec<String>| {
            v.into_iter()
                .map(|id| id.trim_start_matches("tdarr:").to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(admit(&open, &q, 1)), ["h1", "h2"]);
        // Four workers, five in all: the hand class's limit, then the rules, then a batch.
        assert_eq!(ids(admit(&open, &q, 4)), ["h1", "h2", "r1", "b1"]);
        // A run in Tdarr counts against its class and against all.
        let mut busy = open.clone();
        busy[0].state = WORKING.to_string();
        assert_eq!(ids(admit(&busy, &q, 1)), ["h2"]);
        let mut waiting = open.clone();
        for r in &mut waiting[..2] {
            r.state = STAGED.into();
            r.detail = Some(crate::processing::controller::CHANGED.into());
        }
        let one = QueueSettings {
            all: 1,
            ..q.clone()
        };
        assert_eq!(ids(admit(&waiting, &one, 1)), ["h3"]);
        let ready = vec![waiting[0].id.clone(), waiting[1].id.clone()];
        assert_eq!(ids(admit_ready(&waiting, &one, 1, &ready)), ["h1"]);
        waiting[0].act_id = Some(1);
        assert!(admit_ready(&waiting, &one, 1, &ready).is_empty());
        // A paused class is passed over; the whole queue paused admits nothing.
        let mut paused = q.clone();
        paused.paused_hand = true;
        assert_eq!(ids(admit(&open, &paused, 4)), ["r1", "b1"]);
        paused.paused = true;
        assert!(admit(&open, &paused, 4).is_empty());
        assert_eq!(q.in_all(0), 2);
        assert_eq!(QueueSettings { all: 7, ..q }.in_all(4), 7);
    }
}
