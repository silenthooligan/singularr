//! A title's files in a Native library, renamed to the naming convention or deleted by the owner,
//! and its folder moved to another folder of the library ([`folder`]).
//!
//! - **The review** ([`read`]): the files as they are on disk now, each with the name the
//!   convention gives it, the files that carry its name (subtitles, artwork) and why it cannot be
//!   changed. A mark stands for all of it.
//! - **The change** ([`ask`]): the owner returns the marks. Each file is read again: one that is
//!   not as reviewed stops all of them. The placement worker moves a set together or not at all:
//!   to other names in the same folder, or aside into the library's recovery folder.
//! - **An edition given by hand**: a movie's file is named as the edition the owner says it is. The
//!   edition is kept with the file's record ([`file_releases::set_edition`]) and outranks what the
//!   file says of itself; the editions the library wants follow it.
//! - **Episodes given by hand**: a show's file is named as the episodes the owner says it holds
//!   ([`episodes`](super::episodes)). Its name says them from then on, and nothing else is kept.
//! - **After it** ([`pass`]): Plex is asked to look, a deleted title is no longer looked for when
//!   the owner said so, and the deleted files go once the library's days have passed.
//! - **The way back** ([`restore`]): the same files return to their names, and what was looked for
//!   is looked for again.
//! - **What follows a replacement** ([`follow`]): the files that stand beside a replaced one, and the
//!   name of a processed one.
use super::decide::{self, Folder, Found, blocking, join};
use super::episodes::Season;
use super::matching::Title;
use super::model::{CLOSED, FileRow, ImportRow, Probed};
use super::name::{self, Record};
use super::place::{self, call, wire};
use super::{ACTOR, ImportDeps, conventions, examine, replacements, server, subtitles, title_of};
use crate::acquire::schedule;
use crate::acquire::wanted::Chosen;
use crate::catalog::configuration::Mode;
use crate::catalog::cuts::{self, Cut};
use crate::catalog::defined::{self, DefinedLibrary};
use crate::catalog::file_releases;
use crate::catalog::model::TitleKind;
use crate::catalog::own;
use crate::catalog::reading;
use crate::catalog::store::{self as catalog, Choice};
use crate::core::error::{AppError, AppResult};
use crate::core::journal::{JournalTx, NewEvent, event};
use crate::core::model::{Area, Need, SINGULARR};
use crate::core::outbox::{
    ACCESS, Act, Confirmation, Deliver, Delivered, EnqueueError, Enqueued, Held, NewAct, Outbox,
    Plan, REFUSED, UNAVAILABLE,
};
use crate::core::units::counted;
use crate::engines::access::{
    AccessBook, DELETE_FILES, MOVE_FOLDERS, PLACEMENT, RENAME_FILES, UNDO_FILES,
};
use crate::metadata::MetadataProvider;
use crate::metadata::record::EpisodeSpan;
use crate::processing::protections::replacement_blocked;
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_core::convention::clean_title;
use singularr_core::decision::{Wanted, title_words};
use singularr_core::edition::{EditionList, EditionRead, lengths};
use singularr_core::naming::parse_library_name;
use singularr_platform::placement::{CHANGE_FILES, FileChange, Moved, Standing, sampled_print};
use singularr_platform::storage::tree::{self, Entry, EntryKind};
use singularr_sdk::numbers::at_tmdb;
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

pub mod folder;
pub(in crate::import) mod follow;

pub const RENAME: &str = "rename";
pub const DELETE: &str = "delete";
pub const MOVE: &str = "move";
const SUBJECT: &str = "native_files";
/// Files one request changes at most.
const FILES: usize = 500;

const CHANGED: &str = "The files changed since the review. Review them again.";
const OTHER_TITLE: &str = "Its name is another title's";
const NO_EPISODE: &str = "No season and episode in the file name";
const NO_RECORD: &str = "Title record unavailable";
const SAME_NAME: &str = "Another title has this name and year, and the folder carries no ID";
const IMPORTING: &str = "An import is under way";
const ORIGINAL: &str = "Its replaced original is still kept";
const UNDER_WAY: &str = "Another change of this title's files is under way.";

// The review ---------------------------------------------------------------------------------------

/// A title's files in a Native library, as they are on disk now.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFiles {
    pub library: String,
    pub kind: String,
    pub tmdb: i64,
    pub title: String,
    /// The season read, and every season with a file.
    pub season: Option<i32>,
    pub seasons: Vec<i32>,
    /// The episodes the season lists, by number. Empty for a movie, or when it could not be read.
    pub episodes: Vec<i32>,
    /// The title's folder. None: the library has none.
    pub folder: Option<String>,
    /// The library's other folders, where the title's folder can go with everything in it.
    pub folders: Vec<String>,
    /// Why the folder cannot be moved now.
    pub folder_kept: Option<String>,
    pub files: Vec<LibraryFile>,
    /// Other files and folders beside them, which no change touches.
    pub others: usize,
    /// Why the files could not be read.
    pub problem: Option<String>,
    /// The placement worker may rename, and delete.
    pub can_rename: bool,
    pub can_delete: bool,
    /// It may move the title's folder.
    pub can_move: bool,
    /// Days a deleted file is kept. None: it is never removed.
    pub keep_days: Option<i32>,
}

/// One video, with the files that carry its name.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFile {
    /// Names it in a change.
    pub path: String,
    pub name: String,
    pub size: i64,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// The episodes it holds going by its length, where its name says fewer. Nothing follows from
    /// it: the owner can give the file these.
    pub likely: Option<EpisodeSpan>,
    pub edition: Option<String>,
    /// The edition's key. None for an episode.
    pub edition_key: Option<String>,
    /// Minutes a movie's file runs longer (below zero: shorter) than the movie is listed with, when
    /// nothing says its edition and it is likely another one.
    pub off_by: Option<i32>,
    /// The release the file was made from, where only that release says its edition.
    pub made_from: Option<String>,
    /// Its name does not say the edition, and its length is that edition's on disc.
    pub by_length: bool,
    pub companions: Vec<Companion>,
    /// `changed`: a rename gives it `proposed`; `unchanged`; `conflict`: that name is in use;
    /// `skipped`: it has no name to get, or cannot be renamed now.
    pub status: String,
    pub proposed: Option<String>,
    pub reason: Option<String>,
    /// Why it cannot be deleted now.
    pub kept: Option<String>,
    /// The library looks for the movie, or for an episode of this file.
    pub monitored: bool,
    /// Stands for everything the review shows of the file: a change returns it.
    pub review: String,
}

/// A file that carries a video's name and goes where the video goes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Companion {
    pub name: String,
    pub size: i64,
    /// Its name after a rename.
    pub proposed: Option<String>,
}

/// A file as read, for the worker.
struct Local {
    from: String,
    to: Option<String>,
    version: String,
    size: i64,
}

/// What a change needs beyond what the review shows.
struct Looked {
    view: LibraryFiles,
    library: DefinedLibrary,
    /// By file of the review: the video, then its companions.
    local: Vec<Vec<Local>>,
    folder: Option<Folder>,
    blocks: Blocks,
    chosen: Chosen,
    /// The editions given by hand, by the file's path.
    corrected: HashMap<String, EditionChange>,
}

/// One folder of the title.
struct Place {
    below: String,
    season: Option<i32>,
    entries: Vec<Entry>,
}

#[derive(sqlx::FromRow)]
struct Known {
    id: i64,
    title: String,
    year: Option<i32>,
    tvdb_id: Option<i64>,
    imdb_id: Option<String>,
}

/// The title's folder and a show's season folders. `None`: one cannot be read, or is a link.
async fn places(folder: &Folder, show: bool) -> Option<Vec<Place>> {
    let listed = |below: String| {
        let root = folder.root.clone();
        blocking(move || tree::held::list(Path::new(&root), &below, examine::ENTRIES))
    };
    let top = listed(folder.below.clone()).await.ok()?.ok()??;
    let mut out = Vec::new();
    for e in top.iter().filter(|_| show) {
        let Some(season) = decide::season_of_folder(&e.relative) else {
            continue;
        };
        match e.kind {
            EntryKind::Folder => {
                let below = join(&folder.below, &e.relative);
                out.push(Place {
                    entries: listed(below.clone()).await.ok()?.ok()??,
                    below,
                    season: Some(season),
                });
            }
            EntryKind::Link | EntryKind::Special => return None,
            EntryKind::File => {}
        }
    }
    out.push(Place {
        below: folder.below.clone(),
        season: None,
        entries: top,
    });
    Some(out)
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

fn video(e: &Entry) -> bool {
    e.kind == EntryKind::File && examine::kind_of(&e.relative) == "video"
}

/// The video whose name a file carries: `Film.en.srt` and `Film-poster.jpg` are `Film.mkv`'s. One
/// that could be two videos' is neither's.
fn carried<'a>(file: &str, videos: &[&'a str]) -> Option<&'a str> {
    let of = |v: &&&str| {
        file.strip_prefix(stem(v))
            .is_some_and(|rest| rest.starts_with(['.', '-']))
    };
    let longest = videos.iter().filter(of).map(|v| stem(v).len()).max()?;
    let mut all = videos
        .iter()
        .filter(of)
        .filter(|v| stem(v).len() == longest);
    let one = all.next()?;
    all.next().is_none().then_some(*one)
}

/// The library's folder that a path lies below.
fn root_above(library: &DefinedLibrary, path: &str) -> Option<String> {
    library
        .definition
        .destinations
        .iter()
        .map(|d| d.root.trim_end_matches('/').to_string())
        .filter(|root| path.starts_with(&format!("{root}/")))
        .max_by_key(String::len)
}

/// A regular file below the library's root, its version and its size.
async fn opened(root: &str, below: &str) -> Option<(File, String, i64)> {
    let (r, b) = (root.to_string(), below.to_string());
    let file = blocking(move || tree::held::open(Path::new(&r), &b))
        .await
        .ok()?
        .ok()?;
    let meta = file.metadata().ok()?;
    let size = i64::try_from(meta.len()).ok()?;
    Some((file, examine::version(&meta), size))
}

