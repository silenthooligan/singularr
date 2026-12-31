//! Native import, part 2: each named file placed into its empty slot by the placement worker,
//! the one process that writes in a library (`.agent/topics/import-design.md`, section 3 "Placed", section
//! 8). The workspace checks, records the intent and its act in one transaction, and reads the
//! installed file back through its read-only mount. The worker makes the missing folders, copies
//! the download's file into its journal (a clone where the filesystem can) and links it into the
//! slot; it never changes the download.
//!
//! - **Before the act**, cheapest first: the worker configured, its `place` switched on, the key
//!   that grabbed (if a key did) granted `place`, the source's version the examined one, then the
//!   worker's import check, then the source's full read, once, kept with its version.
//! - **The act** `place` of the integration `placement`, Acquire's: key
//!   `import:<import>:place:<file>:<n>`, open key `place:<library>:<slot>`. Held while the sync
//!   is off. Sent once; confirmed by the worker's `Status` under the same intent; sent again only
//!   when the worker says it never took it (`Absent`). A refusal goes back to the decision, in the
//!   import's words, three times at most before the owner's Retry.
//! - **The record**: the installed file read back (a regular file, the output's size, the
//!   source's sampled print), then in one transaction the file `placed` with its receipt and the
//!   event `file_imported`. The import stays open at `placed` for the media server.
//! - **Each file for itself**: a file whose download changed goes back alone, one whose placed
//!   copy differs fails alone; a placed file and its receipt stay whatever its siblings do. The
//!   import moves on (examined again, or failed) only once no sibling's placement is in hand.

use super::model::{Decided, FileRow, ImportRow};
use super::{
    ACTOR, CHANGED, ImportDeps, NO_WORKER, NOT_MAPPED, Next, READ_ONLY, UNREADABLE, Wait, changes,
    ev, examine, name, replacements, subtitles,
};
use crate::core::journal::JournalTx;
use crate::core::model::{Area, Need};
use crate::core::outbox::{
    ACCESS, Act, CANCELLED, CONFIRMED, ConfirmBy, Confirmation, Deliver, Delivered, FAILED, GRANT,
    Held, Hold, NewAct, Outbox, Plan, REFUSED, Resend, UNAVAILABLE, UNKNOWN,
};
use crate::engines::access::{AccessBook, PLACE, PLACEMENT, REPLACE_IMPORT};
use crate::engines::service::EngineSet;
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use singularr_core::release;
use singularr_platform::placement::{
    Content, Destination, FOLDERS, JOURNAL_MISMATCH, LINK_MOUNT, LINK_OWNER, MOUNT_MISMATCH,
    MOVE_SOURCE, Method, Placement, SYMLINK_PATH, SYMLINK_SUPPORT,
};
use singularr_platform::storage::tree;
use sqlx::PgPool;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The kind of the act's integration: the placement worker.
pub const KIND: &str = PLACEMENT;
pub const OFFLINE: &str = "Placement worker offline";
pub const DIFFERS: &str = "Placed file differs";
pub const NOT_WRITABLE: &str = "Library not writable";
pub const RECEIPT_PENDING: &str = "Waiting for the placement worker receipt";
/// A placement's status the worker could not read, past the outbox's reads: its words follow.
pub const STATUS_UNREAD: &str = "Placement status unreadable";
/// A placement's class when the worker cannot be reached: nothing was asked.
pub const UNREACHABLE: &str = "unreachable";
/// A placement whose download changed after its intent: nothing was asked.
pub const SOURCE_CHANGED: &str = "changed";
/// Refusals of one file's placement before the owner's Retry.
const TRIES: i64 = 3;

/// Read after 10 s, then 60 s on, twice as long each time, for an hour. Sent again when the
/// worker answers that it never took the intent: the same intent places nothing twice.
pub(super) const PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(10),
        every: Duration::from_secs(60),
        window: Duration::from_secs(3600),
    },
    resend: Resend::WhenAbsent,
    hold: Hold::UntilSettled,
};

#[cfg(target_os = "linux")]
pub(super) use singularr_platform::placement::socket as wire;

/// Placement needs the worker's Unix socket: elsewhere every call says so.
#[cfg(not(target_os = "linux"))]
pub(super) mod wire {
    use singularr_platform::placement::{
        FileChange, Method, Methods, Placement, Receipt, Standing, SubtitleFile,
    };
    use std::io::{Error, Result};
    use std::path::{Path, PathBuf};

