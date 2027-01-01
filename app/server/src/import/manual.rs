//! The owner's own import (#654): one started for a finished download no grab names, and the
//! owner's match of an import's files, for an import whose files could not be told or that the
//! quality profile refused.
//!
//! An import the owner starts is read like any other, then waits: what the names say is a
//! suggestion, and nothing of it is placed before the owner said what each file is. A match is
//! shown first, with each file's new name and the decision on it, by the same steps every import
//! takes; the same match sent back with that answer is written, and the pass goes on from there:
//! it decides, names and places each file again by itself. Whatever changed since the preview (a
//! file, the library, the policy, the import) writes nothing.

use super::matching::{NEEDS_MATCH, NOT_REQUESTED};
use super::model::{self, HAND};
use super::upgrade::CHANGED;
use super::{
    FileRow, ImportDeps, ImportRow, JOB, NOT_NATIVE, Next, Title, Verified, commit, decide,
    decide_step, ev, hold, listed_here, mapped, name_step, nameable, store, title_of, verify,
};
use crate::catalog::configuration::Mode;
use crate::catalog::defined::{self, DefinedLibrary, ImportMode};
use crate::catalog::model::TitleKind;
use crate::catalog::own;
use crate::core::error::{AppError, AppResult};
use crate::core::{runtime, units};
use crate::metadata::MetadataProvider;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use singularr_core::edition::EditionList;
use utoipa::ToSchema;

const OPEN: &str = "Another import of this download is open.";
const GONE: &str = "The download client no longer lists this download.";
const UNFINISHED: &str = "The download is not finished.";
const NO_MATCH: &str = "This import takes no match now.";
const NOT_READY: &str = "Only files that can be placed are imported. Leave the others out, or import a replacement by itself.";

/// A finished download to import, and what it is.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportAsk {
    /// The download client, by integration id, and the download's id there.
    pub client: String,
    pub download_id: String,
    /// A library Singularr manages.
    pub library: String,
    pub tmdb_id: i64,
    /// A show's season; none for a movie.
    pub season: Option<i32>,
    /// How the files get into the library. Omit it for the library's own way.
    pub method: Option<ImportMode>,
}

/// What one file of the download is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchFile {
    pub ordinal: i32,
    /// A show's episodes, one after another, of the import's season.
    #[serde(default)]
    pub episodes: Vec<i32>,
    /// A movie's edition, by its key. Omit it for the standard one.
    pub edition: Option<String>,
    /// Import it though the quality profile refuses it. Only where the library holds no file in
    /// its place.
    #[serde(default)]
    pub accept: bool,
}

/// The files to import; those left out are not imported.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchAsk {
    /// The import's revision, as read.
    pub revision: i64,
    pub files: Vec<MatchFile>,
    /// Omit to preview. Return exactly that preview to import the files.
    pub confirm: Option<MatchReview>,
}

/// One file as it would be imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchedFile {
    pub ordinal: i32,
    pub name: String,
    /// The file's version: another one is another file.
    pub version: String,
    pub episodes: Vec<i32>,
    /// The edition, by its key.
    pub edition: Option<String>,
    /// `place`; `replace`: a better file than the library's, confirmed on its own; `not_needed`:
    /// not better than the library's; `refused`; `waits`.
    pub outcome: String,
    /// The decision in words: `No file held`, `Not an upgrade`.
    pub decision: Option<String>,
    /// Why it is not placed.
    pub reason: Option<String>,
    /// The quality profile refuses it, and it can be imported all the same (`accept`).
    pub acceptable: bool,
    /// The name it gets, and where it goes, in full.
    pub target: Option<String>,
    pub destination: Option<String>,
}

/// What a match would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchReview {
    pub import: i64,
    pub revision: i64,
    pub library: String,
    pub library_revision: i64,
    pub profile: String,
    pub policy: String,
    pub title: String,
    pub tmdb_id: i64,
    pub season: Option<i32>,
    pub files: Vec<MatchedFile>,
    /// Every file can be placed, or it is one replacement: the match can be confirmed.
    pub ready: bool,
    /// Written: the import goes on by itself.
    pub queued: bool,
}