/// The title as an import of it would carry it, for the readers that take one.
fn as_import(
    library: &DefinedLibrary,
    kind: TitleKind,
    tmdb: i64,
    known: &Known,
    season: Option<i32>,
) -> ImportRow {
    let now = Utc::now();
    ImportRow {
        id: 0,
        grab_act_id: None,
        client: String::new(),
        download_id: String::new(),
        library_id: library.id.clone(),
        library_revision: library.revision,
        kind: kind.as_str().to_string(),
        tmdb_id: tmdb,
        title_id: Some(known.id),
        title: known.title.clone(),
        year: known.year,
        season,
        episodes: Vec::new(),
        edition: None,
        profile: String::new(),
        request_id: None,
        intent_id: None,
        release: String::new(),
        protocol: String::new(),
        content_path: None,
        size_bytes: None,
        save_path: None,
        state: String::new(),
        wait_class: None,
        wait_reason: None,
        waiting_since: None,
        revision: 0,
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

/// What keeps a title's files from a change.
#[derive(Default)]
struct Blocks {
    imports: Vec<(Option<i32>, Vec<i32>, String)>,
    originals: HashSet<String>,
    under_way: bool,
    protected: bool,
}

impl Blocks {
    async fn read(
        conn: &mut PgConnection,
        deps: &ImportDeps,
        library: &str,
        kind: &str,
        tmdb: i64,
    ) -> Result<Blocks, sqlx::Error> {
        let imports = sqlx::query_as(
            "SELECT season,episodes,state FROM native_imports
             WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3 AND state<>ALL($4)",
        )
        .bind(library)
        .bind(kind)
        .bind(tmdb)
        .bind(CLOSED.as_slice())
        .fetch_all(&mut *conn)
        .await?;
        let originals: Vec<String> = sqlx::query_scalar(
            "SELECT CASE WHEN undone_at IS NULL THEN installed ELSE original END
             FROM native_replacements WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
               AND released_at IS NULL AND kept_why IS NULL",
        )
        .bind(library)
        .bind(kind)
        .bind(tmdb)
        .fetch_all(&mut *conn)
        .await?;
        let of = folder::Of {
            library,
            kind,
            tmdb,
        };
        let under_way = folder::under_way(conn, of, None).await?;
        let protected = replacement_blocked(conn, kind, tmdb, deps.media.as_deref()).await?;
        Ok(Blocks {
            imports,
            originals: originals.into_iter().collect(),
            under_way,
            protected,
        })
    }

    /// Why a file stays as it is. A better file that waits for the owner holds no rename: it is
    /// decided again after it.
    fn why(&self, delete: bool, path: &str, file: &FileRow) -> Option<&'static str> {
        if delete && self.protected {
            return Some(decide::PROTECTED);
        }
        let covers = |(season, episodes, state): &(Option<i32>, Vec<i32>, String)| {
            (delete || matches!(state.as_str(), "placing" | "placed"))
                && (season.is_none()
                    || (*season == file.season
                        && (episodes.is_empty()
                            || file.episodes.is_empty()
                            || episodes.iter().any(|e| file.episodes.contains(e)))))
        };
        if self.imports.iter().any(covers) {
            return Some(IMPORTING);
        }
        self.originals.contains(path).then_some(ORIGINAL)
    }
}

/// The name the convention gives a held video, when its own name is this title's.
fn proposal(
    file: &FileRow,
    title: &Title,
    names: Option<&name::Context<'_>>,
) -> Result<String, String> {
    let wanted = &title.wanted;
    let read = parse_library_name(file.name());
    let ours = |t: &str| {
        let words = title_words(t);
        words.is_empty()
            || words == title_words(&wanted.title)
            || words == title_words(&clean_title(&wanted.title))
    };
    let show = file.season.is_some();
    if read.title.as_deref().is_some_and(|t| !ours(t))
        || (!show && read.year.is_some_and(|y| Some(i32::from(y)) != wanted.year))
        || !decide::consistent_ids(file.name(), title)
    {
        return Err(OTHER_TITLE.to_string());
    }
    name::held(file, names.ok_or_else(|| NO_RECORD.to_string())?)
}

/// A title's files in a library, and what a change would make of them. Nothing is written.
pub async fn read(
    deps: &ImportDeps,
    library: &str,
    kind: TitleKind,
    tmdb: i64,
    season: Option<i32>,
    given: &Given,
) -> AppResult<LibraryFiles> {
    Ok(look(deps, library, kind, tmdb, season, given, None)
        .await?
        .view)
}

/// What the owner says files are, by path: a movie's file an edition, a show's the episodes it holds.
#[derive(Debug, Default)]
pub struct Given {
    pub cuts: HashMap<String, Cut>,
    pub episodes: HashMap<String, EpisodeSpan>,
}

impl Given {
    pub fn edition(
        &mut self,
        deps: &ImportDeps,
        kind: TitleKind,
        path: &str,
        name: &str,
    ) -> AppResult<()> {
        if kind != TitleKind::Movie {
            return Err(AppError::bad_request("An episode has no edition."));
        }
        let cut =
            Cut::named(&deps.editions, name).ok_or_else(|| AppError::bad_request(cuts::UNNAMED))?;
        self.cuts.insert(path.to_string(), cut);
        Ok(())
    }

    pub fn holds(&mut self, kind: TitleKind, path: &str, span: EpisodeSpan) -> AppResult<()> {
        if kind != TitleKind::Show {
            return Err(AppError::bad_request("A movie has no episodes."));
        }
        if !span.usable() {
            return Err(AppError::bad_request(
                "Name the first and the last episode, at most 50 of them.",
            ));
        }
        self.episodes.insert(path.to_string(), span);
        Ok(())
    }
}

/// `given`: the editions and the episodes the owner says some files are. `renames`: the actor of a rename about to
/// be queued. The naming conventions of the title's side are saved before its files are named
/// (`policy::conventions`); a review saves nothing.
async fn look(
    deps: &ImportDeps,
    id: &str,
    kind: TitleKind,
    tmdb: i64,
    season: Option<i32>,
    given: &Given,
    renames: Option<&str>,
) -> AppResult<Looked> {
    let library = {
        let mut conn = deps.pool.acquire().await?;
        defined::read(&mut conn, id).await?
    }
    .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if library.archived
        || library.definition.kind != kind.as_str()
        || library.definition.choices.mode != Mode::Native
    {
        return Err(AppError::bad_request(
            "Choose an active Native library for this media type.",
        ));
    }
    let mut known: Vec<Known> = sqlx::query_as(
        "SELECT id,title,year,tvdb_id,imdb_id FROM titles WHERE kind=$1 AND tmdb_id=$2 LIMIT 2",
    )
    .bind(kind.as_str())
    .bind(tmdb)
    .fetch_all(&deps.pool)
    .await?;
    if known.len() > 1 {
        return Err(AppError::bad_request(
            "Several titles in the catalog have this TMDB ID.",
        ));
    }
    let known = known
        .pop()
        .ok_or_else(|| AppError::not_found("This title is not in the catalog."))?;
    deps.access.refresh_actions(&deps.pool, PLACEMENT).await?;
    let show = kind == TitleKind::Show;
    let keep_days: Option<Option<i32>> =
        sqlx::query_scalar("SELECT keep_days FROM native_search_schedules WHERE library_id=$1")
            .bind(id)
            .fetch_optional(&deps.pool)
            .await?;
    let (blocks, rows) = {
        let mut tx = deps.pool.begin().await?;
        let blocks = Blocks::read(&mut tx, deps, id, kind.as_str(), tmdb).await?;
        let rows = catalog::title_choices(&mut tx, id, kind.as_str(), tmdb).await?;
        (blocks, rows)
    };
    let allows = |action| deps.socket.is_some() && deps.access.allows(PLACEMENT, action);
    let mut looked = Looked {
        view: LibraryFiles {
            library: library.id.clone(),
            kind: kind.as_str().to_string(),
            tmdb,
            title: known.title.clone(),
            season,
            seasons: Vec::new(),
            episodes: Vec::new(),
            folder: None,
            folders: Vec::new(),
            folder_kept: None,
            files: Vec::new(),
            others: 0,
            problem: None,
            can_rename: allows(RENAME_FILES),
            can_delete: allows(DELETE_FILES),
            can_move: allows(MOVE_FOLDERS),
            keep_days: keep_days.flatten(),
        },
        local: Vec::new(),
        folder: None,
        blocks,
        chosen: Chosen::of(&rows),
        corrected: HashMap::new(),
        library,
    };
    let record = if deps.metadata.tmdb.info().configured {
        deps.metadata
            .records(&deps.pool)
            .title(kind, tmdb)
            .await
            .ok()
    } else {
        None
    };
    let imdb = record
        .as_ref()
        .and_then(|r| r.imdb.clone())
        .or_else(|| known.imdb_id.clone());
    let title = Title {
        wanted: Wanted {
            season: None,
            title: known.title.clone(),
            year: known.year,
            tmdb: at_tmdb(tmdb),
            imdb: imdb
                .as_deref()
                .and_then(|i| i.trim_start_matches("tt").parse().ok()),
            tvdb: record.as_ref().and_then(|r| r.tvdb).or(known.tvdb_id),
            namesake_years: Vec::new(),
            known: None,
            episode: None,
            edition: None,
            language: None,
            tags: Vec::new(),
        },
        runtime: None,
        listed: Vec::new(),
    };
    let destinations = &looked.library.definition.destinations;
    let found = decide::find_folder(destinations, &title, &decide::Listings::default()).await;
    let folder = match &found {
        Found::One(folder) => folder.clone(),
        Found::None => return Ok(looked),
        Found::Several => {
            looked.view.problem = Some(decide::SEVERAL.to_string());
            return Ok(looked);
        }
        Found::Unread => {
            looked.view.problem = Some(name::UNAVAILABLE.to_string());
            return Ok(looked);
        }
    };
    let at = format!("{}/{}", folder.root, folder.below);
    looked.view.folders = folder::others(destinations, &at);
    if !looked.view.folders.is_empty() {
        let of = folder::Of {
            library: id,
            kind: kind.as_str(),
            tmdb,
        };
        let mut conn = deps.pool.acquire().await?;
        let kept = folder::busy(&mut conn, of, &at).await?;
        looked.view.folder_kept = kept.map(str::to_string);
    }
    looked.view.folder = Some(at);
    let same: Vec<Option<i32>> =
        catalog::namesake_years(&deps.pool, kind.as_str(), tmdb, &known.title).await?;
    if same.contains(&known.year) && !decide::tagged(&folder.name) {
        looked.view.problem = Some(SAME_NAME.to_string());
        return Ok(looked);
    }
    let Some(places) = places(&folder, show).await else {
        looked.view.problem = Some(name::UNAVAILABLE.to_string());
        return Ok(looked);
    };
    // Every video, by its folder, with the season and the episodes its name gives.
    let all: Vec<(usize, &Entry, Option<i32>, Vec<i32>)> = places
        .iter()
        .enumerate()
        .flat_map(|(at, p)| {
            p.entries.iter().filter(|e| video(e)).map(move |e| {
                let (named, episodes) = decide::slot_of(&e.relative);
                (at, e, named.or(p.season).filter(|_| show), episodes)
            })
        })
        .collect();
    let seasons: BTreeSet<i32> = all.iter().filter_map(|v| v.2).collect();
    let season = season.or_else(|| seasons.first().copied());
    looked.view.season = season.filter(|_| show);
    looked.view.seasons = seasons.into_iter().collect();
    let row = as_import(&looked.library, kind, tmdb, &known, season.filter(|_| show));
    let names: Option<(Title, Record)> = title_of(deps, &row).await?.ok();
    // A manager that does not say how it names files: the files are listed, none with a new name.
    let templates = conventions(deps, show, renames).await?;
    let ctx = match (&names, &templates) {
        (Some((title, record)), Ok(templates)) => Some(name::Context {
            row: &row,
            title,
            record,
            conventions: templates,
            editions: &deps.editions,
            destinations: &looked.library.definition.destinations,
            found: &found,
        }),
        _ => None,
    };
    let full = |below: &str| format!("{}/{below}", folder.root);
    let listed = match season.filter(|_| show) {
        Some(n) => deps.metadata.records(&deps.pool).season(tmdb, n).await.ok(),
        None => None,
    };
    let listed = listed.map(|s| s.episodes);
    looked.view.episodes = listed.iter().flatten().map(|e| e.number).collect();
    let its_season = Season::of(
        season,
        listed.as_deref(),
        record.as_ref().and_then(|r| r.runtime),
        all.iter()
            .filter(|(_, _, its, _)| show && *its == season)
            .map(|(at, e, _, holds)| (full(&join(&places[*at].below, &e.relative)), holds.clone())),
        given,
    );
    let editions = if show {
        None
    } else {
        Some(decide::kept_editions(&deps.pool, id, tmdb).await?)
    };
    let mut listed = 0;
    let mut files = Vec::new();
    for (at, e, its, episodes) in all {
        // One whose season nobody can tell shows with every season.
        if show && its.is_some() && its != season {
            continue;
        }
        let place = &places[at];
        let below = join(&place.below, &e.relative);
        let Some((file, version, size)) = opened(&folder.root, &below).await else {
            looked.view.problem = Some(name::UNAVAILABLE.to_string());
            return Ok(looked);
        };
        let path = full(&below);
        let probed: Option<Probed> = deps.probes.read(&file, Path::new(&path), &version).await;
        let mut f = FileRow::listed(0, &e.relative, &path, "video", size);
        f.probe = probed.and_then(|p| serde_json::to_value(p).ok());
        f.season = its;
        f.episodes = if show { episodes } else { Vec::new() };
        let seconds = f.probed().and_then(|p| p.seconds);
        let likely = its_season.likely(&path, &f.episodes, seconds);
        let mut refused = None;
        if let Some(span) = given.episodes.get(&path) {
            refused = its_season.refuses(&path, &f.episodes, *span);
            f.season = its.or(season);
            f.episodes = span.numbers();
        }
        let mut by_length = false;
        if let Some(editions) = &editions {
            let kept = editions.of(&e.relative, size);
            let mut cut = decide::edition_of(&e.relative, kept.as_deref(), &deps.editions);
            let runs = f.probed().and_then(|p| p.seconds).map(|s| s as i64);
            let runs = runs.filter(|_| !deps.editions.read_file(&e.relative).marked);
            if let Some(read) = lengths::read(&deps.editions, Some(tmdb), runs) {
                by_length = !cut.marked || cut.key == read.key;
                if by_length {
                    cut = read;
                }
            }
            if let Some(to) = given.cuts.get(&path) {
                // As the title page shows it: the catalog may know more than the name says.
                let from = kept
                    .and_then(|k| deps.editions.read_text(&k))
                    .unwrap_or(cut);
                if from.key != to.key || !from.marked {
                    let change = EditionChange {
                        from: EditionName::of(from.key, from.label),
                        to: EditionName::of(&to.key, &to.label),
                    };
                    looked.corrected.insert(path.clone(), change);
                }
                by_length = false;
                cut = EditionRead {
                    key: to.key.clone(),
                    label: to.label.clone(),
                    marked: true,
                    also: Vec::new(),
                    evidence: None,
                };
            }
            f.cut_label = cut.marked.then_some(cut.label);
            f.cut = Some(cut.key);
        }
        let proposed = if let Some(why) = refused {
            Err(why)
        } else if show && (f.season.is_none() || f.episodes.is_empty()) {
            Err(NO_EPISODE.to_string())
        } else if let Err(wait) = &templates {
            Err(wait.reason.clone())
        } else {
            proposal(&f, &title, ctx.as_ref())
        };
        let videos: Vec<&str> = place
            .entries
            .iter()
            .filter(|e| video(e))
            .map(|e| e.relative.as_str())
            .collect();
        let mut local = vec![Local {
            from: below.clone(),
            to: None,
            version,
            size,
        }];
        let mut companions = Vec::new();
        for c in place.entries.iter().filter(|c| {
            c.kind == EntryKind::File
                && !video(c)
                && carried(&c.relative, &videos) == Some(e.relative.as_str())
        }) {
            let below = join(&place.below, &c.relative);
            let Some((_, version, size)) = opened(&folder.root, &below).await else {
                looked.view.problem = Some(name::UNAVAILABLE.to_string());
                return Ok(looked);
            };
            local.push(Local {
                from: below,
                to: None,
                version,
                size,
            });
            companions.push(Companion {
                name: c.relative.clone(),
                size,
                proposed: None,
            });
        }
        listed += local.len();
        let listed_with = record.as_ref().and_then(|r| r.runtime).map(f64::from);
        let off_by = f
            .cut
            .as_ref()
            .filter(|_| f.cut_label.is_none())
            .and_then(|_| f.probed()?.seconds)
            .zip(listed_with)
            .and_then(|(seconds, minutes)| cuts::off_by(seconds / 60.0, minutes));
        files.push((
            at,
            f,
            path,
            proposed,
            local,
            (companions, off_by, by_length, likely),
        ));
    }
    // The names a rename gives, against each other and against what is in each folder now.
    let mut wanted: HashMap<(usize, String), usize> = HashMap::new();
    let mut given: Vec<Result<Vec<String>, String>> = Vec::with_capacity(files.len());
    for (at, f, _, proposed, _, (companions, ..)) in &files {
        let names = proposed.as_ref().map_err(Clone::clone).and_then(|to| {
            let rest = |c: &Companion| c.name[stem(f.name()).len()..].to_string();
            let mut names = vec![to.clone()];
            names.extend(
                companions
                    .iter()
                    .map(|c| format!("{}{}", stem(to), rest(c))),
            );
            for name in &names {
                name::usable(name)?;
            }
            Ok(names)
        });
        for name in names.iter().flatten() {
            *wanted.entry((*at, name.to_lowercase())).or_default() += 1;
        }
        given.push(names);
    }
    let taken: HashSet<(usize, String)> = places
        .iter()
        .enumerate()
        .flat_map(|(at, p)| {
            p.entries
                .iter()
                .map(move |e| (at, e.relative.to_lowercase()))
        })
        .collect();
    for ((at, f, path, _, mut local, (mut companions, off_by, by_length, likely)), names) in
        files.into_iter().zip(given)
    {
        let current: Vec<String> = std::iter::once(f.name().to_string())
            .chain(companions.iter().map(|c| c.name.clone()))
            .collect();
        let corrected = looked.corrected.get(&path);
        let (status, reason) = match &names {
            Err(why) => ("skipped", Some(why.clone())),
            // Its name says the edition already: only what is kept of it changes.
            Ok(names) if *names == current && corrected.is_some() => {
                match looked.blocks.why(false, &path, &f) {
                    Some(why) => ("skipped", Some(why.to_string())),
                    None => ("changed", None),
                }
            }
            Ok(names) if *names == current => ("unchanged", None),
            Ok(names) => {
                let clash = names.iter().zip(&current).any(|(to, from)| {
                    let key = (at, to.to_lowercase());
                    wanted[&key] > 1 || (key.1 != from.to_lowercase() && taken.contains(&key))
                });
                match looked.blocks.why(false, &path, &f) {
                    Some(why) => ("skipped", Some(why.to_string())),
                    None if clash => ("conflict", Some(name::OCCUPIED.to_string())),
                    None => ("changed", None),
                }
            }
        };
        let mut proposed = None;
        if let Ok(names) = names {
            for ((l, to), from) in local.iter_mut().zip(&names).zip(&current) {
                if to != from {
                    let (folder, _) = l.from.rsplit_once('/').unwrap_or_default();
                    l.to = Some(join(folder, to));
                }
            }
            for (c, to) in companions.iter_mut().zip(&names[1..]) {
                c.proposed = Some(to.clone());
            }
            proposed = names.into_iter().next();
        }
        let mut mark: Vec<Value> = local
            .iter()
            .map(|l| json!([l.from, l.version, l.size, l.to]))
            .collect();
        mark.extend(corrected.map(|c| json!(c)));
        let mark = json!(mark);
        let monitored = if show {
            its_episodes(&f).any(|(s, e)| looked.chosen.episode(s, e))
        } else {
            looked.chosen.title == Some(true)
        };
        looked.view.files.push(LibraryFile {
            name: f.name().to_string(),
            size: f.size_bytes.unwrap_or_default(),
            season: f.season,
            episodes: f.episodes.clone(),
            likely,
            edition: f.cut_label.clone(),
            edition_key: f.cut.clone(),
            off_by,
            by_length,
            made_from: editions
                .as_ref()
                .and_then(|e| e.made_from(f.name()))
                .map(str::to_string),
            companions,
            status: status.to_string(),
            proposed,
            reason,
            kept: looked.blocks.why(true, &path, &f).map(str::to_string),
            monitored,
            review: crate::policy::hash_text(&mark.to_string()),
            path,
        });
        looked.local.push(local);
    }
    // What stays in the title's folder and in the season's whatever is changed.
    let seen = places
        .iter()
        .filter(|p| p.season.is_none() || p.season == season)
        .flat_map(|p| &p.entries)
        .filter(|e| e.kind != EntryKind::Folder || !show)
        .count();
    looked.view.others = seen.saturating_sub(listed);
    looked.folder = Some(folder);
    Ok(looked)
}

fn its_episodes(f: &FileRow) -> impl Iterator<Item = (i32, i32)> + '_ {
    f.season
        .into_iter()
        .flat_map(|s| f.episodes.iter().map(move |e| (s, *e)))
}

