//! The processing controller's flows (`.agent/topics/processing-controller.md`, sections 5, 6 and 14):
//! what a person edits to say what processing does to a file, kept with a version per save.
//!
//! Where the flows in force come from is a setting, as the policy's source is
//! (`system.flowsSource`): the folder `SINGULARR_FLOWS` names, read-only, with Import, or the
//! saved flows. The folder holds one file per flow (`<key>.toml`) and the controller's files:
//! `_controller.toml` (the toolkit's launcher, the queue roots with their caches and the folders
//! they hold already, the library template's file) and the template. A folder's flow is in force
//! only when it passes the checks a save holds it to; one that does not is a problem of the
//! folder. The folder is read on a blocking thread, again only when one of its files changed.
//! A start, and a switch of the source to the folder, record each pinned flow whose file changed
//! as the flow's next version, so a run can name a version whatever the source.
//!
//! The queue roots and the library template are settings too (`super::setup`): what the
//! controller file names pins them, and what it leaves out comes from the settings. [`setup`]
//! reads the folder, when there is one, with the settings merged in, so an installation without
//! a flows folder has its queue roots and library template all the same. A controller file that
//! is there and does not read, or a folder that does not, pins both with none in force: the
//! settings come into force only where the file is absent.
//!
//! Nothing here writes to Tdarr. What the compiler writes is shown (it is what Apply will
//! write), next to what Tdarr holds under the flow's ids and the worker libraries the flow
//! replaces. The parity compares the settings those libraries' flows give a file with the flow's
//! own for the file's height and kind; the reader of those worker flows is part of a build with
//! the `bridge-parity` feature alone.

use super::setup::Saved;
use super::store::{self, FlowRow};
use crate::core::journal::{Journal, event};
use crate::engines::WorkerSetup;
#[cfg(feature = "bridge-parity")]
use crate::engines::hush_flows;
use crate::engines::service::EngineSet;
use crate::settings::Settings;
use serde_json::{Value, json};
use singularr_core::flow::compile::{self, Compiled, Controller, Form, Root, Target};
use singularr_core::flow::native::Catalog;
use singularr_core::flow::run::check_stored;
use singularr_core::flow::words::{self, Setting};
use singularr_core::flow::{Flow, Height, Installation, Replaced, StepRunner};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// The setting that says where the flows in force come from: `file` or `saved`.
pub const SOURCE: &str = "system.flowsSource";
/// The controller's file in the flows folder.
pub const CONTROLLER_FILE: &str = "_controller.toml";
/// The journal's kind for a new version of a flow.
pub const SAVED: &str = "processing_flow_saved";
/// The largest file of the flows folder that is read, in bytes.
pub const LARGEST_FILE: u64 = 256 * 1024;
/// This build reads the processing bridge's worker flows, so the parity has them to compare.
pub const READS_WORKER_FLOWS: bool = cfg!(feature = "bridge-parity");

/// Where the flows in force come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The flows folder, read-only.
    File,
    /// The saved flows.
    Saved,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::File => "file",
            Origin::Saved => "saved",
        }
    }
}

/// Where the flows in force come from, as the settings say now.
pub fn origin(settings: &Settings) -> Origin {
    match settings.text(SOURCE).as_deref() {
        Some("file") => Origin::File,
        _ => Origin::Saved,
    }
}

/// A file of the flows folder that is not in force, and why.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct FolderProblem {
    /// The file's name in the folder.
    pub file: String,
    /// What is wrong, in a few words: `Couldn't read`, `Refused`, `Wrong file name`,
    /// `Too large`, `Link outside the folder`, `Not a file`, `No library`, `Name not UTF-8`.
    pub what: String,
    /// The parser's or the check's own text, or the system's word for a read that failed. Shown to
    /// the owner and the keys that hold `processing`.
    pub detail: Option<String>,
}

impl FolderProblem {
    fn new(file: &str, what: &str, detail: Option<String>) -> FolderProblem {
        FolderProblem {
            file: file.to_string(),
            what: what.to_string(),
            detail,
        }
    }
}

/// What the controller file pins of the processing setup the settings otherwise give: the queue
/// roots, when it names any, and the library template, by its file's name, when it names one.
/// A controller file that is there but does not read, or a folder that does not, pins all of it
/// with nothing in force (`unread`): the settings come into force only where the file is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pins {
    pub roots: bool,
    pub template: Option<String>,
    /// What could not be read, as a problem of the folder names it: `.` for the folder, else
    /// [`CONTROLLER_FILE`]. `None` when the file read or is absent.
    pub unread: Option<String>,
}