/// An episode of the import's season.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeChoice {
    pub number: i32,
    pub title: Option<String>,
}

/// An edition of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EditionChoice {
    pub key: String,
    pub label: String,
}

/// A video of the download the owner can match, with what its name says it is.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileChoice {
    pub ordinal: i32,
    pub name: String,
    pub size: Option<i64>,
    /// Its running time.
    pub seconds: Option<f64>,
    /// Its name says what it is.
    pub suggested: bool,
    pub episodes: Vec<i32>,
    /// The edition, by its key.
    pub edition: Option<String>,
    /// Why it was not told by itself, or refused.
    pub reason: Option<String>,
}

/// What an import's files can be matched to.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchChoices {
    pub import: i64,
    pub revision: i64,
    /// `movie` or `show`.
    pub kind: String,
    pub title: String,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Vec<EpisodeChoice>,
    pub editions: Vec<EditionChoice>,
    pub files: Vec<FileChoice>,
}

fn changed() -> AppError {
    AppError::bad_request(CHANGED)
}

pub(super) fn owner(actor: &str) -> AppResult<()> {
    if crate::core::auth::acts_as_owner(actor) {
        return Ok(());
    }
    Err(AppError::Forbidden(
        "Only the owner can import by hand.".into(),
    ))
}

/// Whether the owner can say what an import's files are: it needs a match, it closed refused, or
/// its running time says that it is another edition, and a video of it was read.
pub fn matchable(row: &ImportRow, files: &[FileRow]) -> bool {
    (matches!(row.state.as_str(), "unmatched" | "refused")
        || (row.state == "decided" && row.wait_class.as_deref() == Some("other_length")))
        && files.iter().any(FileRow::readable)
}

#[derive(sqlx::FromRow)]
struct Finished {
    name: String,
    protocol: String,
    content_path: Option<String>,
    size_bytes: i64,
    save_path: Option<String>,
    added_at: Option<DateTime<Utc>>,
    finished: bool,
}

/// What the files of an import by hand are.
pub(super) struct Target {
    library: DefinedLibrary,
    kind: TitleKind,
    tmdb_id: i64,
    title_id: Option<i64>,
    title: String,
    year: Option<i32>,
    season: Option<i32>,
    episodes: Vec<i32>,
    profile: String,
}

/// A title as the owner names it, and its season, in a library that takes imports.
pub(super) async fn target(
    deps: &ImportDeps,
    library: &str,
    tmdb_id: i64,
    season: Option<i32>,
) -> AppResult<Target> {
    let mut conn = deps.pool.acquire().await?;
    let library = defined::read(&mut conn, library)
        .await?
        .filter(|l| !l.archived)
        .ok_or_else(|| AppError::not_found("Library not found."))?;
    if library.definition.choices.mode != Mode::Native {
        return Err(AppError::bad_request(NOT_NATIVE));
    }
    let (kind, season) = match (library.definition.kind.as_str(), season) {
        ("movie", None) => (TitleKind::Movie, None),
        ("show", Some(n)) if n >= 0 => (TitleKind::Show, Some(n)),
        ("show", _) => return Err(AppError::bad_request("Choose a season.")),
        ("movie", _) => return Err(AppError::bad_request("A movie has no season.")),
        _ => return Err(AppError::bad_request("Choose a movie or show library.")),
    };
    let library = own::seen_by(&mut conn, library, kind.as_str(), tmdb_id).await?;
    let policy = deps.policy.current();
    let profile = library
        .definition
        .choices
        .profile
        .clone()
        .filter(|p| policy.policy.lane(p).is_some())
        .ok_or_else(|| AppError::bad_request("The library has no quality profile."))?;
    if !deps.metadata.tmdb.info().configured {
        return Err(AppError::bad_request("Importing by hand needs TMDB."));
    }
    let ids = crate::catalog::store::titles_by_tmdb(&mut conn, kind.as_str(), tmdb_id).await?;
    drop(conn);
    let records = deps.metadata.records(&deps.pool);
    let record = records.title(kind, tmdb_id).await?;
    let episodes = match season {
        Some(n) => {
            let mut listed: Vec<i32> = records
                .season(tmdb_id, n)
                .await?
                .episodes
                .iter()
                .map(|e| e.number)
                .collect();
            listed.sort_unstable();
            listed.dedup();
            if listed.is_empty() {
                return Err(AppError::bad_request(
                    "TMDB lists no episodes of this season.",
                ));
            }
            listed
        }
        None => Vec::new(),
    };
    Ok(Target {
        library,
        kind,
        tmdb_id,
        title_id: ids.first().copied().filter(|_| ids.len() == 1),
        title: record.title,
        year: record.year,
        season,
        episodes,
        profile,
    })
}