    fn none<T>() -> Result<T> {
        Err(Error::other(
            "Library placement requires a Linux worker socket",
        ))
    }
    pub fn ping(_: &Path) -> Result<()> {
        none()
    }
    pub fn check_import(_: &Path, _: PathBuf, _: PathBuf, _: u64, _: u8, _: Method) -> Result<()> {
        none()
    }
    pub fn methods(_: &Path, _: PathBuf, _: PathBuf) -> Result<Methods> {
        none()
    }
    pub fn submit(_: &Path, _: &Placement) -> Result<Receipt> {
        none()
    }
    pub fn receipt(_: &Path, _: &Placement) -> Result<Option<Receipt>> {
        none()
    }
    pub fn release(_: &Path, _: &Placement, _: Option<&Standing>) -> Result<u64> {
        none()
    }
    pub fn undo(_: &Path, _: &Placement, _: Option<&Standing>, _: bool) -> Result<bool> {
        none()
    }
    pub fn change(_: &Path, _: &FileChange, _: bool) -> Result<bool> {
        none()
    }
    pub fn undo_change(_: &Path, _: &FileChange, _: bool) -> Result<bool> {
        none()
    }
    pub fn intact(_: &Path, _: &Placement) -> Result<bool> {
        none()
    }
    pub fn intact_change(_: &Path, _: &FileChange) -> Result<bool> {
        none()
    }
    pub fn purge_change(_: &Path, _: &FileChange) -> Result<u64> {
        none()
    }
    pub fn subtitle(_: &Path, _: &SubtitleFile, _: &[u8]) -> Result<bool> {
        none()
    }
}

/// The worker's words for a placement's status it could not read for a reason that may pass.
fn unread(e: &io::Error) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<wire::Unread>())
            .map(|unread| unread.0.clone())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = e;
        None
    }
}

/// One call to the worker, off the async threads. No socket configured reads as not found.
pub(super) async fn call<T: Send + 'static>(
    socket: Option<&Path>,
    work: impl FnOnce(&Path) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let socket = socket
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, NO_WORKER))?;
    tokio::task::spawn_blocking(move || work(&socket))
        .await
        .map_err(io::Error::other)?
}

/// The worker answers its socket: a ping, which reads and writes nothing.
pub async fn ping(socket: Option<&str>) -> Result<(), String> {
    let socket = socket.map(PathBuf::from);
    call(socket.as_deref(), wire::ping)
        .await
        .map_err(|_| OFFLINE.to_string())
}

/// A refusal of a placement in the import's words: a download the worker cannot read, a slot
/// another file holds, a library the worker cannot write, no room, a placed file that changed, a
/// folder it cannot reach, a download that changed. The worker names the download's side first
/// ("Source unreadable: ..."), so an error of the download never reads as the library's. The
/// worker's own text stays in the act's error.
pub(super) fn words(refusal: &str) -> &'static str {
    let text = refusal.to_ascii_lowercase();
    let says = |parts: &[&str]| parts.iter().any(|p| text.contains(p));
    // The worker's own words, which name what to do.
    const OWN: [&str; 7] = [
        JOURNAL_MISMATCH,
        MOUNT_MISMATCH,
        LINK_MOUNT,
        LINK_OWNER,
        SYMLINK_PATH,
        SYMLINK_SUPPORT,
        MOVE_SOURCE,
    ];
    if let Some(own) = OWN.iter().find(|w| **w == refusal) {
        own
    } else if text.starts_with("source unreadable") {
        UNREADABLE
    } else if says(&[
        "name in use",
        "empty library slot",
        "owns the destination",
        "file exists",
    ]) {
        name::OCCUPIED
    } else if says(&[
        "not writable",
        "permission denied",
        "operation not permitted",
        "read-only file system",
    ]) {
        NOT_WRITABLE
    } else if says(&["not enough space", "no space left", "quota exceeded"]) {
        name::NO_ROOM
    } else if says(&["installed file"]) {
        DIFFERS
    } else if says(&[
        "folder unavailable",
        "directory",
        "configured root",
        "symbolic links",
    ]) {
        name::UNAVAILABLE
    } else if says(&["changed", "differs"]) {
        CHANGED
    } else {
        REFUSED_WORDS
    }
}

/// A refusal of the worker that no other words name.
const REFUSED_WORDS: &str = "Placement refused";

/// What the import check's refusal waits for: its class and the worker's words.
fn refusal(words: &str, bytes: u64) -> Wait {
    match words {
        name::OCCUPIED => Wait::of("occupied", name::OCCUPIED),
        name::UNAVAILABLE => Wait::of("folder_unavailable", name::UNAVAILABLE),
        NOT_MAPPED => Wait::of("not_mapped", NOT_MAPPED),
        UNREADABLE => Wait::of("download_unreadable", UNREADABLE),
        NOT_WRITABLE => Wait::of("not_writable", NOT_WRITABLE),
        w if w.starts_with(name::NO_ROOM) => Wait {
            class: "no_room",
            reason: format!(
                "{}, {} needed",
                name::NO_ROOM,
                crate::core::units::size(i64::try_from(bytes).unwrap_or(i64::MAX))
            ),
        },
        other => Wait {
            class: "placement_check",
            reason: other.to_string(),
        },
    }
}

/// Who asked for what an import places: the owner who matched its files by hand, else the grab's
/// actor; the pass for an import no act names.
async fn actor_of(pool: &PgPool, row: &ImportRow) -> Result<String, sqlx::Error> {
    if let Some(owner) = row.matched_by.as_ref().or(row.by_names.as_ref()) {
        return Ok(owner.clone());
    }
    let Some(act) = row.grab_act_id else {
        return Ok(ACTOR.to_string());
    };
    Ok(sqlx::query_scalar("SELECT actor FROM acts WHERE id = $1")
        .bind(act)
        .fetch_optional(pool)
        .await?
        .unwrap_or_else(|| ACTOR.to_string()))
}