impl Pins {
    /// Why nothing of the setup is in force while the folder or its controller file does not read.
    pub fn why_unread(&self) -> Option<String> {
        self.unread.as_deref().map(|file| match file {
            "." => "The flows folder could not be read".to_string(),
            file => format!("{file} in the flows folder could not be read"),
        })
    }
}

/// What a read of the flows folder found of its controller file.
enum ControllerRead {
    /// No controller file in the folder.
    Absent,
    Read(Controller),
    /// The folder, or the controller file, is there and could not be read: named as its problem.
    Unread(&'static str),
}

/// What the flows folder holds.
#[derive(Debug, Clone, Default)]
pub struct Folder {
    pub path: String,
    /// The flows in force, by file name, in the order of their names: each read, named by its
    /// key, and passing the checks at save.
    pub flows: Vec<(String, Flow)>,
    /// The controller file, or with the settings merged in ([`setup`]) the setup in force.
    pub controller: Option<Controller>,
    /// The library template the controller file names, or with the settings merged in the
    /// library document they make.
    pub template: Option<Value>,
    /// What the controller file pins.
    pub pins: Pins,
    /// The files that are not in force, each with why.
    pub problems: Vec<FolderProblem>,
}

/// One file of the folder `dir` (its own path, links resolved): no larger than [`LARGEST_FILE`],
/// and a link only to a file inside the folder.
fn read_file(dir: &Path, name: &str) -> Result<String, FolderProblem> {
    let path = dir.join(name);
    let failed =
        |e: std::io::Error| FolderProblem::new(name, "Couldn't read", Some(e.kind().to_string()));
    let link = std::fs::symlink_metadata(&path).map_err(failed)?;
    if link.file_type().is_symlink() {
        let target = std::fs::canonicalize(&path).map_err(failed)?;
        if !target.starts_with(dir) {
            return Err(FolderProblem::new(name, "Link outside the folder", None));
        }
    }
    let meta = std::fs::metadata(&path).map_err(failed)?;
    if !meta.is_file() {
        return Err(FolderProblem::new(name, "Not a file", None));
    }
    if meta.len() > LARGEST_FILE {
        return Err(FolderProblem::new(name, "Too large", None));
    }
    std::fs::read_to_string(&path).map_err(failed)
}

/// Read the flows folder: the controller's file first, then each flow, held to the checks at
/// save with what the controller's file says. A file that does not read or pass is a problem of
/// the folder, never a reason to read none of it. It reads files; call it off the async threads
/// ([`folder`] does).
pub fn read_folder(path: &str) -> Folder {
    Arc::unwrap_or_clone(read_folder_in(path, None, listing(path), None))
}

/// [`read_folder`], with what the settings give merged into what the controller file leaves out
/// before the flows are held to it: the queue roots when it names none, the library template
/// when it names none. Without a controller file the settings give both. A folder or a
/// controller file that does not read gives neither: no queue root is in force.
fn read_folder_in(
    path: &str,
    saved: Option<&Saved>,
    listed: std::io::Result<Listing>,
    reuse: Option<&Fingerprint>,
) -> Arc<Folder> {
    let mut out = Folder {
        path: path.to_string(),
        ..Folder::default()
    };
    let (dir, entries) = match listed {
        Ok(found) => found,
        Err(e) => {
            out.problems.push(FolderProblem::new(
                ".",
                "Couldn't read",
                Some(e.kind().to_string()),
            ));
            out.controller = merge(&mut out, ControllerRead::Unread("."), saved);
            return Arc::new(out);
        }
    };
    let mut names: Vec<String> = Vec::new();
    for name in entries {
        match name.into_string() {
            Ok(name) => names.push(name),
            Err(raw) => out.problems.push(FolderProblem::new(
                &raw.to_string_lossy(),
                "Name not UTF-8",
                None,
            )),
        }
    }
    names.sort();
    // The controller's file first: every flow is held to what it says.
    let mut controller = ControllerRead::Absent;
    if names.iter().any(|n| n == CONTROLLER_FILE) {
        let read = read_file(&dir, CONTROLLER_FILE).and_then(|t| {
            Controller::from_toml(&t).map_err(|e| {
                FolderProblem::new(CONTROLLER_FILE, "Couldn't read", Some(e.to_string()))
            })
        });
        match read {
            Ok(c) => {
                if let Some(file) = &c.library_template {
                    let template = read_file(&dir, file).and_then(|t| {
                        serde_json::from_str::<Value>(&t).map_err(|e| {
                            FolderProblem::new(file, "Couldn't read", Some(e.to_string()))
                        })
                    });
                    match template {
                        Ok(t) if t.is_object() => out.template = Some(t),
                        Ok(_) => out
                            .problems
                            .push(FolderProblem::new(file, "No library", None)),
                        Err(p) => out.problems.push(p),
                    }
                }
                controller = ControllerRead::Read(c);
            }
            Err(p) => {
                out.problems.push(p);
                controller = ControllerRead::Unread(CONTROLLER_FILE);
            }
        }
    }
    out.controller = merge(&mut out, controller, saved);
    // A permission or link change need not change size or modification time.
    // Always read both pins before reusing the parsed flows. Compare the setup
    // in force, including any values taken from settings. No I/O under the lock.
    if let Some(print) = reuse
        && out.problems.is_empty()
    {
        let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = cache.get(path)
            && c.fingerprint == *print
            && c.folder.pins == out.pins
            && c.folder.controller == out.controller
            && c.folder.template == out.template
        {
            return c.folder.clone();
        }
    }
    // The checks at save do not ask for the step runner or a speech service: a flow that needs one is
    // a draft.
    let at = installation(out.controller.as_ref(), false, true);
    for name in names {
        if name.starts_with('_') || !name.ends_with(".toml") {
            continue;
        }
        let text = match read_file(&dir, &name) {
            Ok(text) => text,
            Err(p) => {
                out.problems.push(p);
                continue;
            }
        };
        let flow = match Flow::from_toml(&text) {
            Ok(flow) => flow,
            Err(e) => {
                out.problems.push(FolderProblem::new(
                    &name,
                    "Couldn't read",
                    Some(e.to_string()),
                ));
                continue;
            }
        };
        if format!("{}.toml", flow.key) != name {
            out.problems.push(FolderProblem::new(
                &name,
                "Wrong file name",
                Some(format!(
                    "The file holds the flow `{}`: a flow's file is named by its key.",
                    flow.key
                )),
            ));
            continue;
        }
        if singularr_core::flow::native::ends_like_a_variant(&flow.key) {
            out.problems.push(FolderProblem::new(
                &name,
                "Reserved key. Copy the file under a new name and use that name as the key.",
                Some("Choose a name unrelated to the old key. Verify the copy before retiring the old flow.".into()),
            ));
            continue;
        }
        if let Err(e) = flow.check_save(&at) {
            out.problems
                .push(FolderProblem::new(&name, "Refused", Some(e.to_string())));
            continue;
        }
        out.flows.push((name, flow));
    }
    Arc::new(out)
}

/// What the controller file pins, and with the settings `saved` the controller in force: the
/// file's, with the settings' queue roots and library template where it names none. A folder or
/// a controller file that does not read pins everything and has no controller, as a read of the
/// folder alone has: no queue root and no template are in force, the settings' included.
fn merge(
    out: &mut Folder,
    controller: ControllerRead,
    saved: Option<&Saved>,
) -> Option<Controller> {
    let controller = match controller {
        ControllerRead::Unread(file) => {
            out.pins = Pins {
                roots: true,
                template: None,
                unread: Some(file.to_string()),
            };
            out.template = None;
            return None;
        }
        ControllerRead::Absent => None,
        ControllerRead::Read(c) => Some(c),
    };
    out.pins = Pins {
        roots: controller.as_ref().is_some_and(|c| !c.roots.is_empty()),
        template: controller.as_ref().and_then(|c| c.library_template.clone()),
        unread: None,
    };
    let Some(saved) = saved else {
        return controller;
    };
    let mut merged = controller.unwrap_or_default();
    if !out.pins.roots {
        merged.roots = saved.roots.clone();
    }
    if out.pins.template.is_none() {
        out.template = Some(saved.template.clone());
    }
    Some(merged)
}

/// What a read of the flows folder saw of its files: each one's name, size and time of change.
type Listing = (std::path::PathBuf, Vec<std::ffi::OsString>);
type Fingerprint = Vec<(std::ffi::OsString, u64, Option<SystemTime>)>;

struct Cached {
    fingerprint: Fingerprint,
    folder: Arc<Folder>,
}

/// Each flows folder as it was last read, by its path, with what its files were then. A process
/// has one; the tests have one each.
static CACHE: Mutex<BTreeMap<String, Cached>> = Mutex::new(BTreeMap::new());
/// The most folders the cache keeps.
const MOST_CACHED: usize = 64;

// The cache and the controller must use the same complete directory listing.
// Even one missing entry could be the controller that pins the queue roots.
fn listed_names(
    entries: impl Iterator<Item = std::io::Result<std::fs::DirEntry>>,
) -> std::io::Result<Vec<std::ffi::OsString>> {
    entries.map(|entry| entry.map(|e| e.file_name())).collect()
}

fn listing(path: &str) -> std::io::Result<Listing> {
    let dir = std::fs::canonicalize(path)?;
    let entries = listed_names(std::fs::read_dir(&dir)?)?;
    Ok((dir, entries))
}

fn fingerprint((dir, entries): &Listing) -> Fingerprint {
    let mut out: Fingerprint = entries
        .iter()
        .map(|name| {
            let meta = std::fs::metadata(dir.join(name)).ok();
            (
                name.clone(),
                meta.as_ref().map_or(0, std::fs::Metadata::len),
                meta.and_then(|m| m.modified().ok()),
            )
        })
        .collect();
    out.sort();
    out
}

/// The folder as last read when its files and the settings it took are the same, else read
/// again. The cache is not held while the files are read: the settings read what it pins
/// ([`cached`]) on the async threads.
fn folder_now(path: &str, fresh: bool, saved: Option<&Saved>) -> Arc<Folder> {
    let listed = listing(path);
    let print = listed.as_ref().map(fingerprint).unwrap_or_default();
    let folder = read_folder_in(path, saved, listed, (!fresh).then_some(&print));
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= MOST_CACHED && !cache.contains_key(path) {
        cache.clear();
    }
    cache.insert(
        path.to_string(),
        Cached {
            fingerprint: print,
            folder: folder.clone(),
        },
    );
    folder
}

/// Read the folder on a blocking thread; a thread that fails reads as a folder that could not
/// be read.
async fn read_off_thread(path: &str, fresh: bool, saved: Option<Saved>) -> Arc<Folder> {
    let path = path.to_string();
    match tokio::task::spawn_blocking(move || folder_now(&path, fresh, saved.as_ref())).await {
        Ok(folder) => folder,
        Err(e) => {
            tracing::warn!(error = %e, "the flows folder could not be read");
            Arc::new(Folder {
                problems: vec![FolderProblem::new(".", "Couldn't read", None)],
                ..Folder::default()
            })
        }
    }
}

/// Read the controller and its template on every pass. Reuse parsed flows until
/// the listing or effective setup changes, or until Import asks for a fresh read.
/// The files are read on a blocking thread.
pub async fn folder(path: &str, fresh: bool) -> Arc<Folder> {
    read_off_thread(path, fresh, None).await
}

/// The processing setup in force: the flows folder `path` names, when it names one, with the
/// settings' queue roots and library template where its controller file names none; without a
/// folder, the settings' alone. Its controller is set, so the compiler says what is missing (a
/// queue root) rather than that a file is, but for a folder or a controller file that does not
/// read: that pins the setup with nothing in force ([`Pins::unread`]). Read again as [`folder`]
/// is, and when a setting it took changed.
pub async fn setup(path: Option<&str>, settings: &Settings, fresh: bool) -> Arc<Folder> {
    let saved = Saved::of(settings);
    match path {
        Some(path) => read_off_thread(path, fresh, Some(saved)).await,
        None => Arc::new(Folder {
            controller: Some(Controller {
                roots: saved.roots,
                ..Controller::default()
            }),
            template: Some(saved.template),
            ..Folder::default()
        }),
    }
}

/// The flows folder at `path` as last read, without reading it: what the settings show pinned.
/// `None` before its first read.
pub fn cached(path: &str) -> Option<Arc<Folder>> {
    CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(path)
        .map(|c| c.folder.clone())
}

/// The flow in its JSON form, as a version's body holds it.
pub fn body_of(flow: &Flow) -> Value {
    serde_json::to_value(flow).unwrap_or(Value::Null)
}

/// A flow in force, with what is stored of it.
#[derive(Debug, Clone)]
pub struct InForce {
    pub flow: Flow,
    /// The version that holds this content. `None`: the pinned file changed since a start
    /// recorded it.
    pub version: Option<i32>,
    pub stored: Option<FlowRow>,
    /// The pinned file it is read from.
    pub file: Option<String>,
}

/// The flows in force: the folder's while it is the source, else the saved ones.
pub async fn in_force(
    pool: &PgPool,
    origin: Origin,
    folder: Option<&Folder>,
) -> Result<Vec<InForce>, sqlx::Error> {
    let rows = store::flows(pool).await?;
    Ok(match (origin, folder) {
        (Origin::File, Some(folder)) => folder
            .flows
            .iter()
            .map(|(name, flow)| {
                let row = rows.iter().find(|r| r.key == flow.key);
                let body = body_of(flow);
                InForce {
                    version: row
                        .filter(|r| r.body == body && r.steps_hash == flow.steps_hash())
                        .map(|r| r.current_version),
                    stored: row.cloned(),
                    flow: flow.clone(),
                    file: Some(name.clone()),
                }
            })
            .collect(),
        (Origin::File, None) => Vec::new(),
        (Origin::Saved, _) => rows
            .into_iter()
            .filter_map(|r| match Flow::from_json(r.body.clone()) {
                Ok(flow) => Some(InForce {
                    flow,
                    version: Some(r.current_version),
                    stored: Some(r),
                    file: None,
                }),
                Err(e) => {
                    tracing::warn!(flow = %r.key, error = %e, "a saved flow does not read");
                    None
                }
            })
            .collect(),
    })
}

/// The version and its journal entry share the caller's transaction.
pub(super) async fn save_in(
    tx: &mut crate::core::journal::JournalTx,
    flow: &Flow,
    source: &str,
    author: &str,
) -> Result<i32, sqlx::Error> {
    let body = body_of(flow);
    let hash = flow.steps_hash();
    let version = store::save_flow(
        tx.conn(),
        &flow.key,
        &flow.name,
        &body,
        &hash,
        source,
        author,
    )
    .await?;
    tx.append_one(event(
        SAVED,
        "flow",
        &flow.key,
        author,
        json!({"key": flow.key, "name": flow.name, "version": version, "source": source,
                   "steps_hash": hash}),
    ))
    .await?;
    Ok(version)
}

/// Save flows as their next versions, each with its event, in one transaction: all of them or
/// none. Answers each one's version, in the order given.
pub async fn save_all(
    pool: &PgPool,
    journal: &Journal,
    flows: &[&Flow],
    source: &str,
    author: &str,
) -> Result<Vec<i32>, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let mut versions = Vec::with_capacity(flows.len());
    for flow in flows {
        let version = save_in(&mut tx, flow, source, author).await?;
        versions.push(version);
    }
    tx.commit().await?;
    Ok(versions)
}

