//! What the API asks about the recordings of home video and other video libraries, the owner's
//! annotations, and the scan that keeps the recordings in step with each library's folders.

use super::model::{
    Chapter, InboxQuery, TagCount, Tape, TapeAnnotation, TapePage, TapePatch, TapeQuery,
    TapeReading, TapeTotals, YearCount,
};
use super::scan::{self, Reading, ScannedTape};
use super::store::{self, TapeRow};
use crate::catalog::folders::{self, FolderLibrary, ScanRefusal};
use crate::core::error::{AppError, AppResult};
use crate::core::journal::{Journal, event};
use crate::core::model::{Page, Paging, ScanReport};
use crate::core::observe;
use crate::core::runtime::{Cx, Done, Failed, Handler};
use crate::core::units;
use async_trait::async_trait;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

pub const FOLDER: &str = "home_movies";

/// The kinds of library whose recordings this module reads: home videos and other videos.
pub const KINDS: [&str; 2] = ["homevideo", "video"];

const MAX_TITLE: usize = 200;
const MAX_TAGS: usize = 100;
const MAX_TAG: usize = 100;
const MAX_CHAPTERS: usize = 200;
const MAX_NOTES: usize = 10_000;

/// The mounts home video and other video libraries take their folders from, and the lock that
/// keeps two scans of those libraries from running at once.
#[derive(Debug, Default)]
pub struct HomeMovies {
    lock: tokio::sync::Mutex<()>,
    home: String,
    videos: String,
}

impl HomeMovies {
    /// `home`: the mount of home video libraries (`SINGULARR_HOME_MOVIES_ROOT`); `videos`: that of
    /// other video libraries (`SINGULARR_VIDEOS_ROOT`). Each scan checks a library's folders
    /// against the mount of its type.
    pub fn new(home: &str, videos: &str) -> Self {
        Self {
            lock: tokio::sync::Mutex::default(),
            home: home.to_string(),
            videos: videos.to_string(),
        }
    }

    fn mount(&self, kind: &str) -> &str {
        if kind == "video" {
            &self.videos
        } else {
            &self.home
        }
    }
}

/// A stored tape as the owner sees it: the annotation where there is one, else the reading.
pub fn tape(row: TapeRow) -> Tape {
    let annotation: TapeAnnotation =
        serde_json::from_value(row.annotation.clone()).unwrap_or_default();
    let reading = row.reading();
    let read = TapeReading {
        title: reading.title,
        year_from: reading.year_from,
        year_to: reading.year_to,
        uncertain: reading.uncertain,
        chapters: reading
            .chapters
            .into_iter()
            .map(|label| Chapter {
                label,
                start_seconds: None,
            })
            .collect(),
    };
    // Years the owner set replace the reading's both, and are taken as certain unless the
    // owner says otherwise.
    let dated = annotation.year_from.is_some() || annotation.year_to.is_some();
    let (year_from, year_to) = if dated {
        (
            annotation.year_from.or(annotation.year_to),
            annotation.year_to.or(annotation.year_from),
        )
    } else {
        (read.year_from, read.year_to)
    };
    let uncertain = annotation
        .uncertain
        .unwrap_or(if dated { false } else { read.uncertain });
    let file_name = row.path.rsplit('/').next().unwrap_or(&row.path).to_string();
    Tape {
        id: row.id,
        library: row.library_id,
        file_name,
        path: row.path,
        size_bytes: row.size_bytes,
        modified_at: row.modified_at,
        title: annotation
            .title
            .clone()
            .unwrap_or_else(|| read.title.clone()),
        year_from,
        year_to,
        uncertain,
        chapters: annotation
            .chapters
            .clone()
            .unwrap_or_else(|| read.chapters.clone()),
        people: annotation.people.clone().unwrap_or_default(),
        places: annotation.places.clone().unwrap_or_default(),
        private: annotation.private.unwrap_or(false),
        notes: annotation.notes.clone(),
        annotated: row.annotated_at.is_some(),
        annotated_at: row.annotated_at,
        read,
        annotation,
        still_url: None,
        missing: row.missing_since.is_some(),
        missing_since: row.missing_since,
        first_seen_at: row.first_seen_at,
        updated_at: row.updated_at,
    }
}