/// The place of one file in a library: a movie's cut, or episodes, and the path something was put
/// at, in the title's folder or a season's.
pub(super) struct Slot<'a> {
    pub library: &'a str,
    /// None: a movie.
    pub season: Option<i32>,
    pub episodes: &'a [i32],
    pub edition: Option<&'a str>,
    pub path: &'a str,
}

const NO_LIBRARY: &str = "The file is in no folder of this library";
const SEVERAL_FILES: &str = "The folder has several files of it. Keep one, then try again.";
const OTHER_EPISODES: &str = "The library's file also holds other episodes";

/// The file that fills a place now, whatever another tool made of the one put there: the one at its
/// path, else the only one of that cut or those episodes in the same folder. `Ok(None)`: there is
/// none. `Err`: why nobody can tell. It reads the disk alone: a file comes back whether or not the
/// catalog still knows its title.
pub(super) async fn stands(
    deps: &ImportDeps,
    slot: &Slot<'_>,
) -> Result<Result<Option<Standing>, String>, sqlx::Error> {
    let library = {
        let mut conn = deps.pool.acquire().await?;
        defined::read(&mut conn, slot.library).await?
    };
    let root = library.and_then(|l| root_above(&l, slot.path));
    let Some(root) = root else {
        return Ok(Err(NO_LIBRARY.to_string()));
    };
    let below = slot.path[root.len() + 1..].to_string();
    let (folder, file) = below.rsplit_once('/').unwrap_or(("", &below));
    let listed = {
        let (root, folder) = (root.clone(), folder.to_string());
        blocking(move || tree::held::list(Path::new(&root), &folder, examine::ENTRIES)).await
    };
    let Ok(Ok(entries)) = listed else {
        return Ok(Err(name::UNAVAILABLE.to_string()));
    };
    let entries = entries.unwrap_or_default();
    let videos: Vec<&str> = entries
        .iter()
        .filter(|e| video(e))
        .map(|e| e.relative.as_str())
        .collect();
    let name = match fills(&videos, file, slot, &deps.editions) {
        Ok(Some(name)) => name,
        Ok(None) => return Ok(Ok(None)),
        Err(why) => return Ok(Err(why.to_string())),
    };
    let below = join(folder, name);
    let read = blocking(move || {
        let file = tree::held::open(Path::new(&root), &below).ok()?;
        Some(Standing {
            path: PathBuf::from(format!("{root}/{below}")),
            bytes: file.metadata().ok()?.len(),
            print: sampled_print(&file).ok()?,
        })
    })
    .await
    .ok()
    .flatten();
    Ok(read.map(Some).ok_or_else(|| name::UNAVAILABLE.to_string()))
}