/// What a source's full read gave.
enum Read {
    Same(Content),
    Changed,
    Unreadable,
}

/// The source's content: the one kept with its version, else read once, the whole file from one
/// open handle, its version unchanged before and after.
async fn content_of(root: &str, f: &FileRow) -> Read {
    if let Some(kept) = &f.content
        && kept["version"].as_str() == f.version.as_deref()
        && let Ok(content) = serde_json::from_value::<Content>(json!({
            "bytes": kept["bytes"], "sha256": kept["sha256"],
        }))
    {
        return Read::Same(content);
    }
    let Some(relative) = f
        .source
        .strip_prefix(&format!("{root}/"))
        .map(str::to_string)
    else {
        return Read::Changed;
    };
    let (root, version) = (root.to_string(), f.version.clone());
    let read = tokio::task::spawn_blocking(move || -> io::Result<Read> {
        let file = tree::open(Path::new(&root), &relative)?;
        let before = examine::version(&file.metadata()?);
        if Some(&before) != version.as_ref() {
            return Ok(Read::Changed);
        }
        let content = Content::read(&file)?;
        Ok(if examine::version(&file.metadata()?) == before {
            Read::Same(content)
        } else {
            Read::Changed
        })
    })
    .await;
    match read {
        Ok(Ok(read)) => read,
        Ok(Err(e)) if e.kind() == ErrorKind::NotFound => Read::Changed,
        _ => Read::Unreadable,
    }
}

/// How many missing folders above the slot the worker may make: the title's and a season's, as
/// the name has them.
fn folders_of(f: &FileRow) -> u8 {
    f.named()
        .map_or(0, |n| u8::try_from(n.folders.len()).unwrap_or(u8::MAX))
        .min(FOLDERS)
}

/// An import at `named` whose files are each checked and read: every file to place gets its
/// intent and its act, and the import is `placing`. A check that fails holds the import at
/// `named` with its reason, and nothing is asked of the worker.
pub(super) async fn named(
    deps: &ImportDeps,
    row: &ImportRow,
    mut next: Next,
    root: &str,
) -> Result<Next, sqlx::Error> {
    if deps.socket.is_none() {
        return Ok(next.waiting(Wait::of("no_placement_worker", NO_WORKER)));
    }
    if !deps.access.allows(PLACEMENT, PLACE) {
        return Ok(next.waiting(Wait::of("read_only", READ_ONLY)));
    }
    let actor = actor_of(&deps.pool, row).await?;
    if let Some(held) = Outbox::key_hold(
        &deps.pool,
        &actor,
        Need::act(Area::Acquire, PLACEMENT, PLACE),
    )
    .await?
    {
        return Ok(next.waiting(Wait {
            class: "grant",
            reason: held.error,
        }));
    }
    let method = super::store::method_of(&deps.pool, row).await?;
    // Never a copy instead: the owner wants the space, or the file out of there.
    if method == Method::Move && super::store::still_shared(&deps.pool, row).await? {
        return Ok(next.waiting(Wait::of("still_shared", super::STILL_SHARED)));
    }
    // Every file to place is checked and read first: the import moves once each one is.
    let files = next.files.clone();
    let mut planned = Vec::new();
    for f in files.iter().filter(|f| f.state == "named") {
        let Some(destination) = f.destination.clone() else {
            continue;
        };
        let (made, refused, last) =
            super::store::place_tries(&deps.pool, row.id, f.ordinal).await?;
        if refused >= TRIES {
            return Ok(next.waiting(Wait {
                class: "placement_refused",
                reason: last.as_deref().map_or(REFUSED_WORDS, words).to_string(),
            }));
        }
        // Another import's placement holds the slot: nothing is read or asked until it settles.
        let open_key = format!("place:{}:{destination}", row.library_id);
        if super::store::slot_held(&deps.pool, &open_key).await? {
            return Ok(next.waiting(Wait::of("occupied", name::OCCUPIED)));
        }
        let folders = folders_of(f);
        let bytes = u64::try_from(f.size_bytes.unwrap_or(0)).unwrap_or(0);
        let (source, target) = (PathBuf::from(&f.source), PathBuf::from(&destination));
        let checked = call(deps.socket.as_deref(), move |s| {
            wire::check_import(s, source, target, bytes, folders, method)
        })
        .await;
        match checked {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::InvalidInput => {
                return Ok(next.waiting(refusal(&e.to_string(), bytes)));
            }
            Err(_) => return Ok(next.waiting(Wait::of("worker_offline", OFFLINE))),
        }
        let content = match content_of(root, f).await {
            Read::Same(content) => content,
            Read::Changed => return Ok(super::changed(row, next)),
            Read::Unreadable => {
                return Ok(next.waiting(Wait::of("download_unreadable", UNREADABLE)));
            }
        };
        let intent = Placement {
            mode: Destination::Replace,
            id: uuid::Uuid::new_v4(),
            original: PathBuf::from(&destination),
            destination: PathBuf::from(&destination),
            staged: PathBuf::from(&f.source),
            expected: None,
            output: content,
            folders,
            link: false,
            method: None,
        }
        .arriving(method);
        planned.push((f.ordinal, intent, open_key, made));
    }
    if planned.is_empty() {
        return Ok(next);
    }
    let detail = format!(
        "{} to {}",
        crate::core::units::counted(planned.len() as i64, "file", "files"),
        match method {
            Method::Copy => "place",
            Method::Hardlink | Method::Symlink => "link",
            Method::Move => "move",
        }
    );
    for (ordinal, intent, open_key, made) in planned {
        let Some(file) = next.files.iter_mut().find(|f| f.ordinal == ordinal) else {
            continue;
        };
        let placement = serde_json::to_value(&intent).unwrap_or(Value::Null);
        file.content = Some(json!({
            "bytes": intent.output.bytes, "sha256": intent.output.sha256,
            "version": file.version,
        }));
        file.placement = Some(placement.clone());
        file.receipt = None;
        file.placed_at = None;
        file.state = "placing".to_string();
        file.reason = None;
        let request = json!({
            "import": row.id, "file": ordinal, "name": file.name(), "title": row.title,
            "library": row.library_id, "version": file.version, "placement": placement,
        });
        next.acts.push((
            ordinal,
            NewAct {
                integration: PLACEMENT.to_string(),
                kind: KIND.to_string(),
                action: PLACE.to_string(),
                key: format!("import:{}:place:{ordinal}:{}", row.id, made + 1),
                ask: None,
                open_key: Some(open_key),
                request,
                subject: row.title_id.map(|id| ("title".to_string(), id.to_string())),
                actor: actor.clone(),
                caused_by: None,
            },
        ));
    }
    Ok(next.to("placing").detail(detail))
}