/// Save a flow as its next version, with its event, in one transaction. Answers the version.
pub async fn save(
    pool: &PgPool,
    journal: &Journal,
    flow: &Flow,
    source: &str,
    author: &str,
) -> Result<i32, sqlx::Error> {
    let versions = save_all(pool, journal, &[flow], source, author).await?;
    Ok(versions.first().copied().unwrap_or_default())
}

/// Record every pinned flow whose file differs from its newest version as the flow's next
/// version (`file`, by `file:<name>`). A flow that cannot be recorded is named in the log, and
/// the others are recorded all the same. Answers how many were recorded.
pub async fn record_pinned(
    pool: &PgPool,
    journal: &Journal,
    folder: &Folder,
) -> Result<usize, sqlx::Error> {
    let rows = store::flows(pool).await?;
    let mut recorded = 0;
    for (name, flow) in &folder.flows {
        let body = body_of(flow);
        if rows
            .iter()
            .any(|r| r.key == flow.key && r.body == body && r.steps_hash == flow.steps_hash())
        {
            continue;
        }
        match save(pool, journal, flow, "file", &format!("file:{name}")).await {
            Ok(_) => recorded += 1,
            Err(e) => {
                tracing::warn!(file = %name, error = %e, "a pinned processing flow could not be recorded");
            }
        }
    }
    Ok(recorded)
}