/// Which of a folder's videos fills a place where `file` was put.
fn fills<'a>(
    videos: &[&'a str],
    file: &str,
    slot: &Slot<'_>,
    editions: &EditionList,
) -> Result<Option<&'a str>, &'static str> {
    let holds = |name: &str| match slot.season {
        None => {
            let cut = editions.read_file(name);
            // A plain file is of the default cut, by its name too.
            slot.edition
                .map_or(!cut.marked, |edition| cut.label == edition)
        }
        Some(season) => {
            let (its, episodes) = decide::slot_of(name);
            its.is_none_or(|s| s == season) && episodes.iter().any(|e| slot.episodes.contains(e))
        }
    };
    let there: Vec<&str> = match videos.iter().find(|v| **v == file) {
        Some(same) => vec![same],
        None => videos.iter().copied().filter(|v| holds(v)).collect(),
    };
    let one = match there.as_slice() {
        [] => return Ok(None),
        [one] => *one,
        _ => return Err(SEVERAL_FILES),
    };
    let more = |e: &i32| !slot.episodes.contains(e);
    if slot.season.is_some() && decide::slot_of(one).1.iter().any(more) {
        return Err(OTHER_EPISODES);
    }
    Ok(Some(one))
}

// The change ---------------------------------------------------------------------------------------

/// What the owner confirms.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileChangeAsk {
    /// `movie` or `show`.
    pub kind: String,
    pub tmdb: i64,
    /// The season that was reviewed.
    #[serde(default)]
    pub season: Option<i32>,
    /// `rename`, `delete`, or `move` for the title's folder with everything in it.
    pub action: String,
    /// 1 to 500 files of the review. None for a move.
    #[serde(default)]
    pub files: Vec<ReviewedFile>,
    /// Of a move: the title's folder as the review gave it, and one of the review's `folders`.
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// After a deletion, stop looking for what the library no longer holds.
    #[serde(default)]
    pub stop_looking: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewedFile {
    /// The file's `path` and its `review`, as the review gave them.
    pub path: String,
    pub review: String,
    /// Of a rename: the edition the owner gives a movie's file, as the review was asked with it.
    #[serde(default)]
    pub edition: Option<String>,
    /// Of a rename: the episodes the owner says a show's file holds, as the review was asked with them.
    #[serde(default)]
    pub episodes: Option<EpisodeSpan>,
}

/// An edition by its key and the words it is named by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditionName {
    pub key: String,
    pub label: String,
}

impl EditionName {
    fn of(key: impl Into<String>, label: impl Into<String>) -> EditionName {
        EditionName {
            key: key.into(),
            label: label.into(),
        }
    }
}

/// The edition of a movie's file, corrected by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditionChange {
    /// What the file was taken for.
    pub from: EditionName,
    pub to: EditionName,
}

/// A file as a change records it. Of a move: the title's folder, by its full path.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    pub name: String,
    /// Its new name. None: it was deleted.
    pub to: Option<String>,
    pub size: i64,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    /// The edition the owner gave it with this change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrected: Option<EditionChange>,
    /// The files that went with it, by name.
    pub companions: Vec<String>,
}

/// A movie (no season) or an episode a change stops looking for, and its choice before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Scope {
    season: Option<i32>,
    episode: Option<i32>,
    tmdb: Option<i64>,
    #[serde(default)]
    before: Option<bool>,
}

/// One set the worker moves.
struct Set {
    change: FileChange,
    files: Vec<ChangedFile>,
    stop: Vec<Scope>,
    bytes: i64,
}

fn no_access(action: &str) -> AppError {
    let what = match action {
        DELETE => "delete a library's files",
        MOVE => "move a title's folder",
        _ => "rename a library's files",
    };
    AppError::Forbidden(format!(
        "In Settings, open Integrations and allow the placement worker to {what}."
    ))
}

