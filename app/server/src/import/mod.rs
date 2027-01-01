//! Native import (GitHub #13, `.agent/topics/import-design.md`): a finished download a confirmed grab
//! names, taken into the Native library the grab was for. It records the import, examines the
//! download, matches its files to the title, its exact episodes and its cut, decides each against
//! what the library holds and names where each would go; then the placement worker places each
//! named file into its empty slot ([`place`], part 2). The workspace itself writes nothing outside
//! the database: a library is written by the worker alone, once the owner switches its `place`
//! on, and the import stays open at `placed` for the media server (part 3).
//!
//! - **The record.** One import per grab act (`native_imports.grab_act_id`), written with the
//!   grab's facts in one transaction: a second pass, a restart or a second process finds the row
//!   and writes nothing ([`store::start`]).
//! - **The pass.** `singularr:imports` (kind `import.pass`) every 15 s while the sync runs, and at
//!   once after a `download_completed` and after the end of a placement. The job goes on with an
//!   import it moved until one waits ([`run`]); [`pass`] moves each one step. A step reads what it
//!   needs, then writes its result by compare and set on the import's revision, its row locked
//!   with `FOR UPDATE SKIP LOCKED`, with its events: a step another writer passed writes nothing.
//! - **Holds.** An archived library, one no longer Native, one without a Plex section; a
//!   download a manager claims or moved to another category; a download outside
//!   `SINGULARR_NATIVE_DOWNLOAD_ROOT`, or whose folder is not its own (a torrent's save folder, a
//!   folder another download shares, one that overlaps the library): the import waits with the
//!   reason, read again each pass. A newer revision of the library changes nothing until the
//!   owner uses it. A download removed and added again under the grab's hash (its added time
//!   another, or none where the grab holds one) is not the grab's: its import holds, before
//!   anything of it is read, until the grab's instance is listed again. A torrent's folder that
//!   holds more than its client lists holds too.
//! - **Next look.** A wait that seldom changes (an upgrade held, a current file unknown, a title
//!   record TMDB did not give) is read again later, not at every pass; a change of the library,
//!   Retry and Use current settings bring the look forward. A pass lists each destination once
//!   and stops starting steps past its time budget.
//! - **Read only.** Downloads and libraries are opened read-only, folder by folder, following no
//!   link (`singularr_platform::storage::tree`). The files read once are read again by their
//!   version at each pass: a download that changed is examined again.

pub mod changes;
pub mod decide;
pub mod evidence;
pub mod examine;
pub mod folder;
pub mod manual;
pub mod matching;
pub mod model;
pub mod name;
pub mod place;
pub mod replacements;
pub mod server;
pub mod store;
pub mod subtitles;
pub mod upgrade;
pub mod watch;

use self::decide::{Found, Verdict};
use self::examine::Exam;
use self::matching::{Matched, Title};
use self::model::{FileRow, ImportLibrary, ImportRow, ImportView};
use self::name::Naming;
use crate::acquire::schedule;
use crate::acquire::wanted::lane_of;
use crate::catalog::configuration::Mode;
use crate::catalog::cuts::{self, Cut};
use crate::catalog::defined::{self, LibraryDefinition};
use crate::catalog::file_releases;
use crate::catalog::ingest::Assess;
use crate::catalog::model::TitleKind;
use crate::catalog::own;
use crate::catalog::reading::ReadingDeps;
use crate::core::config::Config;
use crate::core::error::AppError;
use crate::core::journal::{Journal, NewEvent, event};
use crate::core::outbox::{ACT_CONFIRMED, ACT_FAILED};
use crate::core::runtime::{self, Cx, Done, Failed, Handler};
use crate::core::units;
use crate::engines::access::PLACEMENT;
use crate::lifecycle::client_folders;
use crate::metadata::MetadataProvider;
use crate::metadata::service::ProviderSet;
use crate::policy::PolicyHandle;
use crate::policy::conventions::{self as naming, Side, Unsettled};
use crate::policy::saved::{self, SaveError};
use async_trait::async_trait;
use serde_json::{Value, json};
use singularr_core::convention::{PLACEHOLDER_TITLE, is_placeholder_title};
use singularr_core::decision::Wanted;
use singularr_core::edition::EditionList;
use singularr_core::policy::{Lane, Policy};
use singularr_core::profile::{Convention, Model};
use singularr_platform::storage::{folders, tree};
use singularr_sdk::numbers::at_tmdb;
use sqlx::PgPool;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

/// The key of the imports' schedule in the job runtime.
pub const JOB: &str = "singularr:imports";
/// The kind of its job: its handler.
pub const KIND: &str = "import.pass";
/// How often a pass runs.
pub const EVERY: Duration = Duration::from_secs(15);
/// Open imports one pass moves at most: the ones looked at longest ago.
const BATCH: i64 = 50;
/// Who a pass's changes are by.
pub const ACTOR: &str = "imports";

pub const NO_WORKER: &str = "Needs the library placement worker";
pub const READ_ONLY: &str = "Read-only";
pub const ARCHIVED: &str = "Library archived";
pub const NO_SECTION: &str = "Needs a media server library";
pub const NOT_MAPPED: &str = "Download folder not mapped";
pub const INCOMPLETE: &str = "Download incomplete";
pub const CHANGED: &str = "Download changed";
pub const UNREADABLE: &str = "Download not readable";
pub const REMOVED: &str = "Download removed";
pub const NO_EPISODES: &str = "Episode list unavailable";
pub const NO_RUNTIME: &str = "Running time unavailable";
pub const NO_PROFILE: &str = "Quality profile unavailable";
pub const CANCELED: &str = "Canceled";
pub const NOT_NATIVE: &str = "Library not Native";
pub const NO_OWN_FOLDER: &str = "Download has no folder of its own";
pub const SHARED: &str = "Download folder shared";
pub const OVERLAP: &str = "Download folder overlaps the library";
pub const CATEGORY: &str = "Download category changed";
pub const RETRIED: &str = "Retry already requested";
pub const ADDED_AGAIN: &str = "Download added again";
pub const PLACING: &str = "Placement in progress";
pub const PACKED: &str = "Archives not unpacked yet";
pub const STILL_SHARED: &str = "Moved once the torrent stops seeding";

/// What holds an import while the manager its side is named after does not say how it names
/// files: the manager's name and these words.
pub fn naming_unread(manager: &str) -> String {
    format!("{manager} naming unavailable")
}

/// How long after a Retry another is refused.
const RETRY_COOLDOWN: i64 = 30;
/// How long an import waits for a tool to unpack a torrent's archives, in minutes.
const UNPACKING: i64 = 10;
/// Steps a run takes with one import: every state from its record to its read-back, and a few more.
const STEPS: usize = 12;
/// How long a pass starts steps: past it, the imports left wait for the next pass.
const BUDGET: Duration = Duration::from_secs(60);

/// The wait classes that need nothing of the owner: an installation without the placement worker,
/// what clears on its own (a copy the worker has in hand among it) or waits for a later part.
/// Activity shows them as Waiting, not as needing attention. `place` read-only is the owner's to
/// switch on: it needs attention.
pub const EXPECTED: [&str; 8] = [
    "no_placement_worker",
    "incomplete",
    "download_changed",
    "upgrade_held",
    "protected",
    "receipt_pending",
    "unpacking",
    "still_shared",
];

/// Whether a wait of this class needs nothing of the owner.
pub fn expected(class: &str) -> bool {
    EXPECTED.contains(&class)
}

/// The wait classes that mostly clear by themselves: a record a service gives later, a worker or
/// a media server that comes back. Activity shows them as needing attention; no channel is told.
const PASSING: [&str; 11] = [
    "no_running_time",
    "no_episode_list",
    "naming_unread",
    "placement_check",
    "worker_offline",
    "sync_off",
    "plex_unavailable",
    "plex_scan_refused",
    "plex_file_unopened",
    "not_in_plex",
    server::UNREAD,
];

/// Whether only the owner can end a wait of this class: the channels are told.
pub fn needs_owner(class: &str) -> bool {
    !expected(class) && !PASSING.contains(&class)
}

/// When a pass looks again at an import that waits so, in seconds: later for a wait that seldom
/// changes, with a growing pause for a title record TMDB did not give; `None`: the next pass.
fn next_look(class: &str, waited: i64) -> Option<i64> {
    match class {
        "upgrade_held" | "other_length" | "protected" | "current_unknown" | "several_folders" => {
            Some(15 * 60)
        }
        "no_running_time" | "no_episode_list" => Some(waited.clamp(60, 60 * 60)),
        // A manager that did not say how it names files is asked again, at most each quarter hour.
        "naming_unread" => Some(waited.clamp(60, 15 * 60)),
        // A copy the worker has in hand: its receipt is read again each minute.
        "receipt_pending" => Some(60),
        "unpacking" => Some(30),
        "still_shared" => Some(10 * 60),
        _ => None,
    }
}

/// The classes of an import whose better file waits for the owner, or for the library's setting.
pub const REPLACES: [&str; 2] = ["upgrade_held", "other_length"];

pub fn replaces(class: Option<&str>) -> bool {
    class.is_some_and(|c| REPLACES.contains(&c))
}

/// The quality profile a file is judged by: its edition's own, else the import's.
fn lane_for<'p>(cuts: &[Cut], file: &FileRow, policy: &'p Policy, lane: &'p Lane) -> &'p Lane {
    let cut = cuts
        .iter()
        .find(|c| file.cut.as_deref() == Some(c.key.as_str()));
    lane_of(cut, policy, None).unwrap_or(lane)
}

/// What an open import waits for: a stable class and the reason in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    pub class: &'static str,
    pub reason: String,
}

impl Wait {
    pub fn of(class: &'static str, reason: &str) -> Wait {
        Wait {
            class,
            reason: reason.to_string(),
        }
    }
}