/// The step runner of the Tdarr worker `service`, as its setup was last read: the installed
/// version, `Some(None)` when it has none. `None`: no such worker, or its setup was not read yet.
pub fn runner_installed(engines: &EngineSet, service: &str) -> Option<Option<String>> {
    let worker = engines.processors.iter().find(|p| p.id() == service)?;
    worker.setup().map(|s| s.step_runner.clone())
}

/// Whether that worker runs the steps of this build's flows ([`singularr_runner::fits`]).
pub fn runner_fits(engines: &EngineSet, service: &str) -> Option<bool> {
    runner_installed(engines, service).map(|v| v.as_deref().is_some_and(singularr_runner::fits))
}

/// Whether a language can be confirmed by speech before a run is handed over: a Whisper service is
/// connected ([`super::speech`]).
pub fn speech(engines: &EngineSet) -> bool {
    engines
        .subtitles
        .as_ref()
        .is_some_and(|s| s.whisper.is_some())
}

/// What the installation offers a flow: the controller's launcher and queue roots, with the
/// folders each root holds already, whether Tdarr has the step runner (`runner`), and whether a
/// speech service is connected (`speech`). A launcher the controller file names goes before the step
/// runner. The workspace supplies the selected folder library ids from the current catalog when
/// checking a handoff.
pub fn installation(
    controller: Option<&Controller>,
    runner: bool,
    speech: bool,
) -> Installation<'_> {
    let roots: &[Root] = match controller {
        Some(c) => &c.roots,
        None => &[],
    };
    let toolkit = controller.is_some_and(|c| c.launcher.is_some());
    // The existing toolkit contract includes its own speech recognition. Keep that
    // compatibility decision here. The step runner has none: Singularr listens for it.
    let runner = if toolkit {
        StepRunner::WithSpeech
    } else if runner {
        StepRunner::Steps
    } else {
        StepRunner::Unavailable
    };
    Installation {
        toolkit,
        runner,
        speech,
        roots,
        folder_libraries: &[],
    }
}