/// Rename or delete the files the owner reviewed, or move the title's folder. The worker moves
/// each set together; a title's many files can take several. Answers the changes queued, by id.
pub async fn ask(
    deps: &ImportDeps,
    library: &str,
    ask: FileChangeAsk,
    actor: &str,
) -> AppResult<Vec<String>> {
    let kind = match ask.kind.as_str() {
        "movie" => TitleKind::Movie,
        "show" => TitleKind::Show,
        _ => return Err(AppError::bad_request("Choose a movie or a show.")),
    };
    let delete = match ask.action.as_str() {
        RENAME => false,
        DELETE => true,
        MOVE => return Ok(vec![folder::ask(deps, library, kind, &ask, actor).await?]),
        _ => return Err(AppError::bad_request("Choose rename, delete or move.")),
    };
    if ask.folder.is_some() || ask.to.is_some() {
        return Err(AppError::bad_request("Only a move names folders."));
    }
    let named: HashMap<&str, &str> = ask
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.review.as_str()))
        .collect();
    if named.is_empty() || ask.files.len() > FILES || named.len() != ask.files.len() {
        return Err(AppError::bad_request("Choose 1 to 500 files, each once."));
    }
    let renames = (!delete).then_some(actor);
    let mut given = Given::default();
    for f in &ask.files {
        if delete && (f.edition.is_some() || f.episodes.is_some()) {
            return Err(AppError::bad_request(
                "Only a rename gives an edition or episodes.",
            ));
        }
        if let Some(edition) = &f.edition {
            given.edition(deps, kind, &f.path, edition)?;
        }
        if let Some(span) = f.episodes {
            given.holds(kind, &f.path, span)?;
        }
    }
    let season = ask.season;
    let looked = look(deps, library, kind, ask.tmdb, season, &given, renames).await?;
    if !(if delete {
        looked.view.can_delete
    } else {
        looked.view.can_rename
    }) {
        return Err(no_access(&ask.action));
    }
    let changed = || AppError::bad_request(CHANGED);
    let folder = looked.folder.as_ref().ok_or_else(changed)?;
    let picked: Vec<usize> = (0..looked.view.files.len())
        .filter(|i| {
            let f = &looked.view.files[*i];
            named.get(f.path.as_str()) == Some(&f.review.as_str())
        })
        .collect();
    if picked.len() != named.len() {
        return Err(changed());
    }
    for i in &picked {
        let f = &looked.view.files[*i];
        let why = if delete {
            f.kept.clone()
        } else {
            (f.status != "changed").then(|| f.reason.clone().unwrap_or_else(|| CHANGED.into()))
        };
        if let Some(why) = why {
            return Err(AppError::bad_request(format!("{}: {why}", f.name)));
        }
    }
    let stop = if delete && ask.stop_looking {
        no_longer_held(deps, &looked, &picked).await
    } else {
        HashMap::new()
    };
    // A file whose name stays gets its edition here; the worker has nothing to move.
    let (moved, kept): (Vec<usize>, Vec<usize>) = picked
        .iter()
        .copied()
        .partition(|i| delete || looked.local[*i].iter().any(|l| l.to.is_some()));
    let sets = sets(&looked, folder, &moved, delete, stop).await?;
    let mut tx = deps.journal.begin(&deps.pool).await?;
    // Read again behind the journal's lock, where imports and other changes are queued too.
    let now = catalog::library_for_change(tx.conn(), library).await?;
    let blocks = Blocks::read(tx.conn(), deps, library, kind.as_str(), ask.tmdb).await?;
    if blocks.under_way {
        return Err(AppError::bad_request(UNDER_WAY));
    }
    if now.is_none_or(|l| l.archived || l.revision != looked.library.revision)
        || picked.iter().any(|i| {
            let f = &looked.view.files[*i];
            let mut row = FileRow::listed(0, &f.name, &f.path, "video", f.size);
            row.season = f.season;
            row.episodes = f.episodes.clone();
            blocks.why(delete, &f.path, &row).is_some()
        })
    {
        return Err(changed());
    }
    let mut queued = Vec::with_capacity(sets.len());
    for set in sets {
        let id = set.change.id.to_string();
        let act = NewAct {
            integration: PLACEMENT.into(),
            kind: PLACEMENT.into(),
            action: if delete { DELETE_FILES } else { RENAME_FILES }.into(),
            key: format!("files:{id}"),
            ask: None,
            open_key: None,
            request: request(&looked, &set, &ask.action),
            subject: Some((SUBJECT.to_string(), id.clone())),
            actor: actor.into(),
            caused_by: None,
        };
        let act = match deps.outbox.enqueue(&mut tx, act).await {
            Ok(Enqueued::New(a) | Enqueued::Same(a) | Enqueued::Open(a)) => a.id,
            Err(EnqueueError::Mismatch(_)) => return Err(changed()),
            Err(EnqueueError::Db(e)) => return Err(e.into()),
        };
        sqlx::query(
            "INSERT INTO native_file_changes(id,act_id,library_id,kind,tmdb_id,title,action,files,
                bytes,change,stop,asked_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        )
        .bind(&id)
        .bind(act)
        .bind(library)
        .bind(kind.as_str())
        .bind(ask.tmdb)
        .bind(&looked.view.title)
        .bind(&ask.action)
        .bind(json!(set.files))
        .bind(set.bytes)
        .bind(json!(set.change))
        .bind(json!(set.stop))
        .bind(actor)
        .execute(tx.conn())
        .await?;
        queued.push(id);
    }
    let files: Vec<ChangedFile> = kept.iter().map(|i| looked.changed(*i, delete)).collect();
    if !files.is_empty() {
        let ids = catalog::titles_by_tmdb(tx.conn(), kind.as_str(), ask.tmdb).await?;
        let of = Corrects {
            library: &looked.library,
            tmdb: ask.tmdb,
            title: &looked.view.title,
            title_id: ids.first().copied().filter(|_| ids.len() == 1),
            actor,
        };
        let events = correct(tx.conn(), deps, &of, &files, false).await?;
        let look: BTreeSet<String> = looked.view.folder.iter().cloned().collect();
        let key = format!("editions:{}", Uuid::new_v4());
        let named = (key.as_str(), of.title, of.title_id);
        server::look_in(deps, &mut tx, &looked.library, named, &look).await?;
        tx.append(events).await?;
    }
    tx.commit().await?;
    Ok(queued)
}

impl Looked {
    /// A picked file as its change records it.
    fn changed(&self, i: usize, delete: bool) -> ChangedFile {
        let f = &self.view.files[i];
        ChangedFile {
            name: f.name.clone(),
            to: f.proposed.clone().filter(|_| !delete),
            size: f.size,
            season: f.season,
            episodes: f.episodes.clone(),
            edition: f.edition.clone(),
            corrected: self.corrected.get(&f.path).cloned().filter(|_| !delete),
            companions: f.companions.iter().map(|c| c.name.clone()).collect(),
        }
    }
}

/// The movie whose files' editions are corrected.
struct Corrects<'a> {
    library: &'a DefinedLibrary,
    tmdb: i64,
    title: &'a str,
    title_id: Option<i64>,
    actor: &'a str,
}

/// Keep the editions given by hand with the files' records, or take them back, and let the
/// editions the library wants follow. The files' names are what they are after the change.
async fn correct(
    conn: &mut PgConnection,
    deps: &ImportDeps,
    of: &Corrects<'_>,
    files: &[ChangedFile],
    undo: bool,
) -> Result<Vec<NewEvent>, sqlx::Error> {
    let mut events = Vec::new();
    let standard = &deps.editions.default_edition().key;
    for f in files {
        let Some(change) = &f.corrected else { continue };
        let (from, to) = if undo {
            (&change.to, &change.from)
        } else {
            (&change.from, &change.to)
        };
        let now = f.to.as_ref().filter(|_| !undo).unwrap_or(&f.name);
        if let Some(title) = of.title_id.filter(|_| !undo) {
            file_releases::set_edition(&mut *conn, title, now, Some(&to.label)).await?;
        }
        let cut = Cut::of(&to.key, &to.label);
        // The catalog still has the file under the name it had.
        let had = if undo {
            f.to.as_ref().unwrap_or(&f.name)
        } else {
            &f.name
        };
        let was = (had.as_str(), from.key.as_str());
        let library = &of.library.id;
        let wanted =
            cuts::corrected(&mut *conn, library, of.tmdb, was, &cut, standard, of.actor).await?;
        let (before, after) = wanted.map_or((None, None), |(b, a)| (Some(b), Some(a)));
        events.push(event(
            "file_edition_changed",
            "title",
            of.title_id
                .map_or_else(|| format!("movie-{}", of.tmdb), |id| id.to_string()),
            of.actor,
            json!({
                "title_id": of.title_id, "kind": "movie", "tmdb_id": of.tmdb, "title": of.title,
                "library": library, "file": now, "from": from, "to": to,
                "wanted_before": before, "wanted_after": after,
            }),
        ));
    }
    Ok(events)
}

fn request(looked: &Looked, set: &Set, action: &str) -> Value {
    json!({
        "change": set.change, "of": action, "library": looked.library.id, "kind": looked.view.kind,
        "tmdb_id": looked.view.tmdb, "title": looked.view.title,
        "files": set.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
    })
}

/// The movie, or the episodes, the library looks for and holds no more once the picked files are
/// gone, by the picked file each goes with last.
async fn no_longer_held(
    deps: &ImportDeps,
    looked: &Looked,
    picked: &[usize],
) -> HashMap<usize, Vec<Scope>> {
    let files = &looked.view.files;
    let stays = |i: &usize| !picked.contains(i);
    let mut out: HashMap<usize, Vec<Scope>> = HashMap::new();
    if looked.view.kind == "movie" {
        if looked.chosen.title == Some(true)
            && !(0..files.len()).any(|i| stays(&i))
            && let Some(last) = picked.last()
        {
            let movie = Scope {
                season: None,
                episode: None,
                tmdb: None,
                before: None,
            };
            out.insert(*last, vec![movie]);
        }
        return out;
    }
    let slots = |i: usize| {
        let f = &files[i];
        f.season
            .into_iter()
            .flat_map(move |s| f.episodes.iter().map(move |e| (s, *e)))
    };
    let held: HashSet<(i32, i32)> = (0..files.len()).filter(stays).flat_map(slots).collect();
    let gone: HashMap<(i32, i32), usize> = picked
        .iter()
        .flat_map(|i| slots(*i).map(move |slot| (slot, *i)))
        .filter(|(slot, _)| !held.contains(slot) && looked.chosen.episode(slot.0, slot.1))
        .collect();
    // The episodes' own ids keep the choice with the episode when the season is numbered anew.
    let ids: HashMap<i32, i64> = match looked.view.season {
        Some(n) if !gone.is_empty() => deps
            .metadata
            .records(&deps.pool)
            .season(looked.view.tmdb, n)
            .await
            .map(|r| {
                r.episodes
                    .into_iter()
                    .filter_map(|e| Some((e.number, e.tmdb_episode_id?)))
                    .collect()
            })
            .unwrap_or_default(),
        _ => HashMap::new(),
    };
    for ((season, episode), i) in gone {
        out.entry(i).or_default().push(Scope {
            season: Some(season),
            episode: Some(episode),
            tmdb: ids.get(&episode).copied(),
            before: None,
        });
    }
    out
}