/// How a placement put its file in the library.
pub(super) fn method_of(f: &FileRow) -> Method {
    f.placement
        .clone()
        .and_then(|p| serde_json::from_value::<Placement>(p).ok())
        .map_or(Method::Copy, |p| p.arrives())
}

/// The same in words.
pub(super) fn method_words(method: Method) -> &'static str {
    match method {
        Method::Copy => "Copy",
        Method::Hardlink => "Hard link",
        Method::Symlink => "Symbolic link",
        Method::Move => "Move",
    }
}

fn replacing(f: &FileRow) -> bool {
    f.placement
        .as_ref()
        .is_some_and(|p| p["expected"].is_object())
}

/// The one value all of `values` have.
fn same<T: PartialEq>(mut values: impl Iterator<Item = Option<T>>) -> Option<T> {
    let first = values.next()??;
    values.all(|v| v.as_ref() == Some(&first)).then_some(first)
}

/// What an import put in the library, for the message of its download: how many files, how many
/// of them in place of one, their size, and what all of them share (quality, group, cut, and the
/// quality of what they replaced). `upgrade`: each took the place of a file its profile rates
/// lower.
pub(super) fn placed_facts(row: &ImportRow, files: &[FileRow]) -> Value {
    let placed: Vec<&FileRow> = files
        .iter()
        .filter(|f| f.to_import() && super::model::kept(&f.state))
        .collect();
    let decided: Vec<Option<Decided>> = placed.iter().map(|f| f.decided()).collect();
    let read: Vec<_> = placed
        .iter()
        .map(|f| super::decide::read_name(f, row).0)
        .collect();
    let replaced = placed.iter().filter(|f| replacing(f)).count();
    let old = |d: &Option<Decided>| {
        let path = &d.as_ref()?.replaced.as_ref()?.path;
        let name = path.rsplit('/').next().unwrap_or(path);
        release::parse(name).quality().map(|q| q.label())
    };
    json!({
        "files": placed.len(),
        "replaced_files": replaced,
        "upgrade": !placed.is_empty()
            && replaced == placed.len()
            && decided.iter().flatten().all(|d| d.accepted),
        "size_bytes": placed.iter().filter_map(|f| f.size_bytes).sum::<i64>(),
        "quality": same(decided.iter().map(|d| d.as_ref()?.quality.clone())),
        "group": same(read.iter().map(|r| r.group.clone())),
        // A cut the name does not state is the usual one: no word on it.
        "edition": same(placed.iter().zip(&read).map(|(f, r)| {
            f.cut_label.clone().filter(|_| !r.editions.is_empty())
        })),
        "replaced": (replaced > 0).then(|| same(decided.iter().map(old))).flatten(),
    })
}

/// Why a confirmed placement is not recorded yet.
enum Back {
    Differs,
    Unreadable,
}