/// The flow compiles to the native form on this folder (S3 of #254): its controller names no
/// launcher, and Tdarr's own plugins make every step of it. Its Apply reads Tdarr's plugin catalog
/// first.
pub fn native_on(flow: &Flow, folder: Option<&Folder>) -> bool {
    folder
        .and_then(|f| f.controller.as_ref())
        .is_some_and(|c| c.launcher.is_none())
        && flow.native()
}

/// The flow compiles to the step runner's form on this folder: its controller names no launcher,
/// and a step of it is none Tdarr's own plugins make. Its Apply reads which step runner Tdarr has
/// first.
pub fn runner_on(flow: &Flow, folder: Option<&Folder>) -> bool {
    folder
        .and_then(|f| f.controller.as_ref())
        .is_some_and(|c| c.launcher.is_none())
        && flow.output.to != singularr_core::flow::To::CheckOnly
        && !flow.native()
}

/// What the compiler writes for the flow, with the folder's controller and template; why not
/// when it cannot. A stored flow is held to the checks of its fields first, so nothing it holds
/// that a save would refuse reaches a plugin input: the refusal names the flow's setting. A
/// draft (a step that needs the step runner, where no node runs it) is never written: "Needs the
/// step runner". The native form and the step runner's take Tdarr's plugin catalog, as read
/// ([`native_on`], [`runner_on`]): a step runner of another version than this build writes for is
/// refused, naming the version to install. `speech`: a speech service is connected ([`speech`]).
/// Nothing is written while the flows folder or its controller file does not read: Apply then neither
/// writes nor removes a library.
pub fn written(
    flow: &Flow,
    folder: Option<&Folder>,
    catalog: Option<&Catalog>,
    speech: bool,
) -> Result<Compiled, String> {
    let folder = folder.ok_or("No flows folder")?;
    if let Some(why) = folder.pins.why_unread() {
        return Err(why);
    }
    let controller = folder.controller.as_ref().ok_or("No controller file")?;
    check_stored(flow).map_err(|e| e.to_string())?;
    let installed = catalog.and_then(|c| c.plugins.get(compile::STEP_PLUGIN));
    if let Some(old) = installed.filter(|v| !singularr_runner::fits(v))
        && runner_on(flow, Some(folder))
    {
        return Err(format!(
            "Tdarr has the step runner {old}, and the flow needs {}",
            singularr_runner::VERSION
        ));
    }
    if let Some(draft) = flow.draft(&installation(Some(controller), installed.is_some(), speech)) {
        return Err(draft.to_string());
    }
    let stock = flow.output.to == singularr_core::flow::To::CheckOnly;
    let native = native_on(flow, Some(folder));
    let runner = runner_on(flow, Some(folder));
    let launcher = match controller.launcher.as_deref() {
        Some(path) => path,
        None if stock || native || runner => "",
        None => return Err("No toolkit launcher. Stock Tdarr supports one Verify step with the Check only destination.".into()),
    };
    let template = folder.template.as_ref().ok_or("No library template")?;
    let target = Target {
        form: if stock {
            Form::StockHealth
        } else if native {
            Form::Native
        } else if runner {
            Form::Runner
        } else {
            Form::Toolkit
        },
        launcher,
        template,
        roots: &controller.roots,
        catalog,
    };
    compile::compile(flow, &target).map_err(|e| e.to_string())
}