/// The picked files as sets the worker's protocol carries, a video and its companions together,
/// each file read once more: its version is the review's, and its print goes to the worker.
async fn sets(
    looked: &Looked,
    folder: &Folder,
    picked: &[usize],
    delete: bool,
    mut stop: HashMap<usize, Vec<Scope>>,
) -> AppResult<Vec<Set>> {
    let mut out: Vec<Set> = Vec::new();
    for i in picked {
        let f = &looked.view.files[*i];
        let root = folder.root.clone();
        let read: Vec<(String, Option<String>, String, i64)> = looked.local[*i]
            .iter()
            .filter(|l| delete || l.to.is_some())
            .map(|l| (l.from.clone(), l.to.clone(), l.version.clone(), l.size))
            .collect();
        let moved = blocking(move || {
            read.into_iter()
                .map(|(from, to, version, size)| {
                    let file = tree::held::open(Path::new(&root), &from).ok()?;
                    if examine::version(&file.metadata().ok()?) != version {
                        return None;
                    }
                    let full = |below: &str| PathBuf::from(format!("{root}/{below}"));
                    Some(Moved {
                        from: full(&from),
                        to: to.as_deref().filter(|_| !delete).map(full),
                        bytes: u64::try_from(size).ok()?,
                        print: sampled_print(&file).ok()?,
                    })
                })
                .collect::<Option<Vec<Moved>>>()
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| AppError::bad_request(CHANGED))?;
        if moved.len() > CHANGE_FILES {
            return Err(AppError::bad_request(format!(
                "{}: too many files carry its name.",
                f.name
            )));
        }
        // The folders that go once nothing is in them: the season's and the title's.
        let folders = match looked.local[*i][0].from.rsplit_once('/') {
            _ if !delete => 0,
            Some((parent, _)) if parent == folder.below => 1,
            _ => 2,
        };
        let bytes: i64 = looked.local[*i].iter().map(|l| l.size).sum();
        let shown = looked.changed(*i, delete);
        let stop = stop.remove(i).unwrap_or_default();
        if let Some(last) = out.last_mut().filter(|s| s.change.folders == folders) {
            last.change.files.extend(moved.iter().cloned());
            if last.change.fits() {
                last.files.push(shown);
                last.stop.extend(stop);
                last.bytes += bytes;
                continue;
            }
            let keep = last.change.files.len() - moved.len();
            last.change.files.truncate(keep);
        }
        let change = FileChange {
            id: Uuid::new_v4(),
            files: moved,
            folders,
            folder: None,
        };
        if !change.fits() {
            return Err(AppError::bad_request(format!(
                "{}: too many files carry its name.",
                f.name
            )));
        }
        out.push(Set {
            change,
            files: vec![shown],
            stop,
            bytes,
        });
    }
    Ok(out)
}

// The way back -------------------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    library_id: String,
    kind: String,
    tmdb_id: i64,
    title: String,
    action: String,
    #[sqlx(json)]
    files: Vec<ChangedFile>,
    bytes: i64,
    #[sqlx(json)]
    change: FileChange,
    #[sqlx(json)]
    stop: Vec<Scope>,
    #[sqlx(json)]
    stopped: Vec<Scope>,
    asked_by: String,
    /// It follows a replacement that a processing run made. None: it follows none.
    processed: Option<bool>,
}

impl Row {
    fn of(&self) -> folder::Of<'_> {
        folder::Of {
            library: &self.library_id,
            kind: &self.kind,
            tmdb: self.tmdb_id,
        }
    }
}

/// A path in the title's folder as a change left it, or the folder itself after its move.
fn stood(change: &FileChange) -> String {
    let path = match &change.folder {
        Some(folder) => Some(&folder.to),
        None => change.files.first().map(|f| &f.from),
    };
    path.map(|p| p.display().to_string()).unwrap_or_default()
}

const ROW: &str = "c.id,c.library_id,c.kind,c.tmdb_id,c.title,c.action,c.files,c.bytes,c.change,
    c.stop,c.stopped,c.asked_by,
    (SELECT r.import_id IS NULL FROM native_replacements r WHERE r.act_id=c.replacement) AS processed";

/// The owner takes a rename or a deletion back. The worker checks every file again before it moves
/// one. Queued once: a second ask while the first is open changes nothing.
pub async fn restore(deps: &ImportDeps, id: &str, actor: &str) -> AppResult<()> {
    // What followed a replacement comes back with the original, not by itself.
    let action: String =
        sqlx::query_scalar("SELECT action FROM native_file_changes WHERE id=$1 AND action<>$2")
            .bind(id)
            .bind(follow::FOLLOW)
            .fetch_optional(&deps.pool)
            .await?
            .ok_or_else(missing)?;
    deps.access.refresh_actions(&deps.pool, PLACEMENT).await?;
    if deps.socket.is_none() || !deps.access.allows(PLACEMENT, switch(&action)) {
        return Err(no_access(&action));
    }
    let mut tx = deps.journal.begin(&deps.pool).await?;
    ask_back(deps, &mut tx, id, actor).await?;
    tx.commit().await?;
    Ok(())
}

fn missing() -> AppError {
    AppError::not_found("This change does not exist.")
}

/// Queue the way back of one change.
async fn ask_back(deps: &ImportDeps, tx: &mut JournalTx, id: &str, actor: &str) -> AppResult<()> {
    let (done, undone, purged, asked): (Option<DateTime<Utc>>, bool, bool, Option<String>) =
        sqlx::query_as(
            "SELECT c.done_at,c.undone_at IS NOT NULL,c.purged_at IS NOT NULL,
            (SELECT state FROM acts WHERE id=c.undo_act_id)
         FROM native_file_changes c WHERE c.id=$1 FOR UPDATE OF c",
        )
        .bind(id)
        .fetch_optional(tx.conn())
        .await?
        .ok_or_else(missing)?;
    let done = done.ok_or_else(|| AppError::bad_request("This change was not made."))?;
    if undone {
        return Err(AppError::bad_request("The files are back already."));
    }
    if purged {
        return Err(AppError::bad_request("The deleted files were removed."));
    }
    if asked.is_some_and(|state| !["failed", "cancelled"].contains(&state.as_str())) {
        return Ok(());
    }
    let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROW} FROM native_file_changes c WHERE c.id=$1"
    )))
    .bind(id)
    .fetch_one(tx.conn())
    .await?;
    let of = row.of();
    let stood = stood(&row.change);
    let kept = match folder::in_the_way(tx.conn(), of, &stood, done).await? {
        None if row.action == MOVE => folder::busy(tx.conn(), of, &stood).await?,
        kept => kept,
    };
    if let Some(why) = kept {
        return Err(AppError::bad_request(why));
    }
    let tries: i64 =
        sqlx::query_scalar("SELECT count(*) FROM acts WHERE action=$1 AND subject_id=$2")
            .bind(UNDO_FILES)
            .bind(id)
            .fetch_one(tx.conn())
            .await?;
    let act = NewAct {
        integration: PLACEMENT.into(),
        kind: PLACEMENT.into(),
        action: UNDO_FILES.into(),
        key: format!("files:{id}:undo:{}", tries + 1),
        ask: None,
        open_key: None,
        request: json!({
            "change": row.change, "of": row.action, "library": row.library_id, "kind": row.kind,
            "tmdb_id": row.tmdb_id, "title": row.title, "processed": row.processed,
            "files": row.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
        }),
        subject: Some((SUBJECT.to_string(), id.to_string())),
        actor: actor.into(),
        caused_by: None,
    };
    let asked = match deps.outbox.enqueue(tx, act).await {
        Ok(Enqueued::New(a) | Enqueued::Same(a) | Enqueued::Open(a)) => a.id,
        Err(EnqueueError::Mismatch(_)) => return Err(AppError::bad_request(UNDER_WAY)),
        Err(EnqueueError::Db(e)) => return Err(e.into()),
    };
    sqlx::query("UPDATE native_file_changes SET undo_act_id=$2,kept_why=NULL WHERE id=$1")
        .bind(id)
        .bind(asked)
        .execute(tx.conn())
        .await?;
    Ok(())
}

// After a change -----------------------------------------------------------------------------------

/// What the worker finished since, the moves flows asked for, what stands beside a replaced file,
/// and the files set aside whose days have passed.
pub(super) async fn pass(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    let mut touched = Touched::new();
    for (undo, due) in [
        (false, "c.done_at IS NULL AND a.id=c.act_id"),
        (true, "c.undone_at IS NULL AND a.id=c.undo_act_id"),
    ] {
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {ROW} FROM native_file_changes c JOIN acts a ON {due}
             WHERE a.state='confirmed' ORDER BY a.id LIMIT 20"
        )))
        .fetch_all(&deps.pool)
        .await?;
        for row in rows {
            let of_library = touched.entry(row.library_id.clone()).or_default();
            of_library.extend(paths(&row.change));
            finish(deps, row, undo).await?;
        }
    }
    folder::wanted(deps).await?;
    let still = crate::core::hold::held(&deps.pool).await?.is_some() || deps.socket.is_none();
    if !still {
        follow::pass(deps, &mut touched).await?;
    }
    read_again(deps, touched).await;
    if still { Ok(()) } else { purge(deps).await }
}

/// The paths of each library a pass found changed: where a file was, and where it is now.
type Touched = BTreeMap<String, Vec<String>>;

fn paths(change: &FileChange) -> Vec<String> {
    let files = change
        .files
        .iter()
        .flat_map(|f| [Some(&f.from), f.to.as_ref()]);
    let folders = change.folder.iter().flat_map(|f| [&f.from, &f.to]);
    files
        .flatten()
        .chain(folders)
        .map(|p| p.display().to_string())
        .collect()
}

/// Read the folders of what just changed, so no page shows a name that is gone until the library's
/// next reading. What cannot be read now waits for that one.
async fn read_again(deps: &ImportDeps, touched: Touched) {
    let Some(reader) = deps.reader() else {
        return;
    };
    for (library, files) in touched {
        if let Err(e) = reading::read_files(&reader, &library, &files).await {
            tracing::warn!(error = %e, library, "changed files were not read again");
        }
    }
}

