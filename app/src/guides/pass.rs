//! The pass that brings the guide catalog up to date. Its job runs it.
//!
//! 1. The source is asked where it is: the branch's commit on GitHub, sent with the stored
//!    answer (304: nothing changed), or the folder's files.
//! 2. The commit's listing names every file by path, git blob id and size. The entry of
//!    `metadata.json` is checked first: once, a blob id, within the limit of that file. Only
//!    then is the file fetched, checked against that entry and read.
//! 3. The files the catalog reads and the limits are worked out on the listing
//!    (`singularr_core::guide::layout`). A listing that passes a limit of the whole or names
//!    a path outside the layout stops the pass before another file is fetched. So does a
//!    `metadata.json` that no longer names a kind the catalog holds items of.
//! 4. Each file whose blob is not stored yet is fetched, four at once. Its git blob id must be
//!    the listing's. It is stored as it arrives: a pass that fails later keeps it. The next
//!    pass fetches the rest. A file that is no text is stored nowhere: it becomes an item
//!    with that reason. The download turned off ends the pass before its next file.
//! 5. One transaction replaces the items by the new listing's, moves the source to the new
//!    revision and its place and appends `guides_updated`. A job's run proves its lease in
//!    that commit. A listing that gives no item that reads replaces nothing.
//! 6. The catalog in memory is swapped after the commit. A reader sees one whole revision.
//!
//! A failed pass changes neither the items nor the catalog in memory. One bad file fails no
//! pass: it is one item with its reason. Every write on the source's row is made under the
//! run's lease: a run that lost it writes nothing, its failure included.
//!
//! A pass that failed is tried again after an hour, then after twice the wait each time, a
//! day at most. A failure in a revision's own files is remembered with that revision: while
//! the source stays there, a pass asks where the source is and stops.

use super::source::{self, Asked, Failure};
use super::store::{self, NewItem, Revised, SourceRow};
use super::{Guides, Held, LABEL, READERS, Reads, SOURCE};
use crate::core::config::GuidesConfig;
use crate::core::journal::{Journal, event};
use crate::core::outbound::Outbound;
use crate::core::runtime::{self, Cx, Done, Failed, Handler};
use crate::settings::Settings;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{FuturesUnordered, StreamExt};
use serde_json::json;
use singularr_core::guide::catalog::{Catalog, Entry};
use singularr_core::guide::layout::{self, LayoutError, Limits, Metadata, Role, Unread, Wanted};
use singularr_core::guide::{App, Kind, Problem, SHARED, UnreadKeys, blob, is_control, text_of};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Files fetched at once.
const AT_ONCE: usize = 4;
/// Who the journal names for a pass.
pub const ACTOR: &str = "guides";
/// The longest line a pass gives its job and the longest failure it records, in bytes.
pub const LINE_MAX: usize = 400;
/// The line of a pass that fetched nothing: the download is off.
pub const OFF: &str = "Download off";
/// The line of a pass that fetched nothing: the sync is off.
pub const SYNC_OFF: &str = "Sync off";

/// What a pass needs: the database, the journal, the way out, the settings (with the
/// configuration), the catalog in memory and the limits.
#[derive(Clone)]
pub struct GuideDeps {
    pub pool: PgPool,
    pub journal: Journal,
    pub out: Outbound,
    pub settings: Arc<Settings>,
    pub guides: Guides,
    pub limits: Limits,
}

/// The files of one revision. Each file to read is stored, or named in `no_text`.
struct Revision {
    /// `github` or `folder`. Then the place the files were read from.
    kind: &'static str,
    location: String,
    id: String,
    at: Option<DateTime<Utc>>,
    etag: Option<String>,
    /// The revision the source was at before.
    previous: Option<String>,
    files: Vec<Wanted>,
    /// Files of the folders the catalog reads that are not read.
    unread: Vec<Unread>,
    /// The reason of each file whose bytes are no text, by blob id: nothing of them is stored.
    no_text: HashMap<String, Problem>,
    /// The keys of `metadata.json` this build does not know.
    unknown: UnreadKeys,
}

/// What a source answered.
enum Found {
    /// Nothing to write: the line for the job.
    Same(String),
    New(Box<Revision>),
}