/// The installed file, read through the workspace's read-only library mount: a regular file of
/// the output's size whose sampled print is the source's. The receipt names the slot and the
/// intent's output.
async fn read_back(f: &FileRow, receipt: &Value) -> Result<(), Back> {
    let intent: Placement = f
        .placement
        .clone()
        .and_then(|p| serde_json::from_value(p).ok())
        .ok_or(Back::Differs)?;
    if receipt["id"].as_str() != Some(intent.id.to_string().as_str())
        || receipt["path"].as_str() != intent.destination.to_str()
        || receipt["output"]["sha256"].as_str() != Some(intent.output.sha256.as_str())
        || receipt["output"]["bytes"].as_u64() != Some(intent.output.bytes)
    {
        return Err(Back::Differs);
    }
    let named = f.named().ok_or(Back::Differs)?;
    let root = named.root.trim_end_matches('/').to_string();
    let relative = intent
        .destination
        .to_str()
        .and_then(|d| d.strip_prefix(&format!("{root}/")))
        .map(str::to_string)
        .ok_or(Back::Differs)?;
    let (bytes, print) = (intent.output.bytes, f.print.clone());
    let read = tokio::task::spawn_blocking(move || -> io::Result<bool> {
        let file = tree::held::open(Path::new(&root), &relative)?;
        let meta = file.metadata()?;
        Ok(meta.is_file()
            && meta.len() == bytes
            && Some(singularr_platform::placement::sampled_print(&file)?) == print)
    })
    .await;
    match read {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(Back::Differs),
        _ => Err(Back::Unreadable),
    }
}

/// The receipt an act's answer or its read holds.
fn receipt_of(act: &Act) -> Option<Value> {
    let result = act.result.as_ref()?;
    [&result["confirmed"]["placement"], &result["placement"]]
        .into_iter()
        .find(|v| v.is_object())
        .cloned()
}

/// The outbox's reads of an unknown act are over: none of its jobs is queued or running, and the
/// plan's window has passed since its send. Until then the pass reads nothing of it: the outbox's
/// own reads settle it.
async fn reads_over(deps: &ImportDeps, act: &Act) -> Result<bool, sqlx::Error> {
    let window = PLAN
        .confirm
        .reads()
        .map_or(Duration::ZERO, |(_, _, window)| window);
    let since = act.sent_at.unwrap_or(act.created_at);
    let waited = (chrono::Utc::now() - since).to_std().unwrap_or_default();
    Ok(waited >= window && !crate::core::outbox::checking(&deps.pool, act.id).await?)
}

/// An unknown act whose reads are over (`reads_over`) without the worker's receipt, a copy that
/// outlasts them: each pass reads the worker's `Status` again, and its receipt confirms the act as
/// the outbox's read would. An intent the worker never took (`Absent`) or refused (`Review`) is
/// settled by the outbox's last read: sent again while it may be, else failed with why. A status
/// the worker could not read for a reason that may pass settles nothing: the wait says so, in the
/// worker's words, for the owner to see. The act as it stands after, and the wait while it is
/// still unknown.
async fn reread(deps: &ImportDeps, act: Act) -> Result<(Act, Option<Wait>), sqlx::Error> {
    let Some(intent) = Placing::intent(&act) else {
        return Ok((
            act,
            Some(Wait::of("placement_check", "No placement intent")),
        ));
    };
    match call(deps.socket.as_deref(), move |s| wire::receipt(s, &intent)).await {
        Ok(Some(receipt)) => match deps
            .outbox
            .found(act.id, json!({"placement": receipt}))
            .await?
        {
            Some(confirmed) => Ok((confirmed, None)),
            None => Ok((act, None)),
        },
        Ok(None) => Ok((act, Some(Wait::of("receipt_pending", super::PLACING)))),
        Err(e) if matches!(e.kind(), ErrorKind::NotConnected | ErrorKind::InvalidData) => {
            let last = crate::core::outbox::READS;
            if let Err(e) = deps.outbox.confirm(act.id, act.attempts, last).await {
                tracing::warn!(act = act.id, error = %e, "a placement's last read did not settle it");
            }
            let now = crate::core::outbox::act(&deps.pool, act.id)
                .await?
                .unwrap_or(act);
            let wait = (now.state == UNKNOWN).then(|| Wait::of("receipt_pending", super::PLACING));
            Ok((now, wait))
        }
        Err(e) => {
            let wait = match unread(&e) {
                Some(words) => {
                    tracing::warn!(act = act.id, error = %words, "the placement worker could not read a placement's status");
                    Wait {
                        class: "status_unread",
                        reason: format!("{STATUS_UNREAD}: {words}"),
                    }
                }
                None => Wait::of("worker_offline", OFFLINE),
            };
            Ok((act, Some(wait)))
        }
    }
}

/// A file whose placed copy differs: it stays `placing` with the difference as its reason, its
/// placement settled. Once no sibling is in hand, the import fails with it.
fn differs(f: &FileRow) -> bool {
    f.state == "placing" && f.reason.as_deref() == Some(DIFFERS)
}