/// The folders to look at: each file's own, or the nearest above it that is still there. Of a
/// move, both places.
async fn folders(library: &DefinedLibrary, change: &FileChange) -> BTreeSet<String> {
    let mut parents: BTreeSet<PathBuf> = change
        .files
        .iter()
        .filter_map(|f| f.from.parent().map(Path::to_path_buf))
        .collect();
    if let Some(folder) = &change.folder {
        parents.extend([folder.from.clone(), folder.to.clone()]);
    }
    let tops: Vec<PathBuf> = library
        .definition
        .destinations
        .iter()
        .map(|d| super::destination_path(d).into())
        .collect();
    blocking(move || {
        parents
            .into_iter()
            .filter_map(|parent| {
                parent
                    .ancestors()
                    .find(|a| a.is_dir() || tops.iter().any(|t| t == a))
                    .map(|a| a.display().to_string())
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// One finished change, or its way back: recorded, what is looked for changed with it, Plex asked
/// to look, and the title read again.
async fn finish(deps: &ImportDeps, row: Row, undo: bool) -> Result<(), sqlx::Error> {
    let library = {
        let mut conn = deps.pool.acquire().await?;
        defined::read(&mut conn, &row.library_id).await?
    };
    let look = match &library {
        Some(library) => folders(library, &row.change).await,
        None => BTreeSet::new(),
    };
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let fresh = sqlx::query(if undo {
        "UPDATE native_file_changes SET undone_at=now() WHERE id=$1 AND undone_at IS NULL"
    } else {
        "UPDATE native_file_changes SET done_at=now() WHERE id=$1 AND done_at IS NULL"
    })
    .bind(&row.id)
    .execute(tx.conn())
    .await?
    .rows_affected();
    if fresh == 0 {
        return Ok(());
    }
    subtitles::moved(tx.conn(), &row.id, &row.change, undo).await?;
    let follows = row.action == follow::FOLLOW;
    if follows && !undo {
        follow::done(tx.conn(), &row.change).await?;
    }
    let ids = catalog::titles_by_tmdb(tx.conn(), &row.kind, row.tmdb_id).await?;
    let title_id = ids.first().copied().filter(|_| ids.len() == 1);
    let subject = title_id.map_or_else(
        || format!("{}-{}", row.kind, row.tmdb_id),
        |id| id.to_string(),
    );
    if let Some(title) = title_id.filter(|_| row.action != MOVE) {
        for f in &row.files {
            let Some(to) = &f.to else { continue };
            let (from, to) = if undo { (to, &f.name) } else { (&f.name, to) };
            // What the owner gave the file before this change comes back with its name.
            let given = file_releases::edition_set(tx.conn(), title, to).await?;
            file_releases::renamed(tx.conn(), title, from, to).await?;
            if undo && f.corrected.is_some() {
                file_releases::set_edition(tx.conn(), title, to, given.as_deref()).await?;
            }
        }
    }
    let library_name = library.as_ref().map(|l| {
        let name = l.definition.choices.display_name.clone();
        name.unwrap_or_else(|| l.id.clone())
    });
    let mut events = Vec::new();
    if let Some(library) = &library {
        let of = Corrects {
            library,
            tmdb: row.tmdb_id,
            title: &row.title,
            title_id,
            actor: &row.asked_by,
        };
        events.extend(correct(tx.conn(), deps, &of, &row.files, undo).await?);
    }
    for (scope, before, after) in looked_for(tx.conn(), &row, undo).await? {
        events.push(event(
            "monitoring_changed",
            "title",
            &subject,
            &row.asked_by,
            json!({
                "title_id": title_id, "kind": row.kind, "tmdb_id": row.tmdb_id, "title": row.title,
                "library": row.library_id, "library_name": library_name, "season": scope.season,
                "episode": scope.episode,
                "episodes": scope.episode.map(|e| vec![e]).unwrap_or_default(),
                "before": before, "after": after, "replaced": [],
            }),
        ));
    }
    schedule::title_due(tx.conn(), &row.library_id, row.tmdb_id).await?;
    if let Some(library) = &library {
        let key = format!("files:{}{}", row.id, if undo { ":undo" } else { "" });
        server::look_in(deps, &mut tx, library, (&key, &row.title, title_id), &look).await?;
    }
    // What followed a replacement is part of it: nobody asked for it by itself.
    if !follows {
        let kind = match (undo, row.action.as_str()) {
            (true, _) => "library_files_restored",
            (false, DELETE) => "library_files_deleted",
            (false, _) => "library_files_renamed",
        };
        events.push(event(
            kind,
            "title",
            &subject,
            &row.asked_by,
            body(&row, title_id, library_name.as_deref()),
        ));
    }
    tx.append(events).await?;
    tx.commit().await?;
    // A better file that waits was decided against the names before.
    let waiting: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM native_imports WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
           AND state='decided' AND wait_class=ANY($4)",
    )
    .bind(&row.library_id)
    .bind(&row.kind)
    .bind(row.tmdb_id)
    .bind(super::REPLACES.as_slice())
    .fetch_all(&deps.pool)
    .await?;
    for id in waiting {
        replacements::decide_again(deps, id).await?;
    }
    Ok(())
}

fn body(row: &Row, title_id: Option<i64>, library: Option<&str>) -> Value {
    json!({
        "change": row.id, "action": row.action, "title_id": title_id, "kind": row.kind,
        "tmdb_id": row.tmdb_id, "title": row.title, "library": row.library_id,
        "library_name": library, "bytes": row.bytes,
        "files": row.files.iter().map(|f| json!({"name": f.name, "to": f.to})).collect::<Vec<_>>(),
    })
}

/// Stop looking for what a deletion took, or look for it again once it is back: only choices still
/// as the deletion left them. Answers each changed scope with its choice before and after.
async fn looked_for(
    conn: &mut PgConnection,
    row: &Row,
    undo: bool,
) -> Result<Vec<(Scope, Option<bool>, bool)>, sqlx::Error> {
    let mut out = Vec::new();
    let chosen =
        Chosen::of(&catalog::title_choices(conn, &row.library_id, &row.kind, row.tmdb_id).await?);
    let own = |s: &Scope| match (s.season, s.episode) {
        (Some(n), Some(e)) => chosen.episodes.get(&(n, e)).copied(),
        _ => chosen.title,
    };
    for scope in if undo { &row.stopped } else { &row.stop } {
        let now = own(scope);
        let choice = |monitored| Choice {
            library: &row.library_id,
            kind: &row.kind,
            tmdb: row.tmdb_id,
            season: scope.season,
            episode: scope.episode,
            episode_tmdb_id: scope.tmdb,
            monitored,
        };
        if undo {
            if now != Some(false) {
                continue;
            }
            match scope.before {
                Some(before) => {
                    catalog::set_monitoring(conn, &choice(before), &row.asked_by).await?;
                }
                None => catalog::remove_choice(conn, &choice(false)).await?,
            }
            out.push((*scope, now, true));
        } else {
            let monitored = match (scope.season, scope.episode) {
                (Some(n), Some(e)) => chosen.episode(n, e),
                _ => chosen.title == Some(true),
            };
            if !monitored {
                continue;
            }
            catalog::set_monitoring(conn, &choice(false), &row.asked_by).await?;
            out.push((
                Scope {
                    before: now,
                    ..*scope
                },
                now,
                false,
            ));
        }
    }
    if !undo && !out.is_empty() {
        sqlx::query("UPDATE native_file_changes SET stopped=$2 WHERE id=$1")
            .bind(&row.id)
            .bind(json!(out.iter().map(|o| o.0).collect::<Vec<_>>()))
            .execute(conn)
            .await?;
    }
    Ok(out)
}

/// When a deleted file goes, as SQL over a change `c` and its library's schedule `s`.
pub const GOES_AT: &str = "greatest(c.done_at,s.keep_since)+make_interval(days=>s.keep_days)";
/// A way back asked for and not refused holds the removal.
const NOT_ASKED_BACK: &str = "(c.undo_act_id IS NULL
    OR EXISTS (SELECT FROM acts a WHERE a.id=c.undo_act_id AND a.state IN ('failed','cancelled')))";

/// Remove the deleted files whose days have passed, and what was kept with a replaced file once
/// that is removed. Those the worker refuses stay, with why.
async fn purge(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    let deletes = deps.access.allows(PLACEMENT, DELETE_FILES);
    let (imports, processed) = (
        replacements::may(&deps.access, false),
        replacements::may(&deps.access, true),
    );
    if !(deletes || imports || processed) {
        return Ok(());
    }
    for _ in 0..10 {
        // One at a time, each read just before it goes: a setting changed meanwhile counts.
        let due: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "UPDATE native_file_changes SET tried_at=now() WHERE id=(
                SELECT c.id FROM native_file_changes c
                JOIN native_search_schedules s ON s.library_id=c.library_id
                JOIN defined_libraries d ON d.id=c.library_id AND NOT d.archived
                     AND d.definition->'choices'->>'mode'='native'
                LEFT JOIN native_replacements r ON r.act_id=c.replacement
                WHERE c.done_at IS NOT NULL AND c.undone_at IS NULL
                  AND c.purged_at IS NULL AND c.kept_why IS NULL AND {NOT_ASKED_BACK}
                  AND CASE WHEN {kept} THEN r.released_at IS NOT NULL
                        AND CASE WHEN r.import_id IS NULL THEN $3 ELSE $2 END
                      ELSE c.action='delete' AND $1 AND s.keep_days IS NOT NULL
                        AND {GOES_AT}<=now() END
                  AND (c.tried_at IS NULL OR c.tried_at<now()-interval '1 hour')
                ORDER BY c.done_at LIMIT 1 FOR UPDATE OF c SKIP LOCKED)
             RETURNING id",
            kept = follow::KEPT
        )))
        .bind(deletes)
        .bind(imports)
        .bind(processed)
        .fetch_optional(&deps.pool)
        .await?;
        let Some(id) = due else {
            break;
        };
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {ROW} FROM native_file_changes c WHERE c.id=$1"
        )))
        .bind(&id)
        .fetch_one(&deps.pool)
        .await?;
        let change = row.change.clone();
        let answer = call(deps.socket.as_deref(), move |s| {
            wire::purge_change(s, &change)
        })
        .await;
        let (freed, why) = match answer {
            Ok(bytes) => (Some(i64::try_from(bytes).unwrap_or(i64::MAX)), None),
            Err(e) if e.kind() == ErrorKind::InvalidData => (None, Some(e.to_string())),
            Err(e) if e.kind() == ErrorKind::NotConnected => (
                None,
                Some("The placement worker has no record of this deletion".to_string()),
            ),
            Err(e) => {
                tracing::warn!(change = %id, error = %e, "deleted files were not removed");
                continue;
            }
        };
        let mut tx = deps.journal.begin(&deps.pool).await?;
        sqlx::query(
            "UPDATE native_file_changes SET purged_bytes=$2,kept_why=$3,
                purged_at=CASE WHEN $3::text IS NULL THEN now() END WHERE id=$1",
        )
        .bind(&id)
        .bind(freed)
        .bind(&why)
        .execute(tx.conn())
        .await?;
        if row.action == follow::FOLLOW {
            tx.commit().await?;
            continue;
        }
        let ids = catalog::titles_by_tmdb(tx.conn(), &row.kind, row.tmdb_id).await?;
        let title_id = ids.first().copied().filter(|_| ids.len() == 1);
        let mut said = body(&row, title_id, None);
        said["kept"] = json!(why);
        tx.append_one(event(
            "library_files_removed",
            "title",
            title_id.map_or_else(
                || format!("{}-{}", row.kind, row.tmdb_id),
                |id| id.to_string(),
            ),
            ACTOR,
            said,
        ))
        .await?;
        tx.commit().await?;
    }
    Ok(())
}