fn has(list: &[String], wanted: &str) -> bool {
    list.iter().any(|v| v.eq_ignore_ascii_case(wanted.trim()))
}

fn matches(t: &Tape, q: &TapeQuery, words: &[String]) -> bool {
    if t.missing != q.missing.unwrap_or(false) {
        return false;
    }
    if let Some(year) = q.year {
        let (Some(from), Some(to)) = (t.year_from, t.year_to) else {
            return false;
        };
        if year < from || year > to {
            return false;
        }
    }
    if let Some(p) = q.person.as_deref().filter(|p| !p.trim().is_empty())
        && !has(&t.people, p)
    {
        return false;
    }
    if let Some(p) = q.place.as_deref().filter(|p| !p.trim().is_empty())
        && !has(&t.places, p)
    {
        return false;
    }
    if q.uncertain.is_some_and(|u| u != t.uncertain)
        || q.private.is_some_and(|p| p != t.private)
        || q.inbox.is_some_and(|i| i == t.annotated)
    {
        return false;
    }
    if !words.is_empty() {
        let mut text = vec![t.title.to_lowercase(), t.path.to_lowercase()];
        text.extend(t.chapters.iter().map(|c| c.label.to_lowercase()));
        text.extend(t.people.iter().map(|p| p.to_lowercase()));
        text.extend(t.places.iter().map(|p| p.to_lowercase()));
        if let Some(notes) = &t.notes {
            text.push(notes.to_lowercase());
        }
        let all = text.join("\n");
        if !words.iter().all(|w| all.contains(w.as_str())) {
            return false;
        }
    }
    true
}

fn tag_counts<'a>(lists: impl Iterator<Item = &'a Vec<String>>) -> Vec<TagCount> {
    // Counted case-insensitively, shown as first written.
    let mut counts: BTreeMap<String, (String, i64)> = BTreeMap::new();
    for list in lists {
        let mut seen = HashSet::new();
        for name in list {
            let key = name.to_lowercase();
            if seen.insert(key.clone()) {
                counts.entry(key).or_insert_with(|| (name.clone(), 0)).1 += 1;
            }
        }
    }
    counts
        .into_values()
        .map(|(name, tapes)| TagCount { name, tapes })
        .collect()
}

/// Order: by the first year (undated last), then by file.
fn order(tapes: &mut [Tape]) {
    tapes.sort_by_key(|t| (t.year_from.is_none(), t.year_from, t.path.clone()));
}

/// The recordings of the home video libraries, filtered and paged, with the years, people and
/// places of all of them for the filter lists, and the totals.
pub async fn list(pool: &PgPool, q: &TapeQuery) -> AppResult<TapePage> {
    let mut tapes: Vec<Tape> = store::all(pool, &["homevideo"])
        .await?
        .into_iter()
        .map(tape)
        .collect();
    order(&mut tapes);
    let present: Vec<&Tape> = tapes.iter().filter(|t| !t.missing).collect();
    let mut years: BTreeMap<i32, i64> = BTreeMap::new();
    for t in &present {
        if let Some(y) = t.year_from {
            *years.entry(y).or_default() += 1;
        }
    }
    let totals = TapeTotals {
        tapes: present.len() as i64,
        size_bytes: present.iter().map(|t| t.size_bytes).sum(),
        first_year: present.iter().filter_map(|t| t.year_from).min(),
        last_year: present.iter().filter_map(|t| t.year_to).max(),
        inbox: present.iter().filter(|t| !t.annotated).count() as i64,
        uncertain: present.iter().filter(|t| t.uncertain).count() as i64,
        private: present.iter().filter(|t| t.private).count() as i64,
        missing: tapes.iter().filter(|t| t.missing).count() as i64,
    };
    let people = tag_counts(present.iter().map(|t| &t.people));
    let places = tag_counts(present.iter().map(|t| &t.places));
    let words: Vec<String> =
        q.q.as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
    let matching: Vec<Tape> = tapes
        .into_iter()
        .filter(|t| matches(t, q, &words))
        .collect();
    let paging = Paging::new(q.page, q.per_page);
    let total = matching.len() as i64;
    let items = matching
        .into_iter()
        .skip(paging.offset() as usize)
        .take(paging.limit() as usize)
        .collect();
    Ok(TapePage {
        items,
        page: paging.page,
        per_page: paging.per_page,
        total,
        years: years
            .into_iter()
            .map(|(year, tapes)| YearCount { year, tapes })
            .collect(),
        people,
        places,
        totals,
    })
}