/// The class of a file's reason to wait.
pub fn class_of(reason: &str) -> &'static str {
    match reason {
        decide::UPGRADE_HELD => "upgrade_held",
        decide::OTHER_LENGTH => "other_length",
        decide::PROTECTED => "protected",
        decide::SEVERAL => "several_folders",
        decide::UNKNOWN => "current_unknown",
        name::OCCUPIED => "occupied",
        name::UNAVAILABLE => "folder_unavailable",
        r if r.starts_with(name::NO_ROOM) => "no_room",
        _ => "waiting",
    }
}

/// What the import pass runs with.
#[derive(Clone)]
pub struct ImportDeps {
    pub pool: PgPool,
    pub journal: Journal,
    /// `SINGULARR_NATIVE_DOWNLOAD_ROOT`: the folder of completed downloads as the workspace sees
    /// it.
    pub downloads: Option<String>,
    /// The folders an import may read: that one, and the further ones given.
    pub given: Vec<String>,
    pub policy: PolicyHandle,
    pub editions: Arc<EditionList>,
    pub metadata: Arc<ProviderSet>,
    /// The integrations' names by id: who claims a download.
    pub names: Arc<HashMap<String, String>>,
    /// The held videos' probes, kept from pass to pass while each video's version stands.
    pub probes: decide::Probes,
    /// `SINGULARR_PLACEMENT_SOCKET`: the placement worker's socket.
    pub socket: Option<std::path::PathBuf>,
    /// What Singularr may do with each integration, read again at each pass: the worker's
    /// `place` among them.
    pub access: Arc<crate::engines::access::AccessBook>,
    /// The outbox the placements' acts are enqueued in.
    pub outbox: crate::core::outbox::Outbox,
    /// The media server's part (part 3): the servers the read-back reads and scans. `None`:
    /// an import stands at `placed` as part 2 left it. Its managers are those a side's naming
    /// is taken from (`policy::conventions`); `None`: none is asked.
    pub media: Option<Arc<crate::engines::service::EngineSet>>,
    /// The model a first save of the naming conventions starts from: the policy in force, read
    /// as a model.
    pub seed: Arc<dyn Fn() -> Model + Send + Sync>,
    /// Singularr's own reading of the libraries' folders, which ends an import: no media server has
    /// to list its files. `None`: the media server's listing ends it.
    pub reading: Option<ReadingDeps>,
}

impl ImportDeps {
    pub fn of(
        config: &Config,
        pool: PgPool,
        journal: Journal,
        policy: PolicyHandle,
        editions: Arc<EditionList>,
        metadata: Arc<ProviderSet>,
    ) -> ImportDeps {
        tree::held::given(config.native_storage.given());
        let socket = config
            .placement_socket
            .clone()
            .map(std::path::PathBuf::from);
        let access = Arc::new(crate::engines::access::access_book(
            config,
            &crate::core::outbound::Allowlist::default(),
        ));
        let outbox = place::own(
            crate::core::outbox::Outbox::new(pool.clone(), journal.clone()),
            place::Placing::own(
                pool.clone(),
                access.clone(),
                socket.clone(),
                config.sync.enabled,
            ),
        );
        let types: HashMap<String, crate::core::config::IntegrationType> = config
            .integrations
            .iter()
            .map(|i| (i.id.clone(), i.kind))
            .collect();
        let in_force = policy.clone();
        let seed: Arc<dyn Fn() -> Model + Send + Sync> = Arc::new(move || {
            saved::imported_by(&in_force.current().policy, |id| types.get(id).copied())
        });
        let mut deps = ImportDeps {
            pool,
            journal,
            downloads: config.native_storage.downloads.clone(),
            given: config.native_storage.given(),
            policy,
            editions,
            metadata,
            names: Arc::new(
                config
                    .integrations
                    .iter()
                    .map(|i| (i.id.clone(), i.name.clone()))
                    .collect(),
            ),
            probes: decide::Probes::default(),
            socket,
            access,
            outbox,
            media: None,
            seed,
            reading: None,
        };
        deps.outbox = place::with_upgrade(deps.outbox.clone(), &deps, config.sync.enabled);
        deps
    }

    /// The same, with the media server's part: the engines' media servers.
    pub fn with_media(mut self, engines: Arc<crate::engines::service::EngineSet>) -> ImportDeps {
        self.media = Some(engines);
        self
    }

    /// The same, with Singularr's own reading of the libraries' folders.
    pub fn with_reading(mut self, config: &Config, assess: Arc<dyn Assess>) -> ImportDeps {
        self.reading = Some(ReadingDeps {
            pool: self.pool.clone(),
            journal: self.journal.clone(),
            assess,
            metadata: self.metadata.clone(),
            roots: config.native_storage.clone(),
        });
        self
    }

    /// The reading, its writes fenced as the import's are.
    fn reader(&self) -> Option<ReadingDeps> {
        self.reading.clone().map(|r| ReadingDeps {
            journal: self.journal.clone(),
            ..r
        })
    }
}

/// An event of an import, on its download: the Activity timeline reads it as the download's own.
fn ev(kind: &str, row: &ImportRow, actor: &str, extra: Value) -> NewEvent {
    let mut body = json!({
        "import": row.id,
        "grab": row.grab_act_id,
        "name": row.release,
        "client": row.client,
        "title": row.title,
        "title_id": row.title_id,
        "kind": row.kind,
        "tmdb_id": row.tmdb_id,
        "season": row.season,
        "episodes": row.episodes,
        "library": row.library_id,
    });
    if let (Some(b), Value::Object(more)) = (body.as_object_mut(), extra) {
        b.extend(more);
    }
    event(kind, "download", &row.download_id, actor, body)
}

/// What one pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    pub started: usize,
    pub moved: usize,
}

impl Report {
    /// Its line on the Jobs page.
    pub fn line(&self) -> String {
        format!(
            "{} started, {} moved",
            units::counted(self.started as i64, "import", "imports"),
            self.moved
        )
    }
}

/// One pass: the replacements and their originals (`replacements`), an import for each completed
/// download a confirmed grab names, then one step for each
/// open import due a look, those looked at longest ago first, until the pass's time budget.
pub async fn pass(deps: &ImportDeps) -> Result<Report, sqlx::Error> {
    over(deps, 1).await
}

/// The same, and on with each import it moved while its next step waits for nothing: a finished
/// download comes from its record to its placement in one run.
pub async fn run(deps: &ImportDeps) -> Result<Report, sqlx::Error> {
    over(deps, STEPS).await
}

async fn over(deps: &ImportDeps, steps: usize) -> Result<Report, sqlx::Error> {
    // What the owner switched since the last pass, the placement worker's `place` among it.
    deps.access.load(&deps.pool).await?;
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let started = store::start(tx.conn()).await?;
    let events: Vec<NewEvent> = started
        .iter()
        .map(|r| {
            ev(
                "import_started",
                r,
                ACTOR,
                json!({"revision": r.library_revision, "edition": r.edition}),
            )
        })
        .collect();
    if !events.is_empty() {
        tx.append(events).await?;
    }
    tx.commit().await?;
    let mut report = Report {
        started: started.len(),
        ..Report::default()
    };
    // Before the steps: a replacement queued now is read at this pass's look.
    if let Err(e) = replacements::pass(deps).await {
        tracing::warn!(error = %e, "the pass over replacements did not finish");
    }
    if let Err(e) = changes::pass(deps).await {
        tracing::warn!(error = %e, "the pass over changed library files did not finish");
    }
    if let Err(e) = watch::check(deps).await {
        tracing::warn!(error = %e, "the check of the kept files did not finish");
    }
    let begun = std::time::Instant::now();
    let listings = decide::Listings::default();
    for row in store::take_open(&deps.pool, BATCH).await? {
        let mut due = Some(row);
        for _ in 0..steps {
            let Some(row) = due.take().filter(|_| begun.elapsed() <= BUDGET) else {
                break;
            };
            store::looked(&deps.pool, row.id).await?;
            if !step(deps, &row, &listings).await? {
                break;
            }
            report.moved += 1;
            // The worker has a file in hand: the end of its act asks for the next run.
            due = store::due(&deps.pool, row.id)
                .await?
                .filter(|r| r.state != "placing" && r.wait_class.is_none());
        }
    }
    // After the steps: a file they placed gets its subtitles now.
    if let Err(e) = subtitles::pass(deps).await {
        tracing::warn!(error = %e, "the pass over subtitles did not finish");
    }
    if let Err(e) = server::listed(deps).await {
        tracing::warn!(error = %e, "the imported files were not announced");
    }
    if let Err(e) = server::read_soon(deps).await {
        tracing::warn!(error = %e, "the media server was not asked for a new read");
    }
    Ok(report)
}

/// What one step makes of an import.
#[derive(Debug, Clone)]
struct Next {
    state: String,
    wait: Option<Wait>,
    closed_why: Option<String>,
    files: Vec<FileRow>,
    content_path: Option<String>,
    size_bytes: Option<i64>,
    library_revision: i64,
    /// The step in words, for the timeline: `1 video file, 2 skipped`.
    detail: Option<String>,
    /// The acts of placement to enqueue with the step, by file: each file's act is recorded on it.
    acts: Vec<(i32, crate::core::outbox::NewAct)>,
    /// Events of the step beside its move: a file imported.
    events: Vec<NewEvent>,
    /// When the pass looks again, in seconds, when the step says (the read-back's schedule).
    look: Option<i64>,
    /// The import closes `imported`: its fulfillments are written with it.
    fulfill: bool,
    /// A replacement nobody confirmed: written only within its library's limit.
    within_limit: bool,
    /// The owner whose match of the files this step writes.
    matched_by: Option<String>,
}