impl Target {
    /// An import for it, before it is known of which files.
    pub(super) fn row(self) -> ImportRow {
        let now = Utc::now();
        ImportRow {
            id: 0,
            grab_act_id: None,
            client: String::new(),
            download_id: String::new(),
            library_id: self.library.id,
            library_revision: self.library.revision,
            kind: self.kind.as_str().to_string(),
            tmdb_id: self.tmdb_id,
            title_id: self.title_id,
            title: self.title,
            year: self.year,
            season: self.season,
            episodes: self.episodes,
            edition: None,
            profile: self.profile,
            request_id: None,
            intent_id: None,
            release: String::new(),
            protocol: String::new(),
            content_path: None,
            size_bytes: None,
            save_path: None,
            state: "found".to_string(),
            wait_class: None,
            wait_reason: None,
            waiting_since: None,
            revision: 1,
            created_at: now,
            updated_at: now,
            closed_at: None,
            closed_why: None,
            replace_problem: None,
            matched_by: None,
            method: None,
            picked: None,
            by_names: None,
            origin: None,
        }
    }
}

/// Start an import of a finished download no grab names. It is examined by the pass, then waits
/// for the owner's match.
pub async fn start(deps: &ImportDeps, mut ask: ImportAsk, actor: &str) -> AppResult<ImportRow> {
    owner(actor)?;
    // As the catalog of downloads keeps it.
    ask.download_id = ask.download_id.trim().to_ascii_uppercase();
    let download: Finished = sqlx::query_as(
        "SELECT name, protocol, content_path, size_bytes, save_path, added_at,
                CASE WHEN protocol = 'usenet' THEN coalesce(status = 'completed', false)
                     ELSE progress >= 1 END AS finished
         FROM downloads WHERE client = $1 AND hash = $2 AND absent_since IS NULL",
    )
    .bind(&ask.client)
    .bind(&ask.download_id)
    .fetch_optional(&deps.pool)
    .await?
    .ok_or_else(|| AppError::not_found(GONE))?;
    if !download.finished {
        return Err(AppError::bad_request(UNFINISHED));
    }
    let target = target(deps, &ask.library, ask.tmdb_id, ask.season).await?;
    let mut row = target.row();
    row.client = ask.client;
    row.download_id = ask.download_id;
    row.release = download.name;
    row.protocol = download.protocol;
    row.content_path = download.content_path;
    row.size_bytes = Some(download.size_bytes);
    row.save_path = download.save_path;
    row.method = ask.method.map(|m| m.as_str().to_string());
    let listed = listed_here(deps, &row).await?;
    if let Some(l) = &listed {
        row.content_path = l.content_path.clone();
        row.save_path = l.save_path.clone();
    }
    hold(deps, &row, listed.as_ref(), row.content_path.as_deref())
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    let mut tx = deps.journal.begin(&deps.pool).await?;
    if store::another_open(tx.conn(), &row.client, &row.download_id, 0).await? {
        return Err(AppError::bad_request(OPEN));
    }
    let row = store::start_by_hand(tx.conn(), &row, download.added_at)
        .await?
        .ok_or_else(|| AppError::bad_request(OPEN))?;
    tx.append_one(ev(
        "import_started",
        &row,
        actor,
        json!({"revision": row.library_revision, "edition": null, "byHand": true}),
    ))
    .await?;
    tx.commit().await?;
    soon(deps).await;
    Ok(row)
}