/// A worker library or flow, by its id and its name.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct Named {
    pub id: String,
    pub name: String,
}

fn named(d: &Value) -> Named {
    let id = d["_id"].as_str().unwrap_or_default().to_string();
    Named {
        name: d["name"]
            .as_str()
            .map_or_else(|| id.clone(), str::to_string),
        id,
    }
}

/// The worker library whose folder this is, as the worker holds it.
fn library_at<'a>(setup: &'a WorkerSetup, folder: &str) -> Option<&'a Value> {
    setup.documents.libraries.iter().find(|d| {
        d["folder"]
            .as_str()
            .map(|f| f.trim_end_matches(['/', '\\']))
            == Some(folder)
    })
}

/// The worker flow of the library at this folder.
fn runs_of<'a>(setup: &'a WorkerSetup, folder: &str) -> Option<&'a Value> {
    library_at(setup, folder)
        .and_then(|l| l["flowId"].as_str())
        .and_then(|id| setup.flow_document(id))
}

/// A worker library a flow replaces, with the flow it runs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct ReplacedLibrary {
    pub folder: String,
    /// `None`: the worker holds no library with this folder.
    pub library: Option<Named>,
    pub flow: Option<Named>,
}

/// The worker libraries a flow replaces, by their folders, with their flows.
pub fn replaced(flow: &Flow, setup: &WorkerSetup) -> Vec<ReplacedLibrary> {
    flow.replaces
        .iter()
        .map(|r| ReplacedLibrary {
            folder: r.folder.clone(),
            library: library_at(setup, &r.folder).map(named),
            flow: runs_of(setup, &r.folder).map(named),
        })
        .collect()
}