/// Recordings of the home video libraries that are there and were never annotated, newest
/// first.
pub async fn inbox(pool: &PgPool, q: &InboxQuery) -> AppResult<Page<Tape>> {
    let mut tapes: Vec<Tape> = store::all(pool, &["homevideo"])
        .await?
        .into_iter()
        .map(tape)
        .filter(|t| !t.missing && !t.annotated)
        .collect();
    tapes.sort_by(|a, b| {
        b.first_seen_at
            .cmp(&a.first_seen_at)
            .then(a.path.cmp(&b.path))
    });
    let paging = Paging::new(q.page, q.per_page);
    let total = tapes.len() as i64;
    let items = tapes
        .into_iter()
        .skip(paging.offset() as usize)
        .take(paging.limit() as usize)
        .collect();
    Ok(Page::new(items, paging, total))
}

/// Every recording of the active libraries of these kinds, there or missing.
pub async fn of_kinds(pool: &PgPool, kinds: &[&str]) -> AppResult<Vec<Tape>> {
    Ok(store::all(pool, kinds)
        .await?
        .into_iter()
        .map(tape)
        .collect())
}

/// Every recording of one library, there or missing.
pub async fn of_library(pool: &PgPool, library_id: &str) -> AppResult<Vec<Tape>> {
    Ok(store::of_library(pool, library_id)
        .await?
        .into_iter()
        .map(tape)
        .collect())
}

pub async fn get(pool: &PgPool, id: i64) -> AppResult<Tape> {
    store::get(pool, id)
        .await?
        .map(tape)
        .ok_or_else(|| AppError::not_found(format!("There is no recording {id}.")))
}

pub async fn inbox_count(pool: &PgPool) -> AppResult<i64> {
    Ok(store::inbox_count(pool).await?)
}

fn text_field(name: &str, value: &str, max: usize) -> AppResult<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::bad_request(format!(
            "`{name}` is empty; null restores the file name's value"
        )));
    }
    if value.chars().count() > max {
        return Err(AppError::bad_request(format!(
            "`{name}` is longer than {max} characters"
        )));
    }
    Ok(value.to_string())
}

fn year_field(name: &str, year: i32) -> AppResult<i32> {
    if (1900..=2100).contains(&year) {
        Ok(year)
    } else {
        Err(AppError::bad_request(format!(
            "`{name}` is a year from 1900 to 2100, not {year}"
        )))
    }
}

fn tags(name: &str, values: &[String]) -> AppResult<Vec<String>> {
    if values.len() > MAX_TAGS {
        return Err(AppError::bad_request(format!(
            "`{name}` holds at most {MAX_TAGS} names"
        )));
    }
    let mut out: Vec<String> = Vec::new();
    for v in values {
        let v = text_field(name, v, MAX_TAG)?;
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&v)) {
            out.push(v);
        }
    }
    Ok(out)
}

fn chapters(values: &[Chapter]) -> AppResult<Vec<Chapter>> {
    if values.len() > MAX_CHAPTERS {
        return Err(AppError::bad_request(format!(
            "`chapters` holds at most {MAX_CHAPTERS} chapters"
        )));
    }
    values
        .iter()
        .map(|c| {
            if c.start_seconds.is_some_and(|s| !(0..=172_800).contains(&s)) {
                return Err(AppError::bad_request(
                    "a chapter's `start_seconds` is from 0 to 172800 (48 hours)",
                ));
            }
            Ok(Chapter {
                label: text_field("chapters.label", &c.label, MAX_TITLE)?,
                start_seconds: c.start_seconds,
            })
        })
        .collect()
}