/// The next pass, now.
pub(super) async fn soon(deps: &ImportDeps) {
    if let Err(e) = runtime::run_now(&deps.pool, JOB).await {
        tracing::warn!(error = %e, "the import pass could not be asked for a run");
    }
}

async fn read(deps: &ImportDeps, id: i64) -> AppResult<(ImportRow, Vec<FileRow>)> {
    let row = store::one(&deps.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no import {id}.")))?;
    let files = store::files(&deps.pool, id).await?;
    if !matchable(&row, &files) {
        return Err(AppError::bad_request(NO_MATCH));
    }
    Ok((row, files))
}

/// What an import's files can be matched to, with what their names say they are.
pub async fn choices(deps: &ImportDeps, id: i64, actor: &str) -> AppResult<MatchChoices> {
    owner(actor)?;
    let (row, files) = read(deps, id).await?;
    let (title, record) = title_of(deps, &row)
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    let episodes = record
        .episode_titles
        .into_iter()
        .filter(|(n, _)| title.listed.contains(n))
        .map(|(number, title)| EpisodeChoice { number, title })
        .collect();
    let mut editions: Vec<EditionChoice> = Vec::new();
    if !row.show() {
        editions.extend(deps.editions.editions.iter().map(|e| EditionChoice {
            key: e.key.clone(),
            label: e.label.clone(),
        }));
    }
    let mut offered = Vec::new();
    for f in files.iter().filter(|f| f.readable()) {
        let edition = (!row.show()).then(|| {
            let read = deps.editions.read_file(f.name());
            let key = f.cut.clone().unwrap_or_else(|| read.key.clone());
            // An edition the list does not know is offered for the file that names it.
            if key == read.key && !editions.iter().any(|e| e.key == key) {
                editions.push(EditionChoice {
                    key: read.key,
                    label: read.label,
                });
            }
            key
        });
        offered.push(FileChoice {
            ordinal: f.ordinal,
            name: f.name().to_string(),
            size: f.size_bytes,
            seconds: f.probed().and_then(|p| p.seconds),
            suggested: f.cut.is_some() || !f.episodes.is_empty(),
            episodes: f.episodes.clone(),
            edition,
            reason: f.reason.clone(),
        });
    }
    Ok(MatchChoices {
        import: row.id,
        revision: row.revision,
        kind: row.kind.clone(),
        title: row.title.clone(),
        year: row.year,
        season: row.season,
        episodes,
        editions,
        files: offered,
    })
}

/// The import's files as the owner matched them: each one named here is what the owner says it
/// is, every other video read is left out. A file placed before stays as it is.
fn chosen(
    row: &ImportRow,
    files: &[FileRow],
    picks: &[MatchFile],
    title: &Title,
    editions: &EditionList,
    actor: &str,
) -> Result<Vec<FileRow>, String> {
    if picks.is_empty() {
        return Err("Choose at least one file.".to_string());
    }
    for (at, p) in picks.iter().enumerate() {
        if picks[..at].iter().any(|q| q.ordinal == p.ordinal) {
            return Err("A file is named twice.".to_string());
        }
        if !files.iter().any(|f| f.ordinal == p.ordinal && f.readable()) {
            return Err("Choose a video of this import.".to_string());
        }
    }
    let mut out = files.to_vec();
    for f in out.iter_mut().filter(|f| f.readable()) {
        f.season = None;
        f.episodes.clear();
        f.cut = None;
        f.cut_label = None;
        f.matched_by = None;
        f.decision = None;
        f.destination = None;
        f.convention = None;
        f.content = None;
        f.confirmed_by = None;
        let Some(pick) = picks.iter().find(|p| p.ordinal == f.ordinal) else {
            f.skip(NOT_REQUESTED);
            continue;
        };
        if row.show() {
            if pick.edition.is_some() {
                return Err("An episode has no edition.".to_string());
            }
            let mut numbers = pick.episodes.clone();
            numbers.sort_unstable();
            numbers.dedup();
            if numbers.is_empty() {
                return Err(format!("Choose the episode of {}.", f.name()));
            }
            if let Some(n) = numbers.iter().find(|n| !title.listed.contains(n)) {
                return Err(format!("Episode {n} is not listed in this season."));
            }
            if numbers.windows(2).any(|w| w[1] != w[0] + 1) {
                return Err("One file holds episodes that follow one another.".to_string());
            }
            // A grab's import takes what the grab asked for, with what the same file holds beside.
            if !numbers.iter().any(|n| row.episodes.contains(n)) {
                return Err(format!(
                    "This import is for episode {}.",
                    row.episodes
                        .iter()
                        .map(i32::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            f.season = row.season;
            f.episodes = numbers;
        } else {
            if !pick.episodes.is_empty() {
                return Err("A movie has no episodes.".to_string());
            }
            let own = editions.read_file(f.name());
            let default = editions.default_edition();
            let (key, label) = match pick.edition.as_deref() {
                None => (default.key.clone(), default.label.clone()),
                Some(key) => match editions.get(key) {
                    Some(e) => (e.key.clone(), e.label.clone()),
                    None if own.key == key => (own.key, own.label),
                    None => return Err("Choose an edition from the list.".to_string()),
                },
            };
            f.cut = Some(key);
            f.cut_label = Some(label);
        }
        f.state = "matched".to_string();
        f.reason = None;
        f.matched_by = Some(HAND.to_string());
        f.confirmed_by = pick.accept.then(|| actor.to_string());
    }
    let taken: Vec<&FileRow> = out.iter().filter(|f| f.state == "matched").collect();
    for (at, a) in taken.iter().enumerate() {
        for b in &taken[..at] {
            if row.show() && a.episodes.iter().any(|e| b.episodes.contains(e)) {
                return Err("Two files for one episode.".to_string());
            }
            if !row.show() && a.cut == b.cut {
                return Err("Two files of one edition.".to_string());
            }
        }
    }
    Ok(out)
}

/// One file as the steps left it.
fn shown(f: &FileRow) -> AppResult<MatchedFile> {
    let decision = f.decided();
    let reason = || f.reason.clone();
    let (outcome, reason) = match f.state.as_str() {
        "named" => ("place", None),
        "decided"
            if f.reason
                .as_deref()
                .is_some_and(|r| super::replaces(Some(super::class_of(r)))) =>
        {
            if decision.as_ref().is_some_and(|d| d.replaced.is_some()) {
                ("replace", None)
            } else {
                (
                    "waits",
                    Some("No single file of the library to replace".to_string()),
                )
            }
        }
        "not_needed" => ("not_needed", reason()),
        "refused" => ("refused", reason()),
        _ => ("waits", reason().or(Some(NEEDS_MATCH.to_string()))),
    };
    let placed = outcome == "place";
    Ok(MatchedFile {
        ordinal: f.ordinal,
        name: f.name().to_string(),
        version: f.version.clone().ok_or_else(changed)?,
        episodes: f.episodes.clone(),
        edition: f.cut.clone(),
        outcome: outcome.to_string(),
        decision: decision.as_ref().map(|d| d.label.clone()),
        reason,
        acceptable: outcome == "refused"
            && f.confirmed_by.is_none()
            && decision.is_some_and(|d| d.vacant && !d.accepted),
        target: f.named().filter(|_| placed).map(|n| n.file),
        destination: f.destination.clone().filter(|_| placed),
    })
}

/// Preview the owner's match of an import's files, or write the one previewed.
pub async fn review(
    deps: &ImportDeps,
    id: i64,
    ask: MatchAsk,
    actor: &str,
) -> AppResult<MatchReview> {
    owner(actor)?;
    let (row, files) = read(deps, id).await?;
    if row.revision != ask.revision {
        return Err(changed());
    }
    let policy = deps.policy.current();
    if !row.open() {
        let mut conn = deps.pool.acquire().await?;
        if store::another_open(&mut conn, &row.client, &row.download_id, row.id).await? {
            return Err(AppError::bad_request(OPEN));
        }
        if let Some(intent) = row.intent_id
            && !crate::requests::targets::can_reopen(
                &mut conn,
                intent,
                &row.library_id,
                Some(row.library_revision),
                &policy,
            )
            .await?
        {
            return Err(AppError::bad_request("The request destination changed."));
        }
    }
    let listed = store::listed(&deps.pool, &row).await?;
    if listed.as_ref().is_some_and(|l| {
        l.content_path != row.content_path
            || l.state == "moving"
            || l.status.as_deref() == Some("checking")
    }) {
        return Err(changed());
    }
    let library = hold(deps, &row, listed.as_ref(), row.content_path.as_deref())
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    let (root, below) = mapped(deps, row.content_path.as_deref()).ok_or_else(changed)?;
    let (title, _) = title_of(deps, &row)
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    let picked = chosen(&row, &files, &ask.files, &title, &deps.editions, actor)
        .map_err(AppError::BadRequest)?;
    if !matches!(
        verify(&root, &below, &picked, listed.is_some()).await,
        Verified::Same
    ) {
        return Err(changed());
    }
    // The steps every import takes, on the files as matched, written nowhere.
    let listings = decide::Listings::default();
    let mut next = Next::of(&row, &files).to("matched");
    next.files.clone_from(&picked);
    next = decide_step(deps, &row, next, &library, &listings).await?;
    let undecided = |next: &Next| next.files.iter().any(|f| f.state == "matched");
    if undecided(&next) {
        let why = next.wait.map_or_else(|| CHANGED.to_string(), |w| w.reason);
        return Err(AppError::bad_request(why));
    }
    if next.files.iter().any(nameable) {
        next = name_step(deps, &row, next, &library, &listings).await?;
    }
    let shown = next
        .files
        .iter()
        .filter(|f| f.by_hand() && !model::kept(&f.state))
        .map(shown)
        .collect::<AppResult<Vec<_>>>()?;
    let ready = shown.iter().all(|f| f.outcome == "place")
        || (shown.len() == 1 && shown[0].outcome == "replace");
    let mut preview = MatchReview {
        import: row.id,
        revision: row.revision,
        library: row.library_id.clone(),
        library_revision: row.library_revision,
        profile: row.profile.clone(),
        policy: policy.hash.clone(),
        title: row.title.clone(),
        tmdb_id: row.tmdb_id,
        season: row.season,
        files: shown,
        ready,
        queued: false,
    };
    let Some(confirm) = ask.confirm else {
        return Ok(preview);
    };
    if preview != confirm {
        return Err(changed());
    }
    if !preview.ready {
        return Err(AppError::bad_request(NOT_READY));
    }
    let n = i64::try_from(preview.files.len()).unwrap_or(i64::MAX);
    let mut next = Next::of(&row, &files).to("matched").detail(units::counted(
        n,
        "file matched by hand",
        "files matched by hand",
    ));
    next.files = picked;
    next.matched_by = Some(actor.to_string());
    if !commit(deps, &row, &files, next, actor).await? {
        return Err(changed());
    }
    soon(deps).await;
    preview.queued = true;
    Ok(preview)
}