/// One setting compared: the flow's value and the worker flow's.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct Compared {
    pub key: String,
    /// The flow's value. `None`: the flow does not set it.
    pub flow: Option<String>,
    /// The worker flow's value. `None`: its nodes do not give it.
    pub live: Option<String>,
    /// The worker flow's node it was read from.
    pub node: Option<String>,
    pub same: bool,
    /// Why they differ, as the flow says. `None` for a setting that is the same, or a
    /// difference the flow does not explain.
    pub why: Option<String>,
}

/// One worker library a flow replaces, its flow, and the settings compared for its files.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct LibraryParity {
    pub folder: String,
    /// `movie` or `episode`: what the library's files are.
    pub kind: Option<String>,
    /// `1080p` or `2160p`.
    pub height: Option<String>,
    pub library: Option<Named>,
    pub flow: Option<Named>,
    pub settings: Vec<Compared>,
    /// The settings that differ, and of those the ones the flow does not explain.
    pub differences: usize,
    pub unexplained: usize,
}

/// What a file of this height goes through in a worker flow, setting by setting, with the node
/// each one is read from.
#[cfg(feature = "bridge-parity")]
fn worker_settings(
    runs: Option<&Value>,
    folder: &str,
    height: Option<Height>,
) -> Vec<(Setting, String)> {
    runs.map(|f| {
        hush_flows::settings(f, folder, height)
            .into_iter()
            .map(|r| (r.setting, r.node))
            .collect()
    })
    .unwrap_or_default()
}

/// Without the bridge's reader, no worker flow is read.
#[cfg(not(feature = "bridge-parity"))]
fn worker_settings(
    _runs: Option<&Value>,
    _folder: &str,
    _height: Option<Height>,
) -> Vec<(Setting, String)> {
    Vec::new()
}

/// The flow's settings against the flows of the worker libraries it replaces, library by
/// library, for the height and kind of each library's files. A library that takes files of
/// every height is compared at each height when either side's settings for its files differ by
/// height: a setting by height is never compared at none. Empty in a build that reads no worker
/// flows ([`READS_WORKER_FLOWS`]).
pub fn parity(flow: &Flow, setup: &WorkerSetup) -> Vec<LibraryParity> {
    if !READS_WORKER_FLOWS {
        return Vec::new();
    }
    let mut out = Vec::new();
    for r in &flow.replaces {
        let runs = runs_of(setup, &r.folder);
        let by_height = r.height.is_none()
            && (words::settings(flow, Some(Height::P1080), r.kind)
                != words::settings(flow, Some(Height::P2160), r.kind)
                || worker_settings(runs, &r.folder, Some(Height::P1080))
                    != worker_settings(runs, &r.folder, Some(Height::P2160)));
        if by_height {
            out.extend(Height::ALL.map(|h| compare(flow, setup, r, Some(h))));
        } else {
            out.push(compare(flow, setup, r, r.height));
        }
    }
    out
}

/// One replaced library's parity for its files of one height (`None`: of every height). Two
/// values are the same when their words and their numbers are ([`words::same`]).
fn compare(
    flow: &Flow,
    setup: &WorkerSetup,
    r: &Replaced,
    height: Option<Height>,
) -> LibraryParity {
    let mine = words::settings(flow, height, r.kind);
    let runs = runs_of(setup, &r.folder);
    let theirs = worker_settings(runs, &r.folder, height);
    let mut keys: Vec<&str> = mine.iter().map(|s| s.key.as_str()).collect();
    for (t, _) in &theirs {
        if !keys.contains(&t.key.as_str()) {
            keys.push(&t.key);
        }
    }
    let settings: Vec<Compared> = keys
        .into_iter()
        .map(|key| {
            let ours = mine.iter().find(|s| s.key == key).map(|s| s.value.clone());
            let read = theirs.iter().find(|(t, _)| t.key == key);
            let worker = read.map(|(t, _)| t.value.clone());
            let same = match (&ours, &worker) {
                (Some(a), Some(b)) => words::same(a, b),
                (None, None) => true,
                _ => false,
            };
            Compared {
                key: key.to_string(),
                why: (!same)
                    .then(|| r.why.get(key).or_else(|| flow.why.get(key)).cloned())
                    .flatten(),
                flow: ours,
                live: worker,
                node: read.map(|(_, n)| n.clone()),
                same,
            }
        })
        .collect();
    LibraryParity {
        folder: r.folder.clone(),
        kind: r.kind.map(|k| k.label().to_string()),
        height: height.map(|h| h.label().to_string()),
        library: library_at(setup, &r.folder).map(named),
        flow: runs.map(named),
        differences: settings.iter().filter(|c| !c.same).count(),
        unexplained: settings
            .iter()
            .filter(|c| !c.same && c.why.is_none())
            .count(),
        settings,
    }
}