/// The annotation after a patch, and the names of the fields the patch touched.
pub fn apply_patch(
    current: &TapeAnnotation,
    patch: &TapePatch,
) -> AppResult<(TapeAnnotation, Vec<&'static str>)> {
    let mut a = current.clone();
    let mut fields = Vec::new();
    if let Some(v) = &patch.title {
        a.title = v
            .as_deref()
            .map(|t| text_field("title", t, MAX_TITLE))
            .transpose()?;
        fields.push("title");
    }
    if let Some(v) = patch.year_from {
        a.year_from = v.map(|y| year_field("year_from", y)).transpose()?;
        fields.push("year_from");
    }
    if let Some(v) = patch.year_to {
        a.year_to = v.map(|y| year_field("year_to", y)).transpose()?;
        fields.push("year_to");
    }
    if let (Some(from), Some(to)) = (a.year_from, a.year_to)
        && to < from
    {
        return Err(AppError::bad_request(format!(
            "`year_to` ({to}) is before `year_from` ({from})"
        )));
    }
    if let Some(v) = patch.uncertain {
        a.uncertain = v;
        fields.push("uncertain");
    }
    if let Some(v) = &patch.chapters {
        a.chapters = v.as_deref().map(chapters).transpose()?;
        fields.push("chapters");
    }
    if let Some(v) = &patch.people {
        a.people = v.as_deref().map(|p| tags("people", p)).transpose()?;
        fields.push("people");
    }
    if let Some(v) = &patch.places {
        a.places = v.as_deref().map(|p| tags("places", p)).transpose()?;
        fields.push("places");
    }
    if let Some(v) = patch.private {
        a.private = v;
        fields.push("private");
    }
    if let Some(v) = &patch.notes {
        a.notes = match v.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(n) if n.chars().count() > MAX_NOTES => {
                return Err(AppError::bad_request(format!(
                    "`notes` is longer than {MAX_NOTES} characters"
                )));
            }
            Some(n) => Some(n.to_string()),
        };
        fields.push("notes");
    }
    Ok((a, fields))
}

/// Annotate a tape. Any patch, an empty one too, takes the tape out of the inbox. The journal
/// records which fields changed, not their values.
pub async fn patch(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    id: i64,
    patch: &TapePatch,
) -> AppResult<Tape> {
    let mut tx = journal.begin(pool).await?;
    let row = store::get_in(tx.conn(), id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no recording {id}.")))?;
    let current: TapeAnnotation =
        serde_json::from_value(row.annotation.clone()).unwrap_or_default();
    let (annotation, fields) = apply_patch(&current, patch)?;
    let value = serde_json::to_value(&annotation).map_err(|e| AppError::Internal(e.to_string()))?;
    store::annotate(tx.conn(), id, &value).await?;
    tx.append_one(event(
        "tape_annotated",
        "tape",
        id,
        actor,
        json!({ "path": row.path, "fields": fields, "first": row.annotated_at.is_none() }),
    ))
    .await?;
    tx.commit().await?;
    get(pool, id).await
}

fn implausible(known: usize, found: usize) -> bool {
    (found == 0 && known > 0) || (known >= 20 && found * 2 < known)
}

#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("{root} holds {found} recordings where {known} are known. The scan was not applied.")]
    Implausible {
        root: String,
        known: usize,
        found: usize,
        /// The recordings there that the scan would mark missing.
        gone: usize,
    },
}

impl ApplyError {
    /// The short listing refused, for the library's scan state.
    pub fn refusal(&self) -> Option<ScanRefusal> {
        match self {
            ApplyError::Implausible {
                root,
                known,
                found,
                gone,
            } => Some(ScanRefusal {
                folder: root.clone(),
                known: i64::try_from(*known).unwrap_or(i64::MAX),
                found: i64::try_from(*found).unwrap_or(i64::MAX),
                gone: i64::try_from(*gone).unwrap_or(i64::MAX),
            }),
            ApplyError::Db(_) => None,
        }
    }
}