/// An import at `placing`: each file's act read. A confirmed one is read back and recorded
/// `placed` with its receipt and `file_imported`; one whose copy differs fails alone; a refused
/// one goes back to the decision in the import's words; one held or not sent goes back to `named`
/// with why; one whose download changed goes back to `named` alone. While a sibling is still in
/// hand the import stays `placing`. Then it fails on a file that differs, or its download is
/// examined again for a file that changed, its placed files kept; when every file is placed, it
/// is `placed`.
pub(super) async fn placing(
    deps: &ImportDeps,
    row: &ImportRow,
    mut next: Next,
) -> Result<Next, sqlx::Error> {
    let mut wait: Option<Wait> = None;
    let mut back = None;
    for i in 0..next.files.len() {
        if next.files[i].state != "placing" || differs(&next.files[i]) {
            continue;
        }
        let act = match next.files[i].act_id {
            Some(id) => crate::core::outbox::act(&deps.pool, id).await?,
            None => None,
        };
        let Some(mut act) = act else {
            if replacing(&next.files[i]) {
                return Ok(next.closed(
                    "failed",
                    "Replacement receipt missing. Check the library before trying again.",
                ));
            }
            // An intent without its act: named again, a new act follows.
            next.files[i].state = "named".to_string();
            back = Some(Wait::of("placement_check", "Placement not sent"));
            continue;
        };
        if act.state == UNKNOWN {
            if reads_over(deps, &act).await? {
                let (now, still) = reread(deps, act).await?;
                act = now;
                if still.is_some() {
                    wait = still;
                }
            } else {
                wait = Some(Wait::of("receipt_pending", super::PLACING));
            }
        }
        match act.state.as_str() {
            CONFIRMED => {
                let Some(receipt) = receipt_of(&act) else {
                    next.files[i].reason = Some(DIFFERS.to_string());
                    continue;
                };
                match read_back(&next.files[i], &receipt).await {
                    Ok(()) => {
                        let file = &mut next.files[i];
                        file.state = "placed".to_string();
                        file.receipt = Some(receipt.clone());
                        file.placed_at = Some(chrono::Utc::now());
                        let mut event = ev(
                            "file_imported",
                            row,
                            ACTOR,
                            json!({"file": file.name(), "source": file.source,
                                   "destination": file.destination, "receipt": receipt,
                                   "act": act.id, "mode": if replacing(file) {"replace"} else {"copy"},
                                   "method": method_of(file), "left": receipt["left"] == true}),
                        );
                        if replacing(file) {
                            event.subject_type = "native_replacement".into();
                            event.subject_id = row.id.to_string();
                        }
                        next.events.push(event);
                    }
                    Err(Back::Differs) => next.files[i].reason = Some(DIFFERS.to_string()),
                    Err(Back::Unreadable) => {
                        wait = Some(Wait::of("folder_unavailable", name::UNAVAILABLE));
                    }
                }
            }
            FAILED | CANCELLED => {
                let error = act
                    .error
                    .clone()
                    .unwrap_or_else(|| "Not placed".to_string());
                if act.error_class.as_deref() == Some(replacements::ASKS) {
                    // Nothing was asked of the worker: the owner decides after all.
                    let file = &mut next.files[i];
                    file.state = "decided".into();
                    file.reason = Some(super::decide::UPGRADE_HELD.into());
                    (file.placement, file.destination, file.convention) = (None, None, None);
                    let held = super::decide::UPGRADE_HELD;
                    return Ok(next
                        .to("decided")
                        .waiting(Wait::of(super::class_of(held), held)));
                }
                if replacing(&next.files[i]) || act.action == REPLACE_IMPORT {
                    let why = "Replacement stopped. Check the file and recovery folder before trying again.".to_string();
                    next.files[i].reason = Some(why.clone());
                    next.files[i].state = "refused".into();
                    return Ok(next.closed("failed", &why));
                }
                let class = act.error_class.as_deref().unwrap_or_default();
                let file = &mut next.files[i];
                if class == SOURCE_CHANGED {
                    // Its download changed after the intent: this file alone goes back, examined
                    // again once no sibling is in hand.
                    file.state = "named".to_string();
                    file.reason = Some(CHANGED.to_string());
                } else if class == REFUSED {
                    // The worker's refusal: the decision answers it again.
                    file.state = "decided".to_string();
                    file.reason = Some(words(&error).to_string());
                } else {
                    file.state = "named".to_string();
                    back = Some(match class {
                        ACCESS => Wait::of("read_only", READ_ONLY),
                        GRANT => Wait {
                            class: "grant",
                            reason: error,
                        },
                        NO_SYNC => Wait::of("sync_off", SYNC_IS_OFF),
                        UNREACHABLE | UNAVAILABLE => Wait::of("worker_offline", OFFLINE),
                        _ => Wait {
                            class: "placement_check",
                            reason: error,
                        },
                    });
                }
            }
            _ => {}
        }
    }
    // A placement still in hand keeps the import placing: what came back of the others waits
    // for it, in their files.
    let in_hand = next
        .files
        .iter()
        .any(|f| f.state == "placing" && !differs(f));
    if !in_hand {
        if next.files.iter().any(differs) {
            return Ok(next.closed("failed", DIFFERS));
        }
        if next
            .files
            .iter()
            .any(|f| f.state == "named" && f.reason.as_deref() == Some(CHANGED))
        {
            return Ok(super::changed(row, next));
        }
        if let Some(why) = next
            .files
            .iter()
            .find(|f| f.state == "decided")
            .map(|f| f.reason.clone().unwrap_or_default())
        {
            return Ok(next.to("decided").detail(why));
        }
        if next.files.iter().any(|f| f.state == "named") {
            let next = next.to("named");
            return Ok(match back {
                Some(why) => next.waiting(why),
                None => next,
            });
        }
    }
    let open = next
        .files
        .iter()
        .any(|f| f.to_import() && !super::model::kept(&f.state) && f.state != "not_needed");
    if !open && next.files.iter().any(|f| super::model::kept(&f.state)) {
        let placed = next
            .files
            .iter()
            .filter(|f| super::model::kept(&f.state))
            .count();
        let detail = crate::core::units::counted(placed as i64, "file placed", "files placed");
        return Ok(next.to("placed").detail(detail));
    }
    Ok(match wait {
        Some(w) => next.waiting(w),
        None => next,
    })
}