impl Next {
    /// The import as it is, without a wait: each step says its own.
    fn of(row: &ImportRow, files: &[FileRow]) -> Next {
        Next {
            state: row.state.clone(),
            wait: None,
            closed_why: None,
            files: files.to_vec(),
            content_path: row.content_path.clone(),
            size_bytes: row.size_bytes,
            library_revision: row.library_revision,
            detail: None,
            acts: Vec::new(),
            events: Vec::new(),
            look: None,
            fulfill: false,
            within_limit: false,
            matched_by: None,
        }
    }

    fn to(mut self, state: &str) -> Next {
        self.state = state.to_string();
        self
    }

    fn waiting(mut self, wait: Wait) -> Next {
        self.wait = Some(wait);
        self
    }

    fn closed(mut self, state: &str, why: &str) -> Next {
        self.state = state.to_string();
        self.wait = None;
        self.closed_why = Some(why.to_string());
        self
    }

    fn detail(mut self, detail: String) -> Next {
        self.detail = Some(detail);
        self
    }
}

/// One step of one import, written when it changed something.
async fn step(
    deps: &ImportDeps,
    row: &ImportRow,
    listings: &decide::Listings,
) -> Result<bool, sqlx::Error> {
    let files = store::files(&deps.pool, row.id).await?;
    let next = plan(deps, row, &files, listings).await?;
    commit(deps, row, &files, next, ACTOR).await
}