/// Write what a scan of one library found in its folders (each file with the folder it is in).
/// A new file is a new tape (`tape_added`), unless exactly one tape of the library that is gone
/// has the same size and no other new file does: then the tape was moved or renamed
/// (`tape_moved`) and keeps its annotation, across the library's folders too. A file that is
/// gone marks its tape missing (`tape_missing`); a missing tape whose file is back is there
/// again (`tape_added`). The tapes of a folder the library no longer has are missing, with their
/// notes. A library whose folder holds the file of a recording of an archived home video or
/// other video library takes that recording with its notes. `apply`: the folder whose short
/// listing the owner applies in this run, and the recordings the owner confirmed missing there; a
/// folder that would lose more is refused again.
pub async fn apply(
    pool: &PgPool,
    journal: &Journal,
    library: &FolderLibrary,
    walked: &[(String, Vec<ScannedTape>)],
    actor: &str,
    apply: Option<(&str, usize)>,
) -> Result<ScanReport, ApplyError> {
    let mut tx = journal.begin(pool).await?;
    let stored = store::of_library_in(tx.conn(), &library.id, &library.folders).await?;
    for (root, found) in walked {
        let present = stored
            .iter()
            .filter(|t| t.root == *root && t.missing_since.is_none())
            .count();
        if implausible(present, found.len()) {
            let here: HashSet<&str> = found.iter().map(|t| t.path.as_str()).collect();
            let gone = stored
                .iter()
                .filter(|t| {
                    t.root == *root && t.missing_since.is_none() && !here.contains(t.path.as_str())
                })
                .count();
            if apply.is_some_and(|(folder, confirmed)| folder == root.as_str() && gone <= confirmed)
            {
                continue;
            }
            return Err(ApplyError::Implausible {
                root: root.clone(),
                known: present,
                found: found.len(),
                gone,
            });
        }
    }
    let found: Vec<(&str, &ScannedTape)> = walked
        .iter()
        .flat_map(|(root, tapes)| tapes.iter().map(move |t| (root.as_str(), t)))
        .collect();
    let by_key: HashMap<(&str, &str), &TapeRow> = stored
        .iter()
        .map(|t| ((t.root.as_str(), t.path.as_str()), t))
        .collect();
    let found_keys: HashSet<(&str, &str)> =
        found.iter().map(|(r, t)| (*r, t.path.as_str())).collect();
    let mut gone: Vec<&TapeRow> = stored
        .iter()
        .filter(|t| !found_keys.contains(&(t.root.as_str(), t.path.as_str())))
        .collect();
    let new_sizes: Vec<i64> = found
        .iter()
        .filter(|(r, t)| !by_key.contains_key(&(*r, t.path.as_str())))
        .map(|(_, t)| t.size_bytes)
        .collect();
    let mut report = ScanReport {
        folder: FOLDER.to_string(),
        found: found.len() as i64,
        ..ScanReport::default()
    };
    let mut events = Vec::new();
    for (root, t) in &found {
        let reading: Reading = scan::read_name(&t.path);
        match by_key.get(&(*root, t.path.as_str())) {
            Some(row) if row.missing_since.is_some() => {
                store::refresh(tx.conn(), row.id, root, t, &reading).await?;
                report.added += 1;
                events.push(event(
                    "tape_added",
                    "tape",
                    row.id,
                    actor,
                    json!({ "path": t.path, "size_bytes": t.size_bytes, "returned": true }),
                ));
            }
            Some(row) => {
                if row.size_bytes != t.size_bytes
                    || row.modified_at != t.modified_at
                    || row.reading() != reading
                {
                    store::refresh(tx.conn(), row.id, root, t, &reading).await?;
                    report.changed += 1;
                }
            }
            None => {
                let same_size_new = new_sizes.iter().filter(|s| **s == t.size_bytes).count();
                let candidates: Vec<usize> = gone
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.size_bytes == t.size_bytes)
                    .map(|(i, _)| i)
                    .collect();
                if t.size_bytes > 0 && same_size_new == 1 && candidates.len() == 1 {
                    let old = gone.remove(candidates[0]);
                    store::refresh(tx.conn(), old.id, root, t, &reading).await?;
                    report.changed += 1;
                    events.push(event(
                        "tape_moved",
                        "tape",
                        old.id,
                        actor,
                        json!({ "from": old.path, "to": t.path, "size_bytes": t.size_bytes }),
                    ));
                } else {
                    let id = store::insert(tx.conn(), &library.id, root, t, &reading).await?;
                    report.added += 1;
                    events.push(event(
                        "tape_added",
                        "tape",
                        id,
                        actor,
                        json!({ "path": t.path, "size_bytes": t.size_bytes, "returned": false }),
                    ));
                }
            }
        }
    }
    for g in gone.iter().filter(|g| g.missing_since.is_none()) {
        store::mark_missing(tx.conn(), g.id).await?;
        report.removed += 1;
        events.push(event(
            "tape_missing",
            "tape",
            g.id,
            actor,
            json!({ "path": g.path, "size_bytes": g.size_bytes }),
        ));
    }
    report.events = events.len() as i64;
    tx.append(events).await?;
    tx.commit().await?;
    Ok(report)
}