/// What a download brought.
enum Fetched {
    /// Every file. The files that are no text, by blob id: nothing of them is stored.
    All(HashMap<String, Problem>),
    /// The download was turned off on the way: the files fetched so far are stored.
    Stopped,
}

fn db(e: sqlx::Error) -> Failure {
    Failure::from(format!("the guide catalog could not be written: {e}"))
}

/// The failure of a commit under the run's lease.
fn lost_or(e: sqlx::Error) -> Failure {
    if runtime::lost(&e) {
        Failure::from("the run's lease is lost: nothing was written")
    } else {
        db(e)
    }
}

fn same(revision: &str) -> String {
    format!("{LABEL} at {}, no change", source::short(revision))
}

/// A text as the job's line or the source's row may hold it: one line without a control
/// character, [`LINE_MAX`] bytes at most. A text of a pass can quote a path or a key of the
/// guide.
pub fn line(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(LINE_MAX));
    for c in text.chars() {
        let c = if is_control(c) { ' ' } else { c };
        if out.len() + c.len_utf8() > LINE_MAX {
            break;
        }
        out.push(c);
    }
    out
}

/// One pass. Returns the line for the job. A failure is kept on the source's row
/// (`last_error`) with the count of failures in a row. The items and the catalog in memory
/// stay as they were.
///
/// `journal` is fenced by the lease of the job's run (`GuidesJob`): the transactions that
/// write the new revision, a pass without news and a failure commit only while that lease
/// holds.
pub async fn pass(deps: &GuideDeps, journal: &Journal) -> Result<String, Failure> {
    match run(deps, journal).await {
        Ok(text) => Ok(line(&text)),
        Err(mut failure) => {
            failure.error = line(&failure.error);
            match record(deps, journal, &failure).await {
                Ok(Some(failures)) => {
                    if failure.again.is_none() {
                        failure.again = Some(source::backoff(failures));
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "the guide catalog's failure could not be recorded");
                }
            }
            Err(failure)
        }
    }
}