/// Write a step's result by compare and set on the import's revision, with its events. Nothing
/// changed, or another writer moved the import since it was read: nothing is written, but a wait
/// that seldom changes is looked at again later.
async fn commit(
    deps: &ImportDeps,
    row: &ImportRow,
    files: &[FileRow],
    mut next: Next,
    actor: &str,
) -> Result<bool, sqlx::Error> {
    let wait = next.wait.as_ref().map(|w| (w.class, w.reason.as_str()));
    let had = row.wait_class.as_deref().zip(row.wait_reason.as_deref());
    let files_changed = next.files != files;
    let same_class = row.wait_class.as_deref() == wait.map(|(class, _)| class);
    let waited = row
        .waiting_since
        .filter(|_| same_class)
        .map_or(0, |since| (chrono::Utc::now() - since).num_seconds());
    // An import at `placed` waits for the media server's part. With it, the move to `placed` looks
    // again at once, so the read-back runs on its schedule from the start (the scan at 0 s, the
    // reads at 10 s and 30 s); without it, an import at `placed` is looked at seldom.
    let look = next.look.or(match wait {
        Some((class, _)) => next_look(class, waited),
        None if next.state == "placed"
            && row.state != "placed"
            && (deps.media.is_some() || deps.reading.is_some()) =>
        {
            Some(0)
        }
        None if next.state == "placed" => Some(15 * 60),
        None => None,
    });
    if next.state == row.state
        && wait == had
        && !files_changed
        && next.content_path == row.content_path
        && next.size_bytes == row.size_bytes
        && next.library_revision == row.library_revision
        && next.closed_why == row.closed_why
        && next.acts.is_empty()
        && next.events.is_empty()
    {
        if let Some(seconds) = look {
            store::look_later(&deps.pool, row.id, seconds).await?;
        }
        return Ok(false);
    }
    let mut tx = deps.journal.begin(&deps.pool).await?;
    if !store::hold(tx.conn(), row.id, row.revision).await?
        || (next.within_limit && !replacements::room(tx.conn(), &row.library_id).await?)
    {
        return Ok(false);
    }
    store::write(
        tx.conn(),
        row.id,
        &store::Write {
            state: &next.state,
            wait,
            closed_why: next.closed_why.as_deref(),
            content_path: next.content_path.as_deref(),
            size_bytes: next.size_bytes,
            library_revision: next.library_revision,
            next_look: look,
        },
    )
    .await?;
    if let Some(owner) = &next.matched_by {
        // A closed import the match opens again: the only open one of its download.
        if store::another_open(tx.conn(), &row.client, &row.download_id, row.id).await? {
            return Ok(false);
        }
        store::matched_by(tx.conn(), row.id, owner).await?;
    }
    // Each placement's act in the transaction of its intent. A key or an open key another act
    // holds writes nothing: the next pass looks again. A scan (no file's, ordinal -1) whose
    // folder another act holds is left out, and the step is written without it: its wait and
    // its next look stand, and the read-back's schedule asks the next one. Its attempt stays
    // unused: the next keys follow the highest attempt used (`store::scans`), so a round written
    // in part never asks a key another folder's scan holds.
    for (ordinal, new) in std::mem::take(&mut next.acts) {
        let act = match deps.outbox.enqueue(&mut tx, new).await {
            Ok(
                crate::core::outbox::Enqueued::New(act) | crate::core::outbox::Enqueued::Same(act),
            ) => act,
            Ok(crate::core::outbox::Enqueued::Open(_))
            | Err(crate::core::outbox::EnqueueError::Mismatch(_))
                if ordinal < 0 =>
            {
                continue;
            }
            Ok(crate::core::outbox::Enqueued::Open(_))
            | Err(crate::core::outbox::EnqueueError::Mismatch(_)) => return Ok(false),
            Err(crate::core::outbox::EnqueueError::Db(e)) => return Err(e),
        };
        if let Some(f) = next.files.iter_mut().find(|f| f.ordinal == ordinal) {
            f.act_id = Some(act.id);
        }
    }
    if files_changed {
        store::put_files(tx.conn(), row.id, &next.files).await?;
        store::in_server(tx.conn(), row.id, &next.files).await?;
    }
    if next.fulfill {
        // The library holds it now: the scheduled search reads the title again.
        schedule::title_due(tx.conn(), &row.library_id, row.tmdb_id).await?;
        next.events
            .extend(wanted_from_now(tx.conn(), deps, row, &next.files, actor).await?);
        // Its folder goes where its quality profile has one.
        let placed = next
            .files
            .iter()
            .find_map(|f| f.destination.as_deref().filter(|_| f.state == "in_server"));
        if let Some(file) = placed {
            let of = (row.kind.as_str(), row.tmdb_id, row.title.as_str());
            changes::folder::follow_profile(tx.conn(), &row.library_id, of, Some(file), actor)
                .await?;
        }
        let (written, gone) = fulfill(&mut tx, row, &next.files).await?;
        next.events.extend(written);
        if gone {
            next.detail = Some("Request no longer open".to_string());
        }
    }
    let mut events = Vec::new();
    // An import Plex now lists in full is `in_server`, then closed `imported` in the same step.
    if next.fulfill && row.state == "placed" {
        events.push(ev(
            "import_moved",
            row,
            actor,
            json!({"from": "placed", "to": "in_server", "detail": next.closed_why}),
        ));
    }
    let unmatched = next.state == "unmatched" && row.state != "unmatched";
    if next.state != row.state {
        let kind = match next.state.as_str() {
            "unmatched" => "import_unmatched",
            "refused" => "import_refused",
            "failed" => "import_failed",
            "not_needed" | "cancelled" | "imported" => "import_closed",
            _ => "import_moved",
        };
        let reason = next.closed_why.clone().or_else(|| {
            next.wait
                .as_ref()
                .map(|w| w.reason.clone())
                .filter(|_| unmatched)
        });
        let mut body =
            json!({"from": row.state, "to": next.state, "detail": next.detail, "reason": reason});
        match next.state.as_str() {
            "placed" => body["placed"] = place::placed_facts(row, &next.files),
            // A refusal beside a placed file is recorded as no failed release.
            "refused" => body["kept"] = json!(next.files.iter().any(|f| model::kept(&f.state))),
            _ => {}
        }
        events.push(ev(kind, row, actor, body));
    }
    if let Some((class, reason)) = wait
        && wait != had
        && !unmatched
    {
        events.push(ev(
            "import_waiting",
            row,
            actor,
            json!({"state": next.state, "class": class, "reason": reason}),
        ));
    }
    events.append(&mut next.events);
    if !events.is_empty() {
        tx.append(events).await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// The editions a movie's import brought beside what the library held are wanted from now on
/// (`cuts::came`). A replacement changes no list: its edition was held before.
async fn wanted_from_now(
    conn: &mut sqlx::PgConnection,
    deps: &ImportDeps,
    row: &ImportRow,
    files: &[FileRow],
    actor: &str,
) -> Result<Vec<NewEvent>, sqlx::Error> {
    let mut events = Vec::new();
    if row.show() {
        return Ok(events);
    }
    let standard = &deps.editions.default_edition().key;
    for f in files.iter().filter(|f| f.state == "in_server") {
        if f.decided().is_some_and(|d| d.replaced.is_some()) {
            continue;
        }
        let Some(key) = f.cut.as_deref() else {
            continue;
        };
        let label = f.cut_label.clone().or_else(|| {
            let known = deps.editions.label(key);
            known.map(str::to_string)
        });
        let cut = Cut::of(key, label.unwrap_or_else(|| key.to_string()));
        // The owner said that it is another edition than its release says: it stays that one.
        if let (Some(title), Some(to)) = (row.title_id, &f.destination)
            && f.by_hand()
            && deps.editions.read_file(f.name()).key != cut.key
        {
            file_releases::set_edition(&mut *conn, title, to, Some(&cut.label)).await?;
        }
        let library = &row.library_id;
        let came = cuts::came(&mut *conn, library, row.tmdb_id, &cut, standard, actor).await?;
        if let Some((before, after)) = came {
            events.push(event(
                "title_editions_changed",
                "title",
                row.title_id
                    .map_or_else(|| format!("movie-{}", row.tmdb_id), |id| id.to_string()),
                actor,
                json!({
                    "title_id": row.title_id, "kind": "movie", "tmdb_id": row.tmdb_id,
                    "title": row.title, "library": library, "before": before, "after": after,
                    "import": row.id,
                }),
            ));
        }
    }
    Ok(events)
}

/// The fulfillments of an import that closes `imported`, in its transaction: one per request it
/// serves and scope (the movie, or each episode of its files in Plex), written when no import
/// wrote it before, each with its event `request_fulfilled`; the request is told at once. A
/// portal request no longer open (declined, removed) is not fulfilled: `true` says so.
async fn fulfill(
    tx: &mut crate::core::journal::JournalTx,
    row: &ImportRow,
    files: &[FileRow],
) -> Result<(Vec<NewEvent>, bool), sqlx::Error> {
    let mut scopes: Vec<(String, i32)> = Vec::new();
    for f in files.iter().filter(|f| f.state == "in_server") {
        if row.show() {
            for e in &f.episodes {
                scopes.push((format!("s{}e{e}", f.season.unwrap_or(0)), f.ordinal));
            }
        } else if scopes.is_empty() {
            scopes.push(("movie".to_string(), f.ordinal));
        }
    }
    let mut references = Vec::new();
    let mut gone = false;
    if let Some(intent) = row.intent_id {
        if store::wanted(tx.conn(), intent).await? {
            references.push((format!("intent:{intent}"), "request_intent", intent));
        } else {
            gone = true;
        }
    }
    if let Some(request) = row.request_id {
        references.push((format!("request:{request}"), "request", request));
    }
    let mut events = Vec::new();
    for (reference, subject, id) in &references {
        for (scope, ordinal) in &scopes {
            if store::fulfill(tx.conn(), reference, scope, row.id, *ordinal).await? {
                events.push(event(
                    "request_fulfilled",
                    subject,
                    id,
                    ACTOR,
                    json!({"reference": reference, "scope": scope, "import": row.id,
                           "library": row.library_id, "title": row.title, "tmdb": row.tmdb_id}),
                ));
            }
        }
        if *subject == "request_intent" {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(crate::requests::native::CHANNEL)
                .bind(id.to_string())
                .execute(tx.conn())
                .await?;
        }
    }
    Ok((events, gone))
}

/// The download of an import that is still to be examined, as its client lists it. When nothing
/// lies where the client's path says, the client may name its folders by paths of its own: the
/// download is looked for in the completed downloads folder, and found, it is listed there.
async fn listed_here(
    deps: &ImportDeps,
    row: &ImportRow,
) -> Result<Option<store::Listed>, sqlx::Error> {
    let listed = store::listed(&deps.pool, row).await?;
    if let Some(l) = listed.as_ref().filter(|l| l.same && l.state != "moving")
        && let Some((root, path)) = deps.downloads.as_deref().zip(l.content_path.as_deref())
        && client_folders::find(
            &deps.pool,
            root,
            &row.client,
            path,
            l.size_bytes,
            row.protocol == "torrent",
        )
        .await?
    {
        return store::listed(&deps.pool, row).await;
    }
    Ok(listed)
}

/// Where an import's content lies below a folder it may read: that folder, and the path below it.
fn mapped(deps: &ImportDeps, content: Option<&str>) -> Option<(String, String)> {
    mapped_content(&deps.given, content)
}

fn mapped_content(given: &[String], content: Option<&str>) -> Option<(String, String)> {
    let content = content?.trim_end_matches('/');
    given.iter().find_map(|root| {
        let below = match content.strip_prefix(root.as_str())? {
            "" => "",
            below => below.strip_prefix('/')?,
        };
        folders::valid_relative(below).then(|| (root.clone(), below.to_string()))
    })
}

/// A library destination's folder as the workspace sees it.
pub fn destination_path(d: &defined::LibraryDestination) -> String {
    let root = d.root.trim_end_matches('/');
    match d.relative.trim_matches('/') {
        "" => root.to_string(),
        below => format!("{root}/{below}"),
    }
}

/// Whether `path` is `folder` or lies inside it.
fn within(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// What holds an import whatever its step: its library archived, no longer Native or without a
/// Plex section; its download claimed by a manager or moved to another category; its download
/// outside the download root, or in a folder that is not its own: a torrent's save folder, a
/// folder another listed download's content shares, a folder that holds or lies in one of the
/// library's destinations. Else the library's definition at the import's revision.
async fn hold(
    deps: &ImportDeps,
    row: &ImportRow,
    listed: Option<&store::Listed>,
    content: Option<&str>,
) -> Result<Result<LibraryDefinition, Wait>, sqlx::Error> {
    route_hold(&deps.pool, &deps.given, &deps.names, row, listed, content).await
}

/// This is also the read-only rehearsal. No file, connector or worker call belongs here.
async fn route_hold(
    pool: &PgPool,
    given: &[String],
    names: &HashMap<String, String>,
    row: &ImportRow,
    listed: Option<&store::Listed>,
    content: Option<&str>,
) -> Result<Result<LibraryDefinition, Wait>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let Some(now) = defined::read(&mut conn, &row.library_id)
        .await?
        .filter(|l| !l.archived)
    else {
        return Ok(Err(Wait::of("library_archived", ARCHIVED)));
    };
    if now.definition.choices.mode != Mode::Native {
        return Ok(Err(Wait::of("not_native", NOT_NATIVE)));
    }
    let Some(at) = defined::at(&mut conn, &row.library_id, row.library_revision).await? else {
        return Ok(Err(Wait::of("library_archived", ARCHIVED)));
    };
    drop(conn);
    if let Some(l) = listed {
        if let Some(owner) = &l.owner {
            let name = names.get(owner).unwrap_or(owner);
            return Ok(Err(Wait {
                class: "claimed",
                reason: format!("Claimed by {name}"),
            }));
        }
        if !l.category_kept {
            return Ok(Err(Wait::of("category_changed", CATEGORY)));
        }
        // Removed and added again under its hash, or listed with no added time where the grab
        // holds one: not the download the grab named, as far as can be told.
        if !l.same {
            return Ok(Err(Wait::of("added_again", ADDED_AGAIN)));
        }
    }
    let Some(content) = content
        // A download that is the whole folder of them is none.
        .filter(|_| {
            mapped_content(given, content).is_some_and(|(_, b)| row.from_folder() || !b.is_empty())
        })
        .map(|c| c.trim_end_matches('/'))
    else {
        return Ok(Err(Wait::of("not_mapped", said(row, NOT_MAPPED))));
    };
    if row.from_folder() {
        return Ok(match folder::standing(pool, row, &at.definition).await? {
            Some(wait) => Err(wait),
            None => Ok(at.definition),
        });
    }
    // The save folder the client lists, else the one it listed when the import was made.
    let saved = listed
        .and_then(|l| l.save_path.as_deref())
        .or(row.save_path.as_deref())
        .map(|p| p.trim_end_matches('/'));
    if row.protocol == "torrent" && saved == Some(content) {
        return Ok(Err(Wait::of("no_own_folder", NO_OWN_FOLDER)));
    }
    if store::shared(pool, row, content).await? {
        return Ok(Err(Wait::of("shared_folder", SHARED)));
    }
    if at
        .definition
        .destinations
        .iter()
        .map(destination_path)
        .any(|d| within(content, &d) || within(&d, content))
    {
        return Ok(Err(Wait::of("library_overlap", OVERLAP)));
    }
    Ok(Ok(at.definition))
}

/// The words of a wait or an end, for files no download client brought.
fn said(row: &ImportRow, words: &'static str) -> &'static str {
    match words {
        _ if !row.from_folder() => words,
        NOT_MAPPED => "Folder not given to Singularr",
        INCOMPLETE => "Still being copied",
        CHANGED => "Files changed",
        UNREADABLE => "Files not readable",
        REMOVED => "Files removed",
        _ => words,
    }
}

/// The step an import stands at.
async fn plan(
    deps: &ImportDeps,
    row: &ImportRow,
    files: &[FileRow],
    listings: &decide::Listings,
) -> Result<Next, sqlx::Error> {
    let mut next = Next::of(row, files);
    // A placement under way or done is read whatever the download does now.
    match row.state.as_str() {
        "placing" => return place::placing(deps, row, next).await,
        "placed" => return server::placed(deps, row, next).await,
        _ => {}
    }
    let listed = if row.state == "found" {
        listed_here(deps, row).await?
    } else {
        store::listed(&deps.pool, row).await?
    };
    // Until it is examined, the grab's download is read where its client lists it now.
    if row.state == "found"
        && let Some(l) = listed.as_ref().filter(|l| l.same)
    {
        next.content_path = l.content_path.clone().or(next.content_path);
        next.size_bytes = Some(l.size_bytes);
    }
    let library = match hold(deps, row, listed.as_ref(), next.content_path.as_deref()).await? {
        Ok(library) => library,
        Err(wait) => return Ok(next.waiting(wait)),
    };
    let Some((root, below)) = mapped(deps, next.content_path.as_deref()) else {
        return Ok(next.waiting(Wait::of("not_mapped", said(row, NOT_MAPPED))));
    };
    match row.state.as_str() {
        "found" => Ok(examine_step(row, next, listed.as_ref(), &root, &below).await),
        "examined" | "unmatched" | "matched" | "decided" | "named" => {
            match verify(&root, &below, files, listed.is_some()).await {
                Verified::Same => {}
                Verified::Changed => return Ok(changed(row, next)),
                Verified::Removed => {
                    let left = unplaced(&next.files);
                    let closed = next.closed("failed", said(row, REMOVED));
                    return Ok(match left {
                        Some(left) => closed.detail(left),
                        None => closed,
                    });
                }
                Verified::Unreadable => {
                    return Ok(next.waiting(Wait::of("download_unreadable", said(row, UNREADABLE))));
                }
            }
            match row.state.as_str() {
                "examined" => match_step(deps, row, next).await,
                "unmatched" => {
                    let short = |f: &FileRow| f.reason.as_deref() == Some(matching::TOO_SHORT);
                    let why = if !row.by_hand() && files.iter().any(short) {
                        matching::TOO_SHORT
                    } else {
                        matching::NEEDS_MATCH
                    };
                    Ok(next.waiting(Wait::of("unmatched", why)))
                }
                "matched" => decide_step(deps, row, next, &library, listings).await,
                "decided" => name_step(deps, row, next, &library, listings).await,
                _ => place::named(deps, row, next, &root).await,
            }
        }
        _ => Ok(next),
    }
}

/// A download changed since its examination: examined again, its files read anew. A file placed
/// before stays as it is, with its receipt; beside it the others stay as they were until the
/// examination replaces them, so an import that closes meanwhile names the files not placed.
fn changed(row: &ImportRow, next: Next) -> Next {
    let words = said(row, CHANGED);
    let mut next = next
        .to("found")
        .waiting(Wait::of("download_changed", words));
    if !next.files.iter().any(|f| model::kept(&f.state)) {
        next.files.clear();
    }
    next.detail(words.to_string())
}

/// What an import with placed files says when it ends with files left unplaced: `1 of 2 files
/// placed; not placed: ...`. Nothing when no file is placed or none is left.
fn unplaced(files: &[FileRow]) -> Option<String> {
    let placed = files.iter().filter(|f| model::kept(&f.state)).count();
    let left: Vec<String> = files
        .iter()
        .filter(|f| f.to_import() && !model::kept(&f.state) && f.state != "not_needed")
        .map(|f| f.name().to_string())
        .collect();
    if placed == 0 || left.is_empty() {
        return None;
    }
    Some(format!(
        "{placed} of {} files placed; not placed: {}",
        placed + left.len(),
        left.join(", ")
    ))
}

/// An import whose download is gone or refused beside its placed files: it stands placed when no
/// other file was to place, with the rows of the examination that read the download (`examined`)
/// where one did; else it closes as `state` with `why`, names the files not placed and keeps its
/// rows as they were, so a Retry finds them still to place (the same at the examination and at
/// the read before a step).
fn beside_left(
    next: Next,
    examined: Option<Vec<FileRow>>,
    left: Option<String>,
    state: &str,
    why: &str,
) -> Next {
    match (left, examined) {
        (Some(left), _) => next.closed(state, why).detail(left),
        (None, Some(files)) => Next { files, ..next }.to("placed"),
        (None, None) => next.to("placed"),
    }
}

/// A download examined again beside the files placed before: a placed file and its receipt stay
/// as they are, and the examination does not bring its source back. The others keep their
/// examined ordinals, or take the next free ones where a placed file holds one.
fn beside_placed(placed: Vec<FileRow>, examined: Vec<FileRow>) -> Vec<FileRow> {
    let mut taken: std::collections::BTreeSet<i32> = placed.iter().map(|f| f.ordinal).collect();
    let mut free = placed
        .iter()
        .chain(&examined)
        .map(|f| f.ordinal + 1)
        .max()
        .unwrap_or(0);
    let mut files = placed;
    for mut f in examined {
        if files
            .iter()
            .any(|p| model::kept(&p.state) && p.source == f.source)
        {
            continue;
        }
        if !taken.insert(f.ordinal) {
            f.ordinal = free;
            free += 1;
            taken.insert(f.ordinal);
        }
        files.push(f);
    }
    files.sort_by_key(|f| f.ordinal);
    files
}

async fn examine_step(
    row: &ImportRow,
    next: Next,
    listed: Option<&store::Listed>,
    root: &str,
    below: &str,
) -> Next {
    // A torrent its client moves or checks again is not done.
    if listed.is_some_and(|l| l.state == "moving" || l.status.as_deref() == Some("checking")) {
        return next.waiting(Wait::of("incomplete", INCOMPLETE));
    }
    // The files placed before stand: an examination again reads the others beside them, and an
    // import with nothing left to examine stands placed with them.
    let placed: Vec<FileRow> = next
        .files
        .iter()
        .filter(|f| model::kept(&f.state))
        .cloned()
        .collect();
    let kept = !placed.is_empty();
    // The files to place beside them before this examination, not placed: named if it ends.
    let left = unplaced(&next.files);
    let removed = said(row, REMOVED);
    let exam = match &row.picked {
        Some(picks) => examine::picked(root, below, picks).await,
        None => examine::examine(root, below, next.size_bytes, row.protocol == "torrent").await,
    };
    match exam {
        Ok(Exam::Files(files)) => {
            let files = beside_placed(placed, files);
            let videos = files.iter().filter(|f| f.state == "examined").count();
            let skipped = files.iter().filter(|f| f.state == "skipped").count();
            let mut words = units::counted(videos as i64, "video file", "video files");
            if skipped > 0 {
                words.push_str(&format!(", {skipped} skipped"));
            }
            if kept && videos == 0 {
                // No video left beside the placed files: a file that was to place is gone.
                return beside_left(next, Some(files), left, "failed", removed);
            }
            Next { files, ..next }.to("examined").detail(words)
        }
        Ok(Exam::Refused(why, files)) if kept => beside_left(
            next,
            Some(beside_placed(placed, files)),
            left,
            "refused",
            &why,
        ),
        Ok(Exam::Refused(why, _))
            if why == examine::ARCHIVE
                && row.protocol == "torrent"
                && chrono::Utc::now() - row.created_at < chrono::Duration::minutes(UNPACKING) =>
        {
            next.waiting(Wait::of("unpacking", PACKED))
        }
        Ok(Exam::Refused(why, files)) => Next { files, ..next }.closed("refused", &why),
        Ok(Exam::Incomplete) => next.waiting(Wait::of("incomplete", said(row, INCOMPLETE))),
        Ok(Exam::Shared) => next.waiting(Wait::of("shared_folder", SHARED)),
        // Nothing where the client lists it: its path is not this one. Nothing where it was
        // listed, by a client that lists it no more: removed.
        Ok(Exam::Missing) if listed.is_some() => next.waiting(Wait::of("not_mapped", NOT_MAPPED)),
        // Its rows stay as they were, the placed ones with their receipts, as at the read before
        // a step.
        Ok(Exam::Missing) if kept => beside_left(next, None, left, "failed", removed),
        Ok(Exam::Missing) => next.closed("failed", removed),
        Err(e) => {
            tracing::warn!(import = row.id, error = %e, "a download could not be read");
            next.waiting(Wait::of("download_unreadable", said(row, UNREADABLE)))
        }
    }
}

/// What a read of the files examined before found.
enum Verified {
    Same,
    Changed,
    Removed,
    Unreadable,
}

/// Read each file to import again by its version: one that changed or is gone sends the import
/// back to its examination; a download whose content is gone, and that its client no longer
/// lists, was removed. A file placed before is the library's now: its source is not read.
async fn verify(root: &str, below: &str, files: &[FileRow], listed: bool) -> Verified {
    let prefix = format!("{root}/");
    for f in files
        .iter()
        .filter(|f| f.to_import() && !model::kept(&f.state))
    {
        let Some(relative) = f.source.strip_prefix(&prefix).map(str::to_string) else {
            return Verified::Changed;
        };
        let r = root.to_string();
        let read = tokio::task::spawn_blocking(move || {
            tree::open(Path::new(&r), &relative).and_then(|file| file.metadata())
        })
        .await;
        match read {
            Ok(Ok(meta)) if Some(examine::version(&meta)) == f.version => {}
            Ok(Ok(_)) => return Verified::Changed,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                let (r, b) = (root.to_string(), below.to_string());
                let there =
                    tokio::task::spawn_blocking(move || tree::stat(Path::new(&r), &b)).await;
                return match there {
                    Ok(Ok(None)) if !listed => Verified::Removed,
                    Ok(Ok(_)) => Verified::Changed,
                    _ => Verified::Unreadable,
                };
            }
            _ => return Verified::Unreadable,
        }
    }
    Verified::Same
}

/// The season's episode titles the catalog knows, without those that are none.
async fn catalog_titles(
    pool: &PgPool,
    tmdb: i64,
    season: i32,
) -> Result<HashMap<i32, String>, sqlx::Error> {
    let rows: Vec<(i32, String)> = sqlx::query_as(
        "SELECT e.episode_number,e.name FROM episodes e JOIN titles t ON t.id=e.title_id
         WHERE t.kind='show' AND t.tmdb_id=$1 AND e.season_number=$2 AND e.name !~* $3",
    )
    .bind(tmdb)
    .bind(season)
    .bind(PLACEHOLDER_TITLE)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// What the import is for, as its record and the catalog give it: the title to match and the
/// names' facts. A record that cannot be read holds the step.
async fn title_of(
    deps: &ImportDeps,
    row: &ImportRow,
) -> Result<Result<(Title, name::Record), Wait>, sqlx::Error> {
    let kind = if row.show() {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    let unread = || {
        if row.show() {
            Wait::of("no_episode_list", NO_EPISODES)
        } else {
            Wait::of("no_running_time", NO_RUNTIME)
        }
    };
    let records = deps.metadata.records(&deps.pool);
    let record = if deps.metadata.tmdb.info().configured {
        match records.title(kind, row.tmdb_id).await {
            Ok(r) => Some(r),
            Err(AppError::Db(e)) => return Err(e),
            Err(_) => return Ok(Err(unread())),
        }
    } else if row.show() {
        None
    } else {
        // Without TMDB a movie's running time is not known: the match waits.
        return Ok(Err(unread()));
    };
    let mut listed = Vec::new();
    let mut episode_titles = Vec::new();
    if row.show() {
        let Some(season) = row.season else {
            return Ok(Err(unread()));
        };
        match records.season(row.tmdb_id, season).await {
            Ok(s) => {
                // In an episode's first days TMDB often has no title yet, and the catalog does.
                let known: HashMap<i32, String> = if s
                    .episodes
                    .iter()
                    .any(|e| e.title.as_deref().is_none_or(is_placeholder_title))
                {
                    catalog_titles(&deps.pool, row.tmdb_id, season).await?
                } else {
                    HashMap::new()
                };
                for e in s.episodes {
                    listed.push(e.number);
                    let title = e.title.filter(|t| !t.trim().is_empty());
                    let title = match title {
                        Some(t) if !is_placeholder_title(&t) => Some(t),
                        none => known.get(&e.number).cloned().or(none),
                    };
                    episode_titles.push((e.number, title));
                }
            }
            Err(AppError::Db(e)) => return Err(e),
            Err(_) => return Ok(Err(unread())),
        }
    }
    let namesake_years =
        crate::catalog::store::namesake_years(&deps.pool, kind.as_str(), row.tmdb_id, &row.title)
            .await?;
    let tags = match row.title_id {
        Some(id) => crate::catalog::tags::of(&deps.pool, id).await?,
        None => Vec::new(),
    };
    let imdb = record.as_ref().and_then(|r| r.imdb.clone());
    let tvdb = record.as_ref().and_then(|r| r.tvdb);
    Ok(Ok((
        Title {
            wanted: Wanted {
                season: None,
                title: row.title.clone(),
                year: row.year,
                tmdb: at_tmdb(row.tmdb_id),
                imdb: imdb
                    .as_deref()
                    .and_then(|i| i.trim_start_matches("tt").parse().ok()),
                tvdb,
                namesake_years,
                known: None,
                episode: None,
                edition: row.edition.clone(),
                language: record.as_ref().and_then(|r| r.language.clone()),
                tags,
            },
            runtime: record.as_ref().and_then(|r| r.runtime),
            listed,
        },
        name::Record {
            title: row.title.clone(),
            year: row.year,
            imdb,
            tvdb,
            episode_titles,
        },
    )))
}

async fn match_step(deps: &ImportDeps, row: &ImportRow, next: Next) -> Result<Next, sqlx::Error> {
    // Nothing examined beside the files placed before: the import stands placed with them.
    if !next.files.iter().any(|f| f.state == "examined")
        && next.files.iter().any(|f| model::kept(&f.state))
    {
        return Ok(next.to("placed"));
    }
    let (title, _) = match title_of(deps, row).await? {
        Ok(t) => t,
        Err(wait) => return Ok(next.waiting(wait)),
    };
    let matched = matching::match_files(row, next.files.clone(), &title, &deps.editions);
    if row.by_hand() && !(row.by_names.is_some() && matches!(matched, Matched::Files(_))) {
        // What the names say is a suggestion: the owner says what each file is.
        let files = matching::suggested(matched);
        return Ok(Next { files, ..next }
            .to("unmatched")
            .waiting(Wait::of("unmatched", matching::NEEDS_MATCH)));
    }
    Ok(match matched {
        Matched::Files(files) => {
            let n = files.iter().filter(|f| f.state == "matched").count();
            Next { files, ..next }.to("matched").detail(units::counted(
                n as i64,
                "file matched",
                "files matched",
            ))
        }
        // A video far shorter than the movie is another film under its name: the release is
        // refused and the search goes on. Once a retry finds it so again, a person says what it is.
        Matched::Unmatched(matching::TOO_SHORT, mut files)
            if first_refusal(&deps.pool, row).await? =>
        {
            let why = matching::too_short(&files, title.runtime);
            for f in files.iter_mut().filter(|f| f.state == "unmatched") {
                f.refuse(matching::TOO_SHORT);
            }
            Next { files, ..next }.closed("refused", &why)
        }
        Matched::Unmatched(why, files) => Next { files, ..next }
            .to("unmatched")
            .waiting(Wait::of("unmatched", why)),
    })
}

/// Whether an import comes from a grab whose release is not recorded as failed yet.
async fn first_refusal(pool: &PgPool, row: &ImportRow) -> Result<bool, sqlx::Error> {
    let Some(act) = row.grab_act_id else {
        return Ok(false);
    };
    sqlx::query_scalar("SELECT NOT EXISTS (SELECT FROM failed_releases WHERE act_id = $1)")
        .bind(act)
        .fetch_one(pool)
        .await
}

async fn decide_step(
    deps: &ImportDeps,
    row: &ImportRow,
    next: Next,
    library: &LibraryDefinition,
    listings: &decide::Listings,
) -> Result<Next, sqlx::Error> {
    let policy = deps.policy.current();
    let Some(lane) = policy.policy.lane(&row.profile) else {
        return Ok(next.waiting(Wait::of("no_profile", NO_PROFILE)));
    };
    let (title, _) = match title_of(deps, row).await? {
        Ok(t) => t,
        Err(wait) => return Ok(next.waiting(wait)),
    };
    let unknown = |next: Next| next.waiting(Wait::of("current_unknown", decide::UNKNOWN));
    let held = match decide::find_folder(&library.destinations, &title, listings).await {
        Found::Unread => return Ok(unknown(next)),
        Found::Several => {
            return Ok(next.waiting(Wait::of("several_folders", decide::SEVERAL)));
        }
        Found::None => Vec::new(),
        Found::One(folder) => match decide::held_files(&folder, row.show(), &deps.probes).await {
            Some(held) => held,
            None => return Ok(unknown(next)),
        },
    };
    let (mut held, mut cuts) = (held, Vec::new());
    if !row.show() {
        decide::recorded(
            &deps.pool,
            &row.library_id,
            row.tmdb_id,
            &mut held,
            &deps.editions,
        )
        .await?;
        cuts = cuts::of(&deps.pool, &row.library_id, row.tmdb_id).await?;
    }
    let mut files = next.files.clone();
    let mut words: Vec<String> = Vec::new();
    for f in files.iter_mut().filter(|f| f.state == "matched") {
        let decided = decide::decide_file(
            f,
            row,
            &title,
            &held,
            (&policy.policy, &policy.hash),
            lane_for(&cuts, f, &policy.policy, lane),
            &deps.editions,
        )
        .await;
        let Ok((verdict, decided)) = decided else {
            return Ok(unknown(next));
        };
        if !words.contains(&decided.label) {
            words.push(decided.label.clone());
        }
        f.decision = serde_json::to_value(&decided).ok();
        match verdict {
            Verdict::Place => {
                f.state = "decided".to_string();
                f.reason = None;
            }
            Verdict::Wait(why) => {
                f.state = "decided".to_string();
                f.reason = Some(why.to_string());
            }
            Verdict::NotNeeded => {
                f.state = "not_needed".to_string();
                f.reason = Some(decided.label.clone());
            }
            // The owner takes it all the same, where the library holds nothing in its place: said in
            // the match, or by choosing the file in its folder.
            Verdict::Refused
                if decided.vacant && (f.confirmed_by.is_some() || row.by_names.is_some()) =>
            {
                f.confirmed_by = f.confirmed_by.take().or_else(|| row.by_names.clone());
                f.state = "decided".to_string();
                f.reason = None;
            }
            Verdict::Refused => f.refuse(&decided.label),
            Verdict::Unmatched => {
                f.state = "unmatched".to_string();
                f.reason = Some(decided.label.clone());
            }
        }
    }
    let next = Next { files, ..next }.detail(words.join(", "));
    Ok(settle_decided(next))
}

/// Where an import stands when no file is left to name: placed beside a file placed before or past
/// it, which stands; else closed, naming why (`close_unplaced`). A file that is not placed never
/// makes the import placed.
fn without_named(next: Next, files: &[FileRow]) -> Next {
    if files.iter().any(|f| model::kept(&f.state)) {
        return next.to("placed");
    }
    close_unplaced(next, files)
}

/// Where an import stands once its files are decided: unmatched, closed when no file is to place,
/// else decided, waiting while no file can be named.
fn settle_decided(next: Next) -> Next {
    let files = next.files.clone();
    if files.iter().any(|f| f.state == "unmatched") {
        return next
            .to("unmatched")
            .waiting(Wait::of("unmatched", matching::NEEDS_MATCH));
    }
    let to_place: Vec<&FileRow> = files.iter().filter(|f| f.state == "decided").collect();
    if to_place.is_empty() {
        return without_named(next, &files);
    }
    match to_place.iter().find(|f| f.reason.is_none()) {
        Some(_) => next.to("decided"),
        None => {
            let why = to_place[0].reason.clone().unwrap_or_default();
            next.to("decided").waiting(Wait::of(class_of(&why), &why))
        }
    }
}

/// An import with no file left to place: refused when the decision or the name refused a file,
/// else not needed when the library holds as good, else refused as examined.
fn close_unplaced(next: Next, files: &[FileRow]) -> Next {
    let reason = |f: &FileRow| f.reason.clone();
    let decided = files
        .iter()
        .find(|f| f.state == "refused" && f.decision.is_some())
        .and_then(reason);
    let not_needed = files
        .iter()
        .find(|f| f.state == "not_needed")
        .and_then(reason);
    let examined = files
        .iter()
        .find(|f| f.kind == "video" && f.state == "refused")
        .and_then(reason);
    if let Some(why) = decided {
        next.closed("refused", &why)
    } else if let Some(why) = not_needed {
        next.closed("not_needed", &why)
    } else {
        let why = examined.unwrap_or_else(|| examine::NO_VIDEO.to_string());
        next.closed("refused", &why)
    }
}

/// The naming conventions a file of this import's side is named by (`policy::conventions`): the
/// saved model's; a kind it holds not as the side's manager names it, else the detailed preset.
/// With `save` the side is saved so before a file is named, by this actor; without, nothing is
/// saved: a review. A manager that does not say how it names files gives the wait.
async fn conventions(
    deps: &ImportDeps,
    show: bool,
    save: Option<&str>,
) -> Result<Result<Vec<Convention>, Wait>, sqlx::Error> {
    let side = if show { Side::Shows } else { Side::Movies };
    let arrs = deps.media.as_ref().map_or(&[][..], |m| &m.arrs[..]);
    let read = match save {
        Some(actor) => {
            naming::settle(
                &deps.pool,
                &deps.journal,
                arrs,
                side,
                actor,
                deps.seed.as_ref(),
            )
            .await
        }
        None => naming::look(&deps.pool, arrs, side)
            .await
            .map(|l| l.conventions),
    };
    match read {
        Ok(all) => Ok(Ok(all)),
        Err(Unsettled::Unanswered(id)) => {
            let manager = deps.names.get(&id).map_or(id.as_str(), String::as_str);
            Ok(Err(Wait::of("naming_unread", &naming_unread(manager))))
        }
        Err(Unsettled::Save(SaveError::Db(e))) => Err(e),
        Err(Unsettled::Save(e)) => Err(sqlx::Error::Protocol(e.to_string())),
    }
}

/// A decided file this part can name: one not held for a later part.
fn nameable(f: &FileRow) -> bool {
    f.state == "decided"
        && !matches!(
            f.reason.as_deref(),
            Some(decide::UPGRADE_HELD | decide::OTHER_LENGTH | decide::PROTECTED)
        )
}

async fn name_step(
    deps: &ImportDeps,
    row: &ImportRow,
    mut next: Next,
    library: &LibraryDefinition,
    listings: &decide::Listings,
) -> Result<Next, sqlx::Error> {
    // No file to name: the library and the conventions are not read.
    if next.files.iter().any(nameable) {
        let (title, record) = match title_of(deps, row).await? {
            Ok(t) => t,
            Err(wait) => return Ok(next.waiting(wait)),
        };
        let found = decide::find_folder(&library.destinations, &title, listings).await;
        let conventions = match conventions(deps, row.show(), Some(ACTOR)).await? {
            Ok(all) => all,
            Err(wait) => return Ok(next.waiting(wait)),
        };
        // A title with a folder of its own gets its new folder there and nowhere else.
        let own = {
            let mut conn = deps.pool.acquire().await?;
            own::of(&mut conn, &row.library_id, &row.kind, &[row.tmdb_id])
                .await?
                .pop()
        };
        let chosen = own.as_ref().and_then(|o| o.folder(&library.destinations));
        let profile = own
            .as_ref()
            .and_then(|o| o.profile.as_deref())
            .or(library.choices.profile.as_deref());
        let folders = chosen.map_or_else(
            || own::folders_for(&library.destinations, profile),
            |d| vec![d.clone()],
        );
        let ctx = name::Context {
            row,
            title: &title,
            record: &record,
            conventions: &conventions,
            editions: &deps.editions,
            destinations: &folders,
            found: &found,
        };
        let mut files = next.files.clone();
        let mut targets: Vec<String> = Vec::new();
        for f in files.iter_mut().filter(|f| nameable(f)) {
            match name::name_file(f, &ctx).await {
                Naming::Named { destination, named } => {
                    targets.push(named.file.clone());
                    f.state = "named".to_string();
                    f.reason = None;
                    f.destination = Some(destination);
                    f.convention = serde_json::to_value(&named).ok();
                }
                Naming::Wait(_, why) => f.reason = Some(why),
                Naming::Refused(why) => f.refuse(&why),
            }
        }
        next = Next { files, ..next };
        if !targets.is_empty() {
            next = next.detail(targets.join(", "));
        }
    }
    let files = next.files.clone();
    if let Some(f) = files.iter().find(|f| f.state == "decided") {
        let why = f.reason.clone().unwrap_or_default();
        return Ok(next.to("decided").waiting(Wait::of(class_of(&why), &why)));
    }
    if !files.iter().any(|f| f.state == "named") {
        return Ok(without_named(next, &files));
    }
    // Named: the next pass checks each file with the worker and records its placement.
    Ok(next.to("named"))
}

/// What an owner's change of an import did.
#[derive(Debug)]
pub enum Asked {
    Done(Box<ImportRow>),
    Missing,
    /// It cannot be done now: why.
    Refused(&'static str),
    /// This caller may not do it: why.
    Forbidden(&'static str),
}

/// The owner's Cancel import: an open import closes `cancelled` before any placement is asked.
/// One placing or placed goes on: its act is the worker's to settle, its file the library's.
pub async fn cancel(
    pool: &PgPool,
    journal: &Journal,
    id: i64,
    actor: &str,
    revision: Option<i64>,
) -> Result<Asked, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let Some(row) = store::lock(tx.conn(), id).await? else {
        return Ok(Asked::Missing);
    };
    if revision.is_some_and(|r| r != row.revision) {
        return Ok(Asked::Refused(
            "The import changed. Check its current status.",
        ));
    }
    if !row.open() {
        return Ok(Asked::Refused("Import closed"));
    }
    if model::placing(&row) {
        return Ok(Asked::Refused(PLACING));
    }
    store::write(
        tx.conn(),
        id,
        &store::Write {
            state: "cancelled",
            wait: None,
            closed_why: Some(CANCELED),
            content_path: row.content_path.as_deref(),
            size_bytes: row.size_bytes,
            library_revision: row.library_revision,
            next_look: None,
        },
    )
    .await?;
    tx.append_one(ev(
        "import_closed",
        &row,
        actor,
        json!({"from": row.state, "to": "cancelled", "reason": CANCELED}),
    ))
    .await?;
    tx.commit().await?;
    Ok(store::one(pool, id)
        .await?
        .map_or(Asked::Missing, |r| Asked::Done(Box::new(r))))
}

pub struct RetryAccess<'a> {
    pub owner: bool,
    pub places: bool,
    pub revision: Option<i64>,
    pub policy: &'a PolicyHandle,
}

/// The owner's Retry: an import that closed refused, failed, not needed or canceled, or that
/// waits for a match, is examined again from the start; any other open one is looked at by a
/// pass now. A file placed before stays as it is, and beside it the others until the examination
/// replaces them. A canceled import is opened again by the owner
/// alone (`owner`), and a Retry asked again within moments is refused. A Retry that can lead to
/// a placement, of any import but a placed one, needs `placement: place` for the caller too
/// (`places`): the worker's refusals count anew from a Retry.
pub async fn retry(
    pool: &PgPool,
    journal: &Journal,
    id: i64,
    actor: &str,
    access: RetryAccess<'_>,
) -> Result<Asked, sqlx::Error> {
    retry_scoped(
        pool,
        journal,
        id,
        actor,
        access.owner,
        access.places,
        RetryGuard::Revision(access.revision, access.policy),
    )
    .await
}

/// A request can retry only its own failed import. A canceled import can
/// still be reopened from the owner's import controls.
pub(crate) async fn retry_request(
    pool: &PgPool,
    journal: &Journal,
    import: crate::requests::native::RetryImport,
    actor: &str,
    request: &crate::requests::native::NativeRow,
    policy: &PolicyHandle,
) -> Result<Asked, sqlx::Error> {
    retry_scoped(
        pool,
        journal,
        import.id,
        actor,
        false,
        true,
        RetryGuard::Request(request, import, policy),
    )
    .await
}

enum RetryGuard<'a> {
    Revision(Option<i64>, &'a PolicyHandle),
    Request(
        &'a crate::requests::native::NativeRow,
        crate::requests::native::RetryImport,
        &'a PolicyHandle,
    ),
}

async fn retry_scoped(
    pool: &PgPool,
    journal: &Journal,
    id: i64,
    actor: &str,
    owner: bool,
    places: bool,
    guard: RetryGuard<'_>,
) -> Result<Asked, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let Some(row) = store::lock(tx.conn(), id).await? else {
        return Ok(Asked::Missing);
    };
    if let RetryGuard::Revision(Some(expected), _) = guard
        && row.revision != expected
    {
        return Ok(Asked::Refused(
            "The import changed. Check its current status.",
        ));
    }
    if let Some(intent) = row.intent_id {
        let active = match &guard {
            RetryGuard::Request(_, _, policy) | RetryGuard::Revision(_, policy) => policy.current(),
        };
        if !crate::requests::targets::can_reopen(
            tx.conn(),
            intent,
            &row.library_id,
            Some(row.library_revision),
            &active,
        )
        .await?
        {
            return Ok(Asked::Refused(
                "The request destination changed. Check its library and quality before retrying.",
            ));
        }
    }
    if let RetryGuard::Request(before, target, _) = guard
        && (row.intent_id != Some(before.intent_id)
            || !matches!(row.state.as_str(), "failed" | "refused")
            || !crate::requests::native::still_failed(tx.conn(), before, target).await?)
    {
        return Ok(Asked::Refused("The request's import has changed."));
    }
    if row.state == "imported" {
        return Ok(Asked::Refused("Import closed"));
    }
    if row.state == "cancelled" && !owner {
        return Ok(Asked::Forbidden(
            "This key cannot reopen a canceled import.",
        ));
    }
    if row.state != "placed" && !places {
        return Ok(Asked::Forbidden(
            "This key's `acquire` grant does not cover `placement: place`.",
        ));
    }
    if !store::retried(tx.conn(), id, RETRY_COOLDOWN).await? {
        return Ok(Asked::Refused(RETRIED));
    }
    match row.state.as_str() {
        "refused" | "failed" | "not_needed" | "cancelled" | "unmatched" => {
            store::write(
                tx.conn(),
                id,
                &store::Write {
                    state: "found",
                    wait: None,
                    closed_why: None,
                    content_path: row.content_path.as_deref(),
                    size_bytes: row.size_bytes,
                    library_revision: row.library_revision,
                    next_look: None,
                },
            )
            .await?;
            // Examined from the start. Beside a file placed before, the others keep their rows
            // until the examination replaces them, so an import that ends again names them.
            let files = store::files(pool, id).await?;
            if !files.iter().any(|f| model::kept(&f.state)) {
                store::put_files(tx.conn(), id, &[]).await?;
            }
            tx.append_one(ev(
                "import_moved",
                &row,
                actor,
                json!({"from": row.state, "to": "found", "detail": "Retry"}),
            ))
            .await?;
        }
        _ => {}
    }
    tx.commit().await?;
    if let Err(e) = runtime::run_now(pool, JOB).await {
        tracing::warn!(error = %e, "the import pass could not be asked for a run");
    }
    Ok(store::one(pool, id)
        .await?
        .map_or(Asked::Missing, |r| Asked::Done(Box::new(r))))
}

/// The owner's Use current settings: an open import goes by the library's revision now, and its
/// files are decided again under it. A file placed before stays as it is. At `decided` or
/// `named` it can lead to a placement: it needs `placement: place` for the caller too
/// (`places`), as a Retry does.
pub async fn use_current(
    policy: &PolicyHandle,
    pool: &PgPool,
    journal: &Journal,
    id: i64,
    actor: &str,
    places: bool,
) -> Result<Asked, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let Some(row) = store::lock(tx.conn(), id).await? else {
        return Ok(Asked::Missing);
    };
    if !row.open() {
        return Ok(Asked::Refused("Import closed"));
    }
    if model::placing(&row) {
        return Ok(Asked::Refused(PLACING));
    }
    if matches!(row.state.as_str(), "decided" | "named") && !places {
        return Ok(Asked::Forbidden(
            "This key's `acquire` grant does not cover `placement: place`.",
        ));
    }
    let Some(library) = defined::read(tx.conn(), &row.library_id).await? else {
        return Ok(Asked::Refused(ARCHIVED));
    };
    if library.archived {
        return Ok(Asked::Refused(ARCHIVED));
    }
    if library.definition.choices.mode != Mode::Native {
        return Ok(Asked::Refused(NOT_NATIVE));
    }
    if library.revision == row.library_revision {
        return Ok(Asked::Refused("Library unchanged"));
    }
    if let Some(intent) = row.intent_id
        && !crate::requests::targets::can_reopen(
            tx.conn(),
            intent,
            &row.library_id,
            Some(library.revision),
            &policy.current(),
        )
        .await?
    {
        return Ok(Asked::Refused(
            "Current settings differ from the approved request destination.",
        ));
    }
    let files = store::files(pool, id).await?;
    let again = matches!(row.state.as_str(), "decided" | "named");
    let state = if again { "matched" } else { row.state.as_str() };
    if again {
        let files: Vec<FileRow> = files
            .into_iter()
            .map(|mut f| {
                if f.decision.is_some() && !model::kept(&f.state) {
                    f.state = "matched".to_string();
                    f.reason = None;
                    f.decision = None;
                    f.destination = None;
                    f.convention = None;
                }
                f
            })
            .collect();
        store::put_files(tx.conn(), id, &files).await?;
    }
    store::write(
        tx.conn(),
        id,
        &store::Write {
            state,
            wait: None,
            closed_why: None,
            content_path: row.content_path.as_deref(),
            size_bytes: row.size_bytes,
            library_revision: library.revision,
            next_look: None,
        },
    )
    .await?;
    tx.append_one(ev(
        "import_moved",
        &row,
        actor,
        json!({"from": row.state, "to": state, "detail": "Current settings",
               "revision": row.library_revision, "current": library.revision}),
    ))
    .await?;
    tx.commit().await?;
    if let Err(e) = runtime::run_now(pool, JOB).await {
        tracing::warn!(error = %e, "the import pass could not be asked for a run");
    }
    Ok(store::one(pool, id)
        .await?
        .map_or(Asked::Missing, |r| Asked::Done(Box::new(r))))
}

/// These imports as the API shows them: each with its files and its library as it stands.
pub async fn views(pool: &PgPool, rows: &[ImportRow]) -> Result<Vec<ImportView>, sqlx::Error> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let mut files: HashMap<i64, Vec<FileRow>> = HashMap::new();
    for (id, f) in store::files_of(pool, &ids).await? {
        files.entry(id).or_default().push(f);
    }
    let at: Vec<(String, i64)> = rows
        .iter()
        .map(|r| (r.library_id.clone(), r.library_revision))
        .collect();
    let libraries = store::libraries(pool, &at).await?;
    let mut subtitles = subtitles::of_imports(pool, &ids).await?;
    Ok(rows
        .iter()
        .map(|r| {
            let l = libraries
                .iter()
                .find(|l| l.id == r.library_id && l.revision == r.library_revision);
            let library = ImportLibrary {
                id: r.library_id.clone(),
                name: l
                    .and_then(|l| l.name.clone())
                    .unwrap_or_else(|| r.library_id.clone()),
                revision: r.library_revision,
                current: l.and_then(|l| l.current),
                archived: l.and_then(|l| l.archived).unwrap_or(false),
                native: l.and_then(|l| l.native).unwrap_or(false),
                server: l.and_then(|l| l.server.clone()),
            };
            ImportView {
                subtitles: subtitles.remove(&r.id).unwrap_or_default(),
                ..ImportView::of(
                    r,
                    files.get(&r.id).map(Vec::as_slice).unwrap_or(&[]),
                    library,
                )
            }
        })
        .collect())
}

/// `import.pass`: one run of the imports ([`run`]), its writes fenced by the run's lease.
pub struct ImportJob(pub ImportDeps);

#[async_trait]
impl Handler for ImportJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let deps = ImportDeps {
            journal: self.0.journal.fenced(Arc::new(cx.lease)),
            ..self.0.clone()
        };
        match run(&deps).await {
            Ok(report) => Ok(Done::from(report.line())),
            Err(e) => {
                tracing::warn!(error = %e, "the import pass did not finish");
                Err(Failed::from(e.to_string()))
            }
        }
    }
}