#[cfg(test)]
mod listing_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn cached_pins_need_a_readable_source_even_when_size_and_mtime_match() {
        use std::fs;
        use std::os::unix::fs::symlink;
        let parent = std::env::temp_dir().join(format!(
            "flow-access-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = parent.join("flows");
        let inputs = dir.join("inputs");
        fs::create_dir_all(&inputs).unwrap();
        let path = dir.to_str().unwrap();
        let template = "_library.json";
        // The same file through two paths. Only the inside path can be read.
        // This also works when the test runs as root and chmod cannot deny access.
        for (name, body) in [
            (
                CONTROLLER_FILE,
                "library_template = \"_library.json\"\n[[root]]\nid = \"media\"\npath = \"/media/queue\"\ncache = \"/media/cache\"\n",
            ),
            (template, r#"{"containerFilter":"mkv"}"#),
        ] {
            fs::write(inputs.join(name), body).unwrap();
            fs::hard_link(inputs.join(name), parent.join(name)).unwrap();
            symlink(inputs.join(name), dir.join(name)).unwrap();
        }
        let print = fingerprint(&listing(path).unwrap());
        let point = |name: &str, at: &Path| {
            fs::remove_file(dir.join(name)).unwrap();
            symlink(at.join(name), dir.join(name)).unwrap();
            assert_eq!(fingerprint(&listing(path).unwrap()), print);
        };
        let read = || folder_now(path, false, None);
        let first = read();
        assert_eq!(first.controller.as_ref().unwrap().roots[0].id, "media");
        assert!(Arc::ptr_eq(&first, &read()));
        point(CONTROLLER_FILE, &parent);
        let blocked = read();
        assert_eq!(blocked.pins.unread.as_deref(), Some(CONTROLLER_FILE));
        assert!(blocked.controller.is_none() && blocked.template.is_none());
        point(CONTROLLER_FILE, &inputs);
        assert_eq!(read().controller.as_ref().unwrap().roots[0].id, "media");
        point(template, &parent);
        let missing = read();
        assert!(missing.template.is_none());
        assert!(missing.problems.iter().any(|p| p.file == template));
        point(template, &inputs);
        let recovered = read();
        assert!(recovered.problems.is_empty());
        assert_eq!(
            recovered.template.as_ref().unwrap()["containerFilter"],
            "mkv"
        );
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn an_incomplete_listing_never_enables_saved_roots_and_an_empty_folder_recovers() {
        let dir = std::env::temp_dir().join(format!(
            "flow-listing-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.to_str().unwrap();
        let saved = Saved {
            roots: vec![Root {
                id: "media".into(),
                path: "/queue".into(),
                cache: "/cache".into(),
                reserved: Vec::new(),
            }],
            template: json!({}),
        };
        let unread = folder_now(path, false, Some(&saved));
        assert_eq!(unread.pins.unread.as_deref(), Some("."));
        assert!(unread.controller.is_none());
        std::fs::create_dir(&dir).unwrap();
        let empty = folder_now(path, false, Some(&saved));
        assert!(empty.pins.unread.is_none());
        assert_eq!(empty.controller.as_ref().unwrap().roots[0].id, "media");
        assert!(Arc::ptr_eq(&empty, &folder_now(path, false, Some(&saved))));
        let file = dir.join("notes.txt");
        std::fs::write(&file, "notes").unwrap();
        let partial = listed_names(std::fs::read_dir(&dir).unwrap().chain(std::iter::once(Err(
            std::io::ErrorKind::PermissionDenied.into(),
        ))));
        let failed = read_folder_in(
            path,
            Some(&saved),
            partial.map(|names| (dir.clone(), names)),
            None,
        );
        assert_eq!(failed.pins.unread.as_deref(), Some("."));
        assert!(failed.controller.is_none() && failed.template.is_none());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        assert!(folder_now(path, false, Some(&saved)).controller.is_none());
    }
}