// The acts -----------------------------------------------------------------------------------------

/// The switch a change needs, and its way back with it.
fn switch(action: &str) -> &'static str {
    match action {
        DELETE => DELETE_FILES,
        MOVE => MOVE_FOLDERS,
        _ => RENAME_FILES,
    }
}

/// The delivery of the acts `rename-files`, `delete-files`, `move-folders` and `undo-files`, to the
/// placement worker on its socket.
struct Changing {
    deps: ImportDeps,
    access: Arc<AccessBook>,
    socket: Option<PathBuf>,
    sync: bool,
}

/// The outbox with the owner's changes of library files.
pub(super) fn with(acts: Outbox, deps: &ImportDeps, sync: bool) -> Outbox {
    let delivery: Arc<dyn Deliver> = Arc::new(Changing {
        deps: deps.clone(),
        access: deps.access.clone(),
        socket: deps.socket.clone(),
        sync,
    });
    [RENAME_FILES, DELETE_FILES, MOVE_FOLDERS, UNDO_FILES]
        .into_iter()
        .fold(acts, |acts, action| {
            acts.deliver(PLACEMENT, action, delivery.clone())
        })
}

fn asked(act: &Act) -> Option<FileChange> {
    serde_json::from_value(act.request["change"].clone()).ok()
}

fn of(act: &Act) -> &str {
    act.request["of"].as_str().unwrap_or(DELETE)
}

impl Changing {
    /// Whether the worker may make this change now. What follows a replacement goes with the switch
    /// that allowed the replacement.
    fn may(&self, act: &Act) -> bool {
        if of(act) == follow::FOLLOW {
            let processed = act.request["processed"].as_bool().unwrap_or(false);
            return replacements::may(&self.access, processed);
        }
        self.access.allows(PLACEMENT, switch(of(act)))
    }
}

#[async_trait]
impl Deliver for Changing {
    fn plan(&self, _act: &Act) -> Plan {
        place::PLAN
    }

    fn held(&self, _act: &Act) -> Option<Held> {
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        self.socket
            .is_none()
            .then(|| Held::new(super::NO_WORKER, UNAVAILABLE))
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    fn need<'a>(&self, _act: &'a Act) -> Need<'a> {
        Need::act(Area::Files, SINGULARR, "files")
    }

    // Only the worker's word settles it: no person does.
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
        let Some(change) = asked(act) else {
            return no("No file change", REFUSED);
        };
        let undo = act.action == UNDO_FILES;
        // The owner's switch as it is now, and the title's protection, held through the call.
        let locked = async {
            let mut tx = self.deps.pool.begin().await?;
            self.access.refresh_locked(&mut tx, PLACEMENT).await?;
            let protected = !undo
                && of(act) == DELETE
                && replacement_blocked(
                    &mut tx,
                    act.request["kind"].as_str().unwrap_or_default(),
                    act.request["tmdb_id"].as_i64().unwrap_or_default(),
                    self.deps.media.as_deref(),
                )
                .await?;
            Ok::<_, sqlx::Error>((tx, protected))
        };
        let Ok((_held, protected)) = locked.await else {
            return no("Cannot verify the placement settings", REFUSED);
        };
        if !self.may(act) {
            return no(super::READ_ONLY, ACCESS);
        }
        if protected {
            return no(decide::PROTECTED, REFUSED);
        }
        let answer = call(self.socket.as_deref(), move |s| {
            if undo {
                wire::undo_change(s, &change, true)
            } else {
                wire::change(s, &change, true)
            }
        });
        match answer.await {
            Ok(true) => Delivered::Answered(json!({"moved": true})),
            Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotConnected) => {
                no(&e.to_string(), REFUSED)
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                no(place::OFFLINE, place::UNREACHABLE)
            }
            Ok(false) | Err(_) => Delivered::Unknown {
                error: place::RECEIPT_PENDING.to_string(),
                result: None,
            },
        }
    }

    /// A read finishes one the worker began, and begins none.
    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let change = asked(act).ok_or("No file change")?;
        let undo = act.action == UNDO_FILES;
        let answer = call(self.socket.as_deref(), move |s| {
            if undo {
                wire::undo_change(s, &change, false)
            } else {
                wire::change(s, &change, false)
            }
        });
        match answer.await {
            Ok(true) => Ok(Confirmation::Done(json!({"moved": true}))),
            Ok(false) => Ok(Confirmation::NotYet),
            Err(e) if e.kind() == ErrorKind::NotConnected => Ok(Confirmation::Absent),
            Err(e) if e.kind() == ErrorKind::InvalidData => Ok(Confirmation::Failed(e.to_string())),
            Err(e) => Err(e.to_string()),
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut words: Map<String, Value> = ["kind", "tmdb_id", "title", "library", "files"]
            .into_iter()
            .filter_map(|key| Some((key.to_string(), act.request.get(key)?.clone())))
            .collect();
        let files = act.request["files"].as_array().map_or(0, Vec::len);
        let files = counted(files as i64, "file", "files");
        let label = match (act.action.as_str(), of(act)) {
            (UNDO_FILES, MOVE) => "Return of a folder".to_string(),
            (_, MOVE) => "Move of a folder".to_string(),
            (_, follow::FOLLOW) => "Files that go with a replaced one".to_string(),
            (UNDO_FILES, _) => format!("Restore of {files}"),
            (_, DELETE) => format!("Deletion of {files}"),
            _ => format!("Rename of {files}"),
        };
        words.insert("label".to_string(), json!(label));
        words
    }

    fn not_done(&self, _act: &Act) -> String {
        "Files not changed".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_belongs_to_the_one_video_whose_name_it_carries() {
        let videos = [
            "Film (1999).mkv",
            "Film (1999)-Extended.mkv",
            "Twin.mkv",
            "Twin.mp4",
        ];
        for (file, video) in [
            ("Film (1999).en.srt", Some("Film (1999).mkv")),
            ("Film (1999)-poster.jpg", Some("Film (1999).mkv")),
            ("Film (1999)-Extended.nfo", Some("Film (1999)-Extended.mkv")),
            ("Film (1999) notes.txt", None),
            ("Film.nfo", None),
            ("poster.jpg", None),
            ("Twin.en.srt", None),
        ] {
            assert_eq!(carried(file, &videos), video, "{file}");
        }
    }

    #[test]
    fn a_place_is_filled_by_its_own_file_or_the_only_one_like_it() {
        let editions = EditionList::shipped();
        let of = |season, episodes: &'static [i32], edition, file, videos: &[&'static str]| {
            let slot = Slot {
                library: "films",
                season,
                episodes,
                edition,
                path: file,
            };
            fills(videos, file, &slot, editions)
        };
        let film = |edition, videos: &[&'static str]| of(None, &[], edition, "Film.mkv", videos);
        assert_eq!(
            film(None, &["Film.mkv", "Film copy.mkv"]),
            Ok(Some("Film.mkv"))
        );
        assert_eq!(
            film(None, &["Film [x265].mkv"]),
            Ok(Some("Film [x265].mkv"))
        );
        assert_eq!(film(None, &[]), Ok(None));
        assert_eq!(film(None, &["A.mkv", "B.mkv"]), Err(SEVERAL_FILES));
        // Another cut is another movie file.
        let cut = "Film (1999) {edition-Director's Cut}.mkv";
        assert_eq!(film(None, &[cut]), Ok(None));
        assert_eq!(film(Some("Director's Cut"), &[cut, "B.mkv"]), Ok(Some(cut)));
        assert_eq!(film(Some("Theatrical"), &[cut, "B.mkv"]), Ok(Some("B.mkv")));

        let show = |videos: &[&'static str]| of(Some(1), &[2], None, "Show - S01E02.mkv", videos);
        assert_eq!(
            show(&["Show - S01E01.mkv", "Show - S01E02 [x265].mkv"]),
            Ok(Some("Show - S01E02 [x265].mkv"))
        );
        assert_eq!(show(&["Show - S01E01.mkv", "Show - S02E02.mkv"]), Ok(None));
        assert_eq!(show(&["Show - S01E02-E03.mkv"]), Err(OTHER_EPISODES));
        assert_eq!(
            show(&["Show - S01E02 a.mkv", "Show - S01E02 b.mkv"]),
            Err(SEVERAL_FILES)
        );
    }
}