/// What a walk of a library's folders found: each folder with its video files, and how many
/// entries below them could not be read.
type Walked = (Vec<(String, Vec<ScannedTape>)>, usize);

/// Read every folder of a library, each as it stands under the mount (outside it, or a link,
/// it cannot be read). Fails when one of them cannot be read: the library's scan then changes
/// nothing. Each folder's files are kept under the folder as the library holds it.
fn walk(mount: &str, list: &[String]) -> Result<Walked, String> {
    let mut out = Vec::with_capacity(list.len());
    let mut skipped = 0;
    for f in list {
        let path = folders::resolve(mount, f)?;
        let (tapes, s) = scan::scan(&path)?;
        skipped += s;
        out.push((f.clone(), tapes));
    }
    Ok((out, skipped))
}

/// Scan one library's folders under `mount` now and apply what they hold; its scan is recorded,
/// with the short listing it refused. A library whose folders overlap another folder the scan
/// reads fails and changes nothing. `apply_folder`: the folder whose short listing the owner
/// applies in this run, with the recordings confirmed missing.
pub async fn scan_library(
    pool: &PgPool,
    journal: &Journal,
    library: &FolderLibrary,
    mount: &str,
    actor: &str,
    apply_folder: Option<(&str, usize)>,
) -> AppResult<ScanReport> {
    let started = Instant::now();
    let list = library.folders.clone();
    let mount = mount.to_string();
    let walked = match &library.overlap {
        Some(why) => Err(why.clone()),
        None => tokio::task::spawn_blocking(move || walk(&mount, &list))
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?,
    };
    let mut refused = None;
    let outcome = match walked {
        Ok((walked, skipped)) => {
            match apply(pool, journal, library, &walked, actor, apply_folder).await {
                Ok(r) => Ok((
                    r,
                    walked.iter().map(|(_, t)| t.len()).sum::<usize>(),
                    skipped,
                )),
                Err(ApplyError::Db(e)) => Err(AppError::Db(e)),
                Err(other) => {
                    refused = other.refusal();
                    Err(AppError::Upstream(other.to_string()))
                }
            }
        }
        Err(e) => Err(AppError::Upstream(e)),
    };
    let took = started.elapsed();
    let took_ms = i64::try_from(took.as_millis()).unwrap_or(i64::MAX);
    observe::sync_pass(FOLDER, "scan", took, outcome.is_ok());
    match outcome {
        Ok((mut report, tapes, skipped)) => {
            report.took_ms = took_ms;
            let counts = json!({ "tapes": tapes, "skipped": skipped });
            folders::record_scan(pool, library, true, took_ms, None, &counts, None).await?;
            Ok(report)
        }
        // A scan whose lease was lost commits nothing: its scan state stays the last run's.
        Err(AppError::Db(e)) if crate::core::runtime::lost(&e) => Err(AppError::Db(e)),
        Err(e) => {
            let message = e.to_string();
            if let Err(db) = folders::record_scan(
                pool,
                library,
                false,
                took_ms,
                Some(&message),
                &json!({}),
                refused.as_ref(),
            )
            .await
            {
                tracing::warn!(error = %db, "the recordings scan state could not be recorded");
            }
            Err(e)
        }
    }
}

/// Scan every home video and other video library now. One scan at a time. A library whose
/// folders cannot be read keeps its recordings and its failure; the others are scanned, and the
/// first failure is the answer.
pub async fn scan(
    pool: &PgPool,
    journal: &Journal,
    lib: &HomeMovies,
    actor: &str,
) -> AppResult<ScanReport> {
    scan_with(pool, journal, lib, actor, None).await
}