/// Keep a failure on the source's row, under the run's lease. Returns how many passes failed
/// in a row. None: nothing was written, since the run's lease is lost or the source has no
/// row.
async fn record(
    deps: &GuideDeps,
    journal: &Journal,
    failure: &Failure,
) -> Result<Option<i32>, sqlx::Error> {
    let mut tx = journal.begin(&deps.pool).await?;
    let failures = store::failed(
        tx.conn(),
        SOURCE,
        &failure.error,
        failure.commit.as_deref(),
        READERS,
    )
    .await?;
    match tx.commit().await {
        Ok(_) => Ok(failures),
        Err(e) if runtime::lost(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

async fn run(deps: &GuideDeps, journal: &Journal) -> Result<String, Failure> {
    let found = match super::reads(&deps.settings) {
        // A folder is read whether or not the download or the sync is on: nothing is sent.
        Reads::Folder(folder) => from_folder(deps, journal, folder).await?,
        Reads::Off => return Ok(OFF.to_string()),
        Reads::SyncOff => return Ok(SYNC_OFF.to_string()),
        Reads::Download => from_github(deps, journal, &deps.settings.config().guides).await?,
    };
    match found {
        Found::Same(line) => Ok(line),
        Found::New(revision) => write(deps, journal, *revision).await,
    }
}

/// The catalog is held at the row's revision: memory and the row name one revision, the
/// items were read from the place asked now, by this version of the readers.
fn holds(deps: &GuideDeps, row: &SourceRow, kind: &str, location: &str) -> bool {
    row.revision.is_some()
        && deps.guides.current().revision == row.revision
        && row.readers == Some(READERS)
        && row.kind == kind
        && row.location == location
}

/// A pass reached the source and found nothing new: written under the run's lease.
async fn checked(deps: &GuideDeps, journal: &Journal, etag: Option<&str>) -> Result<(), Failure> {
    let mut tx = journal.begin(&deps.pool).await.map_err(db)?;
    store::checked(tx.conn(), SOURCE, etag).await.map_err(db)?;
    tx.commit().await.map(|_| ()).map_err(lost_or)
}

/// The failure a pass ends with at a revision whose own files failed a pass of these readers
/// before: nothing of the revision is read again. None: the revision is no such one.
fn remembered(row: &SourceRow, revision: &str) -> Option<Failure> {
    (row.failed_revision.as_deref() == Some(revision) && row.failed_readers == Some(READERS)).then(
        || Failure {
            error: row
                .last_error
                .clone()
                .unwrap_or_else(|| format!("{LABEL} at {} does not read", source::short(revision))),
            again: Some(super::EVERY),
            commit: Some(revision.to_string()),
        },
    )
}

/// A `metadata.json` that no longer names a kind the catalog holds items of would empty that
/// kind without a word: the pass is refused and the catalog stays. A source read from another
/// place than the items were is a catalog of its own: nothing of it is held against them.
fn dropped(deps: &GuideDeps, metadata: &Metadata) -> Result<(), Failure> {
    let held = deps.guides.current();
    match held.catalog.dropped_by(metadata).first() {
        Some((app, kind)) => Err(Failure::from(format!(
            "metadata.json names no {} of {} and the catalog holds some: the catalog stays",
            kind.key().replace('_', " "),
            app.key()
        ))),
        None => Ok(()),
    }
}

async fn from_github(
    deps: &GuideDeps,
    journal: &Journal,
    config: &GuidesConfig,
) -> Result<Found, Failure> {
    let location = format!("{}@{}", config.repository, config.branch);
    let row = store::ensure_source(&deps.pool, SOURCE, LABEL, "github", &location)
        .await
        .map_err(db)?;
    let held = holds(deps, &row, "github", &location);
    let same_place = row.kind == "github" && row.location == location;
    // The stored answer goes along only while a catalog of that place is held: without one
    // the files are wanted whatever the branch answers.
    let etag = row.etag.as_deref().filter(|_| held);
    let head = match source::head(&deps.out, config, etag).await? {
        Asked::Same => {
            checked(deps, journal, None).await?;
            return Ok(Found::Same(same(
                row.revision.as_deref().unwrap_or_default(),
            )));
        }
        Asked::Head(head) => head,
    };
    if held && row.revision.as_deref() == Some(head.id.as_str()) {
        checked(deps, journal, head.etag.as_deref()).await?;
        return Ok(Found::Same(same(&head.id)));
    }
    if let Some(failure) = remembered(&row, &head.id) {
        return Err(failure);
    }
    // From here a failure in what the commit holds is the commit's own: it is remembered.
    let commit = head.id.clone();
    let listing = source::listing(&deps.out, config, &commit).await?;
    // `metadata.json` first: it names the folders. Its entry is checked before it is fetched:
    // once, a blob id, within the limit of that file. Its bytes are checked against that
    // entry before they are read. No other file is asked before it has read.
    let meta = layout::metadata_file(&listing, &deps.limits)
        .map_err(|e| Failure::from(e).of_commit(&commit))?;
    let no_text = match fetch_missing(deps, config, &commit, std::slice::from_ref(&meta)).await? {
        Fetched::All(no_text) => no_text,
        Fetched::Stopped => return Ok(Found::Same(OFF.to_string())),
    };
    if let Some(problem) = no_text.get(&meta.blob) {
        return Err(Failure::from(LayoutError::Metadata(problem.clone())).of_commit(&commit));
    }
    let text = store::bodies(&deps.pool, std::slice::from_ref(&meta.blob))
        .await
        .map_err(db)?
        .remove(&meta.blob)
        .ok_or_else(|| Failure::from("metadata.json is not stored"))?;
    let metadata = layout::metadata(text.as_bytes(), &deps.limits)
        .map_err(|e| Failure::from(e).of_commit(&commit))?;
    if same_place {
        dropped(deps, &metadata).map_err(|failure| failure.of_commit(&commit))?;
    }
    let selection = layout::wanted(&metadata, &listing, &deps.limits)
        .map_err(|e| Failure::from(e).of_commit(&commit))?;
    let no_text = match fetch_missing(deps, config, &commit, &selection.files).await? {
        Fetched::All(no_text) => no_text,
        Fetched::Stopped => return Ok(Found::Same(OFF.to_string())),
    };
    Ok(Found::New(Box::new(Revision {
        kind: "github",
        location,
        id: commit,
        at: head.at,
        etag: head.etag,
        previous: row.revision,
        files: selection.files,
        unread: selection.unread,
        no_text,
        unknown: metadata.unknown,
    })))
}

/// Fetch the files whose blobs are not stored yet, each checked and stored as it arrives. A
/// file read as two kinds is fetched once. The download turned off stops it before its next
/// file: the files on their way are taken, no other is asked.
async fn fetch_missing(
    deps: &GuideDeps,
    config: &GuidesConfig,
    commit: &str,
    files: &[Wanted],
) -> Result<Fetched, Failure> {
    let mut ids: Vec<String> = files.iter().map(|file| file.blob.clone()).collect();
    ids.sort();
    ids.dedup();
    let missing: HashSet<String> = store::missing(&deps.pool, &ids)
        .await
        .map_err(db)?
        .into_iter()
        .collect();
    let mut once = HashSet::new();
    let mut wanted = Wanted::to_fetch(files)
        .into_iter()
        .filter(|file| missing.contains(&file.blob) && once.insert(file.blob.clone()))
        .cloned()
        .collect::<Vec<Wanted>>()
        .into_iter()
        .peekable();
    // Each fetch owns what it uses: the job's future is `Send` without a borrow across them.
    let mut no_text = HashMap::new();
    let mut running = FuturesUnordered::new();
    let mut stopped = false;
    loop {
        while !stopped && running.len() < AT_ONCE && wanted.peek().is_some() {
            // The switch is read before each file: turned off, the pass asks for no other.
            if super::reads(&deps.settings) != Reads::Download {
                stopped = true;
                break;
            }
            let Some(file) = wanted.next() else {
                break;
            };
            running.push(fetch_one(
                deps.pool.clone(),
                deps.out.clone(),
                config.clone(),
                commit.to_string(),
                file,
            ));
        }
        match running.next().await {
            Some(result) => {
                if let Some((blob, problem)) = result? {
                    no_text.insert(blob, problem);
                }
            }
            None => break,
        }
    }
    Ok(if stopped {
        Fetched::Stopped
    } else {
        Fetched::All(no_text)
    })
}

async fn fetch_one(
    pool: PgPool,
    out: Outbound,
    config: GuidesConfig,
    commit: String,
    file: Wanted,
) -> Result<Option<(String, Problem)>, Failure> {
    let bytes = source::file(&out, &config, &commit, &file.path).await?;
    keep(&pool, &file, &bytes).await
}

/// Check one file's bytes against the listing and store them. Bytes that are not the ones
/// the listing names fail the pass. Bytes that are no text are stored nowhere: the blob id
/// and the reason are returned, the file becomes an item with that reason.
async fn keep(
    pool: &PgPool,
    file: &Wanted,
    bytes: &[u8],
) -> Result<Option<(String, Problem)>, Failure> {
    if bytes.len() as u64 != file.bytes || blob::id(bytes) != file.blob {
        return Err(Failure::from(format!(
            "{} is not the file the listing names: its git blob id differs",
            file.path
        )));
    }
    match text_of(bytes) {
        Ok(text) => {
            store::put_blob(pool, &file.blob, text).await.map_err(db)?;
            Ok(None)
        }
        Err(problem) => Ok(Some((file.blob.clone(), problem))),
    }
}

/// A folder whose files hold CR LF was named once in the log of this process.
static CRLF_NAMED: AtomicBool = AtomicBool::new(false);

async fn from_folder(deps: &GuideDeps, journal: &Journal, folder: &str) -> Result<Found, Failure> {
    let row = store::ensure_source(&deps.pool, SOURCE, LABEL, "folder", folder)
        .await
        .map_err(db)?;
    let held = holds(deps, &row, "folder", folder);
    let same_place = row.kind == "folder" && row.location == folder;
    let (root, limits) = (PathBuf::from(folder), deps.limits);
    let read = tokio::task::spawn_blocking(move || source::read_folder(&root, &limits))
        .await
        .map_err(|e| Failure::from(format!("the guide folder could not be read: {e}")))??;
    if let Some(path) = &read.crlf
        && !CRLF_NAMED.swap(true, Ordering::Relaxed)
    {
        tracing::warn!(
            file = %path,
            "a file of the guide folder holds CR LF line endings: a checkout that converts line endings has other blob ids than the repository"
        );
    }
    if held && row.revision.as_deref() == Some(read.revision.as_str()) {
        checked(deps, journal, None).await?;
        return Ok(Found::Same(same(&read.revision)));
    }
    if let Some(failure) = remembered(&row, &read.revision) {
        return Err(failure);
    }
    let revision = read.revision.clone();
    if same_place {
        dropped(deps, &read.metadata).map_err(|failure| failure.of_commit(&revision))?;
    }
    let mut ids: Vec<String> = read
        .files
        .iter()
        .map(|(file, _)| file.blob.clone())
        .collect();
    ids.sort();
    ids.dedup();
    let missing: HashSet<String> = store::missing(&deps.pool, &ids)
        .await
        .map_err(db)?
        .into_iter()
        .collect();
    let mut no_text = HashMap::new();
    let mut files = Vec::with_capacity(read.files.len());
    for (file, bytes) in read.files {
        if missing.contains(&file.blob)
            && let Some((blob, problem)) = keep(&deps.pool, &file, &bytes).await?
        {
            no_text.insert(blob, problem);
        }
        files.push(file);
    }
    Ok(Found::New(Box::new(Revision {
        kind: "folder",
        location: folder.to_string(),
        id: revision,
        at: None,
        etag: None,
        previous: row.revision,
        files,
        unread: read.unread,
        no_text,
        unknown: read.unknown,
    })))
}

/// Read the stored files of a revision as items and write them as the catalog: one
/// transaction, then the catalog in memory.
async fn write(deps: &GuideDeps, journal: &Journal, revision: Revision) -> Result<String, Failure> {
    let mut ids: Vec<String> = revision
        .files
        .iter()
        .filter(|file| !revision.no_text.contains_key(&file.blob))
        .map(|file| file.blob.clone())
        .collect();
    ids.sort();
    ids.dedup();
    let bodies = store::bodies(&deps.pool, &ids).await.map_err(db)?;
    let mut entries = Vec::with_capacity(revision.files.len() + revision.unread.len());
    let mut license = None;
    for file in &revision.files {
        if let Some(problem) = revision.no_text.get(&file.blob) {
            // No text of the file is held: an item with that reason. `metadata.json` never
            // comes here. A license that is no text is no license.
            entries.extend(Entry::no_text(file, problem.clone()));
            continue;
        }
        let Some(body) = bodies.get(&file.blob) else {
            return Err(Failure::from(format!("{} is not stored", file.path)));
        };
        match file.role {
            Role::Metadata => {}
            Role::License => license = Some(body.as_str()),
            Role::Item(_) => entries.extend(Entry::read(file, body.as_bytes())),
        }
    }
    // A file that is not read (its name, its size, an entry of a folder that cannot be
    // read): one item with its reason.
    entries.extend(revision.unread.iter().map(Entry::unread));
    let catalog = Catalog::build(entries);
    if let Some(twice) = catalog.twice().first() {
        return Err(Failure::from(format!(
            "two files carry the key {}: {} and {}",
            twice.key, twice.kept, twice.other
        ))
        .of_commit(&revision.id));
    }
    // A listing that gives no item that reads replaces no catalog. A guide that moved its
    // files looks that way. A guide that was emptied on purpose is not expected.
    let reads = catalog
        .entries()
        .iter()
        .filter(|entry| entry.kind != Kind::Description && entry.item.is_ok())
        .count();
    if reads == 0 {
        return Err(Failure::from(format!(
            "{LABEL} at {} gives no item that reads: the catalog stays",
            source::short(&revision.id)
        ))
        .of_commit(&revision.id));
    }
    let items: Vec<NewItem> = catalog
        .entries()
        .iter()
        .map(|entry| NewItem {
            app: entry.app.map_or(SHARED, App::key).to_string(),
            kind: entry.kind.key().to_string(),
            key: entry.key.clone(),
            name: entry.name.clone(),
            path: entry.path.clone(),
            blob: entry.blob.clone(),
            problem: entry.problem().map(str::to_owned),
        })
        .collect();
    let problems = catalog.problems();
    let unread = catalog.unread();
    let unknown = revision.unknown.line();

    let mut tx = journal.begin(&deps.pool).await.map_err(db)?;
    let replaced = store::replace_items(tx.conn(), SOURCE, &revision.id, &items)
        .await
        .map_err(db)?;
    let changed = replaced.any();
    store::revised(
        tx.conn(),
        SOURCE,
        Revised {
            kind: revision.kind,
            location: &revision.location,
            revision: &revision.id,
            revised_at: revision.at,
            etag: revision.etag.as_deref(),
            license,
            changed,
            readers: READERS,
            unread: Some(unknown.as_str()).filter(|line| !line.is_empty()),
        },
    )
    .await
    .map_err(db)?;
    // A new commit that changes no file the catalog reads moves the revision and is no event.
    if changed {
        tx.append_one(event(
            "guides_updated",
            "guide",
            SOURCE,
            ACTOR,
            json!({
                "source": SOURCE,
                "label": LABEL,
                "revision": revision.id,
                "previous": revision.previous,
                "items": items.len(),
                "added": replaced.added,
                "changed": replaced.changed,
                "removed": replaced.removed,
                "refused": problems,
            }),
        ))
        .await
        .map_err(db)?;
    }
    tx.commit().await.map_err(lost_or)?;
    deps.guides.put(Held::of(
        catalog,
        Some(revision.id.clone()),
        super::base_of(revision.kind, &revision.location, Some(&revision.id)),
    ));

    let mut line = format!(
        "{LABEL} at {}: {} items",
        source::short(&revision.id),
        items.len()
    );
    if revision.previous.is_some() {
        line.push_str(&format!(
            ", {} added, {} changed, {} removed",
            replaced.added, replaced.changed, replaced.removed
        ));
    }
    if problems > 0 {
        line.push_str(&format!(", {problems} refused"));
    }
    // The keys nobody reads: a few by name, the others by their number.
    if !unread.is_empty() {
        line.push_str(&format!(", not read: {}", unread.line()));
    }
    if !unknown.is_empty() {
        line.push_str(&format!(", unknown in metadata.json: {unknown}"));
    }
    Ok(line)
}

/// Ask the job for a pass now: the owner asked, or turned the download on or off.
pub async fn wake(pool: &PgPool) -> Result<runtime::RunNow, sqlx::Error> {
    runtime::run_now(pool, super::JOB).await
}

/// The wait before the next daily run: the job's interval, a quarter of an hour less or more.
/// The installations of the world do not all ask at one minute.
fn daily() -> Duration {
    let spread = Duration::from_secs(30 * 60);
    let part = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| u64::from(since.subsec_nanos()))
        % spread.as_secs();
    super::EVERY - spread / 2 + Duration::from_secs(part)
}

/// `guides.sync`: one pass ([`pass`]). It runs once a day, a quarter of an hour sooner or
/// later. A failed run asks for the next one after an hour, then after twice the wait each
/// time, or at the time GitHub names when its limit of calls is used up: a day at most. The
/// transactions that write on the source prove the run's lease.
pub struct GuidesJob(pub GuideDeps);

#[async_trait]
impl Handler for GuidesJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let journal = self.0.journal.fenced(Arc::new(cx.lease.clone()));
        match pass(&self.0, &journal).await {
            Ok(line) => Ok(Done {
                detail: line,
                value: None,
                again: Some(daily()),
            }),
            Err(failure) => {
                tracing::warn!(error = %failure.error, "the guide catalog could not be brought up to date");
                Err(Failed {
                    error: failure.error,
                    class: None,
                    again: Some(failure.again.unwrap_or(source::RETRY)),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_one_bounded_line_whatever_it_quotes() {
        assert_eq!(
            line("TRaSH Guides at 7316a2b: 902 items"),
            "TRaSH Guides at 7316a2b: 902 items"
        );
        let long = line(&format!(
            "not read: a\nb\u{0}c\u{202e}{}",
            "k".repeat(300_000)
        ));
        assert_eq!(long.len(), LINE_MAX);
        assert!(long.starts_with("not read: a b c k"));
        assert!(!long.chars().any(is_control));
        // A cut falls between two characters.
        assert_eq!(line(&"\u{e9}".repeat(1_000)).chars().count(), LINE_MAX / 2);
    }

    #[test]
    fn the_daily_run_comes_within_a_quarter_of_an_hour_of_a_day() {
        for _ in 0..50 {
            let wait = daily();
            assert!(
                wait >= super::super::EVERY - Duration::from_secs(900)
                    && wait < super::super::EVERY + Duration::from_secs(900),
                "{wait:?}"
            );
        }
    }
}