/// Which access book says whether `place` is on: the process's own, or the one the pass loads.
#[derive(Clone)]
enum Book {
    Engines(Arc<EngineSet>),
    Own(Arc<AccessBook>),
}

/// An act's file as its send reads it: the import's state, the file's, the file's act, its
/// version and its source.
type Mine = (String, String, Option<i64>, Option<String>, String);

/// The delivery of the acts `place`: sent to the placement worker on its socket, while the sync
/// runs.
#[derive(Clone)]
pub struct Placing {
    pool: PgPool,
    book: Book,
    socket: Option<PathBuf>,
    sync: bool,
    upgrade: Option<Arc<ImportDeps>>,
}

impl Placing {
    pub(super) fn own(
        pool: PgPool,
        book: Arc<AccessBook>,
        socket: Option<PathBuf>,
        sync: bool,
    ) -> Placing {
        Placing {
            pool,
            book: Book::Own(book),
            socket,
            sync,
            upgrade: None,
        }
    }

    fn allows(&self) -> bool {
        match &self.book {
            Book::Engines(engines) => engines.access.allows(PLACEMENT, PLACE),
            Book::Own(book) => book.allows(PLACEMENT, PLACE),
        }
    }

    fn intent(act: &Act) -> Option<Placement> {
        serde_json::from_value(act.request["placement"].clone()).ok()
    }

    /// The act is still its import's: the import is `placing`, the file's act is this one, and
    /// the source's version is the one the intent was made from.
    async fn still_wanted(&self, act: &Act) -> Result<Option<String>, sqlx::Error> {
        let mine: Option<Mine> = sqlx::query_as(
            "SELECT i.state, f.state, f.act_id, f.version, f.source
               FROM native_import_files f JOIN native_imports i ON i.id = f.import_id
              WHERE f.import_id = $1 AND f.ordinal = $2",
        )
        .bind(act.request["import"].as_i64().unwrap_or(-1))
        .bind(act.request["file"].as_i64().unwrap_or(-1) as i32)
        .fetch_optional(&self.pool)
        .await?;
        let Some((import, file, act_id, version, source)) = mine else {
            return Ok(Some("Import gone".to_string()));
        };
        if import != "placing" || file != "placing" || act_id != Some(act.id) {
            return Ok(Some("No longer this import's placement".to_string()));
        }
        let now = tokio::task::spawn_blocking(move || std::fs::symlink_metadata(&source))
            .await
            .ok()
            .and_then(Result::ok)
            .filter(std::fs::Metadata::is_file)
            .map(|m| examine::version(&m));
        Ok((now.is_none() || now != version).then(|| CHANGED.to_string()))
    }
}

/// The outbox with the acts `place` of the placement worker, read in `engines`' access book. With
/// the sync off (`sync` false) each is held before it is sent, as every other delivery is.
pub fn with(acts: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    let delivery = Placing {
        pool: pool.clone(),
        book: Book::Engines(engines.clone()),
        socket: engines.placement_socket.clone(),
        upgrade: None,
        sync,
    };
    acts.deliver(KIND, PLACE, Arc::new(delivery))
}

/// Only a process with the live decision inputs can deliver a replacement.
pub fn with_upgrade(acts: Outbox, deps: &ImportDeps, sync: bool) -> Outbox {
    let mut delivery = Placing::own(
        deps.pool.clone(),
        deps.access.clone(),
        deps.socket.clone(),
        sync,
    );
    delivery.upgrade = Some(Arc::new(deps.clone()));
    let acts = acts.deliver(KIND, REPLACE_IMPORT, Arc::new(delivery));
    let acts = changes::with(replacements::with_undo(acts, deps, sync), deps, sync);
    subtitles::with(acts, deps, sync)
}

pub(super) fn own(acts: Outbox, delivery: Placing) -> Outbox {
    acts.deliver(KIND, PLACE, Arc::new(delivery))
}

#[async_trait]
impl Deliver for Placing {
    fn plan(&self, _act: &Act) -> Plan {
        PLAN
    }