/// [`scan`], with one library's refused short listing applied in this run, as far as the
/// recordings the owner confirmed missing. Nothing of it is kept after the run.
pub async fn scan_with(
    pool: &PgPool,
    journal: &Journal,
    lib: &HomeMovies,
    actor: &str,
    apply: Option<folders::Applied<'_>>,
) -> AppResult<ScanReport> {
    let _one_at_a_time = lib.lock.lock().await;
    let mut total = ScanReport {
        folder: FOLDER.to_string(),
        ..ScanReport::default()
    };
    let mut failed = None;
    for library in folders::active(pool, &KINDS).await? {
        let applied = apply
            .filter(|a| a.library == library.id)
            .map(|a| (a.folder, a.gone));
        let mount = lib.mount(&library.kind).to_string();
        match scan_library(pool, journal, &library, &mount, actor, applied).await {
            Ok(r) => {
                total.found += r.found;
                total.added += r.added;
                total.removed += r.removed;
                total.changed += r.changed;
                total.events += r.events;
                total.took_ms += r.took_ms;
            }
            Err(AppError::Db(e)) if crate::core::runtime::lost(&e) => return Err(AppError::Db(e)),
            Err(e) => {
                tracing::warn!(library = %library.id, error = %e, "a recordings library could not be scanned");
                failed.get_or_insert(e);
            }
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(total),
    }
}

/// The key of the scan of the home video and other video libraries in the job runtime.
pub const JOB: &str = "folder:home-movies";

/// The recordings' job: the scan of every home video and other video library, its writes through a journal fenced by the run's
/// lease. The events name the payload's actor when a person asked for the run. They name
/// `scan:home_movies` otherwise. The run's value is the scan's report.
pub struct ScanJob {
    pub pool: PgPool,
    pub journal: Journal,
    pub lib: Arc<HomeMovies>,
}

#[async_trait]
impl Handler for ScanJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let actor = cx
            .job
            .payload
            .get("actor")
            .and_then(Value::as_str)
            .unwrap_or("scan:home_movies")
            .to_string();
        let journal = self.journal.fenced(Arc::new(cx.lease));
        match scan(&self.pool, &journal, &self.lib, &actor).await {
            Ok(r) => {
                if r.added + r.removed + r.changed > 0 {
                    tracing::info!(
                        added = r.added,
                        missing = r.removed,
                        changed = r.changed,
                        tapes = r.found,
                        "home movies updated"
                    );
                }
                Ok(Done {
                    detail: format!(
                        "{}, {} added, {} missing, {} changed",
                        units::counted(r.found, "recording", "recordings"),
                        units::count(r.added),
                        units::count(r.removed),
                        units::count(r.changed)
                    ),
                    value: serde_json::to_value(&r).ok(),
                    again: None,
                })
            }
            Err(e) => {
                tracing::warn!(error = %e, "home movies scan failed");
                Err(Failed {
                    error: e.to_string(),
                    class: Some(e.code().to_string()),
                    again: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_sets_clears_and_checks() {
        let current = TapeAnnotation {
            title: Some("Old".into()),
            notes: Some("keep".into()),
            ..TapeAnnotation::default()
        };
        let patch: TapePatch = serde_json::from_value(json!({
            "title": null,
            "year_from": 1986,
            "year_to": 1987,
            "people": ["Devon", "devon", " Opa "],
            "chapters": [{"label": " Easter 1987 ", "start_seconds": 90}]
        }))
        .unwrap();
        let (a, fields) = apply_patch(&current, &patch).unwrap();
        assert_eq!(a.title, None, "null goes back to the reading");
        assert_eq!(a.notes.as_deref(), Some("keep"), "absent keeps the value");
        assert_eq!(a.people, Some(vec!["Devon".to_string(), "Opa".to_string()]));
        assert_eq!(a.chapters.as_ref().unwrap()[0].label, "Easter 1987");
        assert_eq!(
            fields,
            vec!["title", "year_from", "year_to", "chapters", "people"]
        );

        for bad in [
            json!({"year_from": 1990, "year_to": 1980}),
            json!({"year_from": 1850}),
            json!({"title": "  "}),
            json!({"chapters": [{"label": "x", "start_seconds": -1}]}),
        ] {
            let p: TapePatch = serde_json::from_value(bad.clone()).unwrap();
            assert!(apply_patch(&current, &p).is_err(), "{bad} must be refused");
        }
        let (a, fields) = apply_patch(&current, &TapePatch::default()).unwrap();
        assert_eq!((a, fields.len()), (current, 0));
    }
}