/// Ask for a run at once after each `download_completed` and once a placement ended, well or not.
pub fn spawn_trigger(pool: PgPool, journal: &Journal) -> JoinHandle<()> {
    let mut events = journal.subscribe();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(e) if e.kind == "download_completed" => {}
                Ok(e)
                    if matches!(e.kind.as_str(), ACT_CONFIRMED | ACT_FAILED)
                        && e.body["integration"] == PLACEMENT => {}
                Ok(_) => continue,
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
            if let Err(e) = runtime::run_now(&pool, JOB).await {
                tracing::warn!(error = %e, "the import pass could not be asked for a run");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ordinal: i32, name: &str, state: &str) -> FileRow {
        let mut f = FileRow::listed(
            ordinal,
            name,
            &format!("/downloads/Show/{name}"),
            "video",
            10,
        );
        f.state = state.to_string();
        f
    }

    /// A file examined again never takes a placed file's row: one whose ordinal a placed file
    /// holds takes the next free one, and a placed file's source is not brought back.
    #[test]
    fn a_file_examined_again_never_takes_a_placed_file_s_row() {
        let placed = vec![row(0, "E01.mkv", "placed")];
        let examined = vec![
            row(0, "Extra.mkv", "examined"),
            row(1, "E01.mkv", "examined"),
            row(2, "E02.mkv", "examined"),
        ];
        let files: Vec<(i32, String, String)> = beside_placed(placed, examined)
            .into_iter()
            .map(|f| (f.ordinal, f.relative, f.state))
            .collect();
        let expected = [
            (0, "E01.mkv", "placed"),
            (2, "E02.mkv", "examined"),
            (3, "Extra.mkv", "examined"),
        ]
        .map(|(o, n, s)| (o, n.to_string(), s.to_string()));
        assert_eq!(files, expected);
    }

    fn decided(files: Vec<FileRow>) -> Next {
        Next {
            state: "matched".to_string(),
            wait: None,
            closed_why: None,
            files,
            content_path: None,
            size_bytes: None,
            library_revision: 1,
            detail: None,
            acts: Vec::new(),
            events: Vec::new(),
            look: None,
            fulfill: false,
            within_limit: false,
            matched_by: None,
        }
    }

    /// Nothing left to place once decided: beside a file placed before, the import stands placed
    /// with it; alone, it closes not needed.
    #[test]
    fn a_decision_with_nothing_to_place_beside_a_placed_file_stands_placed() {
        let mut not_needed = row(1, "E02.mkv", "not_needed");
        not_needed.reason = Some("Library holds as good".to_string());
        let next = settle_decided(decided(vec![
            row(0, "E01.mkv", "placed"),
            not_needed.clone(),
        ]));
        assert_eq!((next.state.as_str(), next.closed_why), ("placed", None));
        let next = settle_decided(decided(vec![not_needed]));
        assert_eq!(
            (next.state.as_str(), next.closed_why.as_deref()),
            ("not_needed", Some("Library holds as good"))
        );
    }

    /// `name_step`'s guard (D-2026-12-14-20): with no file left to name, only a file placed or
    /// past it makes the import placed. A row that is not placed (placing, refused, not needed,
    /// decided and waiting) never does: the import closes as `close_unplaced` says.
    #[test]
    fn with_no_file_to_name_only_a_file_placed_or_past_it_makes_the_import_placed() {
        for kept in ["placed", "in_server"] {
            let next = without_named(
                decided(vec![row(0, "E01.mkv", kept)]),
                &[row(0, "E01.mkv", kept)],
            );
            assert_eq!(next.state, "placed", "{kept}");
        }
        for state in [
            "placing",
            "refused",
            "not_needed",
            "decided",
            "named",
            "matched",
        ] {
            let mut f = row(0, "E01.mkv", state);
            f.reason = Some("Library holds as good".to_string());
            let next = without_named(decided(vec![f.clone()]), &[f]);
            assert_ne!(next.state, "placed", "{state}");
        }
    }
}