    /// Held back: the sync off, no worker, or `place` read-only. Its reads go on.
    fn held(&self, _act: &Act) -> Option<Held> {
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        if self.socket.is_none() {
            return Some(Held::new(NO_WORKER, UNAVAILABLE));
        }
        (self.upgrade.is_none() && !self.allows()).then(|| Held::new(READ_ONLY, ACCESS))
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    // Only the worker's receipt settles a placement: no person does.
    fn accepts_manual_confirmation(&self, _act: &Act) -> bool {
        false
    }

    fn accepts_manual_failure(&self, _act: &Act) -> bool {
        false
    }

    fn settles_by_hand_while_checking(&self, _act: &Act) -> bool {
        false
    }

    async fn send(&self, act: &Act) -> Delivered {
        let no = |error: &str, class: &str| Delivered::No {
            error: error.to_string(),
            class: class.to_string(),
            result: None,
        };
        let Some(intent) = Self::intent(act) else {
            return no("No placement intent", REFUSED);
        };
        match self.still_wanted(act).await {
            Ok(None) => {}
            Ok(Some(why)) if why == CHANGED => return no(CHANGED, SOURCE_CHANGED),
            Ok(Some(why)) => return no(&why, REFUSED),
            Err(e) => {
                return Delivered::Unknown {
                    error: e.to_string(),
                    result: None,
                };
            }
        }
        if act.actor == replacements::AUTOMATIC {
            let library = act.request["library"].as_str().unwrap_or_default();
            let asks = async {
                let mut conn = self.pool.acquire().await?;
                replacements::asks(&mut conn, library).await
            };
            match asks.await {
                Ok(false) => {}
                Ok(true) => {
                    return no("The library asks before replacing", replacements::ASKS);
                }
                Err(_) => return no("Cannot verify the placement settings", REFUSED),
            }
        }
        let _permission = match &self.upgrade {
            Some(deps) => match super::upgrade::before_send(deps, act, &intent).await {
                Ok(lock) => Some(lock),
                Err(crate::core::error::AppError::Db(_)) => {
                    return no("Cannot verify the placement settings", REFUSED);
                }
                Err(e) => return no(&e.to_string(), REFUSED),
            },
            None if intent.expected.is_some() || act.action != PLACE => {
                return no("Replacement requires owner confirmation", REFUSED);
            }
            None => None,
        };
        let placed = call(self.socket.as_deref(), move |s| wire::submit(s, &intent)).await;
        match placed {
            Ok(receipt) => Delivered::Answered(json!({"placement": receipt})),
            Err(e) if e.kind() == ErrorKind::InvalidData => no(&e.to_string(), REFUSED),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                no(OFFLINE, UNREACHABLE)
            }
            Err(_) => Delivered::Unknown {
                error: RECEIPT_PENDING.to_string(),
                result: None,
            },
        }
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let intent = Self::intent(act).ok_or("No placement intent")?;
        match call(self.socket.as_deref(), move |s| wire::receipt(s, &intent)).await {
            Ok(Some(receipt)) => Ok(Confirmation::Done(json!({"placement": receipt}))),
            Ok(None) => Ok(Confirmation::NotYet),
            Err(e) if e.kind() == ErrorKind::NotConnected => Ok(Confirmation::Absent),
            Err(e) if e.kind() == ErrorKind::InvalidData => Ok(Confirmation::Failed(e.to_string())),
            Err(e) => Err(e.to_string()),
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut words = Map::new();
        for key in ["import", "file", "name", "title", "library"] {
            if let Some(v) = act.request.get(key) {
                words.insert(key.to_string(), v.clone());
            }
        }
        words
    }

    fn not_done(&self, _act: &Act) -> String {
        "Not placed".to_string()
    }

    /// Each change of a placement brings its import's next look forward.
    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE native_imports SET next_look_at = NULL WHERE id = $1")
            .bind(act.request["import"].as_i64().unwrap_or(-1))
            .execute(tx.conn())
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each refusal reads in the import's words: the worker's own messages and the system's
    /// common errors, the download's side apart from the library's.
    #[test]
    fn a_refusal_reads_in_the_import_s_words_whichever_its_text() {
        for (refusal, expected) in [
            ("recovery requires an empty library slot", name::OCCUPIED),
            ("a different file owns the destination", name::OCCUPIED),
            ("File exists (os error 17)", name::OCCUPIED),
            ("Name in use", name::OCCUPIED),
            ("Library not writable", NOT_WRITABLE),
            ("Permission denied (os error 13)", NOT_WRITABLE),
            ("Operation not permitted (os error 1)", NOT_WRITABLE),
            ("Read-only file system (os error 30)", NOT_WRITABLE),
            ("No space left on device (os error 28)", name::NO_ROOM),
            ("Not enough space", name::NO_ROOM),
            ("Disk quota exceeded (os error 122)", name::NO_ROOM),
            ("installed file or recovery copy has changed", DIFFERS),
            ("the installed file changed", DIFFERS),
            ("Library folder unavailable", name::UNAVAILABLE),
            (MOUNT_MISMATCH, MOUNT_MISMATCH),
            (LINK_MOUNT, LINK_MOUNT),
            (LINK_OWNER, LINK_OWNER),
            (JOURNAL_MISMATCH, JOURNAL_MISMATCH),
            ("Not a directory (os error 20)", name::UNAVAILABLE),
            (
                "directory is outside the configured roots",
                name::UNAVAILABLE,
            ),
            (
                "Library folder unavailable: the destination is under none of the worker's library roots",
                name::UNAVAILABLE,
            ),
            ("staged output differs from the approved media", CHANGED),
            (
                "Source unreadable: No such file or directory (os error 2)",
                UNREADABLE,
            ),
            (
                "Source unreadable: Permission denied (os error 13)",
                UNREADABLE,
            ),
            (
                "the placement ID already names another request",
                REFUSED_WORDS,
            ),
        ] {
            assert_eq!(words(refusal), expected, "{refusal}");
        }
    }
}
