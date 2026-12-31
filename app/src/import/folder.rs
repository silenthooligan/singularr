//! Imports from a folder (#786): videos no download client brought, or that Singularr did not ask
//! for, from any folder it is given (`SINGULARR_NATIVE_IMPORT_ROOT`, and the completed downloads).
//!
//! The owner looks into a folder ([`look`]): its videos, by what their names say they are, each
//! group with the title the catalog or TMDB has for it. An import of some of them ([`start`]) takes
//! those files and the subtitles beside them, and leaves everything else in the folder alone. It
//! goes through the same steps as a download's. The owner says which title they are; what each file
//! is of it, its name says, or the owner in the match.

use super::examine::kind_of;
use super::model::{FOLDER, ImportRow};
use super::place;
use super::subtitles::names::stem;
use super::{ImportDeps, NO_WORKER, Wait, destination_path, ev, manual, mapped, store, within};
use crate::catalog::configuration::Mode;
use crate::catalog::defined::{ImportMode, LibraryDefinition};
use crate::catalog::model::TitleKind;
use crate::catalog::reading::names::{self, Says};
use crate::catalog::reading::{naming, walk};
use crate::core::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use serde_json::json;
use singularr_core::decision::title_key;
use singularr_platform::placement::Methods;
use singularr_platform::storage::tree::{self, EntryKind, Walked};
use sqlx::PgPool;
use sqlx::types::Json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::Instant;
use utoipa::ToSchema;

/// The entries of the folder itself, and those below it a look reads at most. One that holds more
/// shows its own files and its folders.
const TOP: usize = 50_000;
const BELOW: usize = 5_000;
const DEPTH: usize = 4;
/// The groups one look answers with.
const GROUPS: usize = 300;
/// How long a look asks TMDB.
const ASKING: Duration = Duration::from_secs(8);
/// The videos of one import.
const FILES: usize = 500;

const NOT_GIVEN: &str = "Singularr is not given this folder.";
const LIBRARY: &str = "This folder is a library's. Its files are in it already.";
const NOT_VIDEO: &str = "Choose video files.";
const OPEN: &str = "Another import of these files is open.";

pub const STILL_DOWNLOADING: &str = "Still downloading";
pub const IN_LIBRARY: &str = "In the library already";
pub const UNDER_WAY: &str = "Import under way";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
}

/// A video of a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderFile {
    pub path: String,
    pub name: String,
    pub size: i64,
    /// The episodes its name says.
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    /// It would be imported: the largest of its episode or edition, and nothing speaks against it.
    pub chosen: bool,
    /// `Still downloading`, `Import under way` or `In the library already`.
    pub note: Option<String>,
}

/// The videos of one movie, or of one season of a show, by their names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderGroup {
    /// `movie` or `show`.
    pub kind: String,
    /// The title found for it, else as the names say it.
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i64>,
    pub season: Option<i32>,
    /// Why no title was found.
    pub problem: Option<String>,
    /// The folder its files are in, below the one shown.
    pub folder: String,
    pub files: Vec<FolderFile>,
}

/// What a folder holds to import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderLook {
    /// None: the folders Singularr is given.
    pub path: Option<String>,
    /// The folder above, where it is given too.
    pub above: Option<String>,
    pub folders: Vec<FolderEntry>,
    pub groups: Vec<FolderGroup>,
    /// Not everything below is shown: a folder of it shows the rest.
    pub more: bool,
}

/// Where the owner's files came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Bluray,
    Dvd,
    Web,
    Tv,
}

impl Origin {
    fn as_str(self) -> &'static str {
        match self {
            Origin::Bluray => "bluray",
            Origin::Dvd => "dvd",
            Origin::Web => "web",
            Origin::Tv => "tv",
        }
    }
}

/// Videos of a folder to import, and what they are.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderAsk {
    /// The videos, by their full paths.
    pub files: Vec<String>,
    /// A library Singularr manages.
    pub library: String,
    pub tmdb_id: i64,
    /// A show's season; none for a movie.
    pub season: Option<i32>,
    /// How the files get into the library. Omit it for the library's own way.
    pub method: Option<ImportMode>,
    /// Import each file as what its name says it is, also one the quality profile refuses, where
    /// the library holds no file in its place. A file whose name leaves it open waits for the
    /// match, as every file does without this.
    #[serde(default)]
    pub by_names: bool,
    /// Where the files came from, for those whose names do not say. Omit it for what their folders'
    /// names say, else television, as Radarr and Sonarr have it.
    pub origin: Option<Origin>,
}

impl ImportRow {
    /// The files of its folder an import takes, by their full paths; none for a download's.
    pub(super) fn picks(&self) -> Vec<String> {
        let folder = self.content_path.as_deref().unwrap_or_default();
        self.picked
            .iter()
            .flatten()
            .map(|p| walk::under(folder, p))
            .collect()
    }
}

/// The folders of every library Singularr places files in.
async fn libraries(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let all: Vec<Json<LibraryDefinition>> =
        sqlx::query_scalar("SELECT definition FROM defined_libraries WHERE NOT archived")
            .fetch_all(pool)
            .await?;
    Ok(all
        .iter()
        .filter(|d| d.choices.mode == Mode::Native)
        .flat_map(|d| d.destinations.iter().map(destination_path))
        .collect())
}

/// A video found.
#[derive(Debug, Clone)]
struct Video {
    path: String,
    /// Below the folder Singularr is given.
    relative: String,
    size: i64,
    inode: Option<String>,
}

/// The folders in a folder, and the videos in it and below it. `true`: some are left out.
type Contents = (Vec<FolderEntry>, Vec<Video>, bool);

/// What the folder at `below` holds. None: no such folder.
fn read(root: &str, below: &str, held: &[String]) -> std::io::Result<Option<Contents>> {
    let at = Path::new(root);
    let Some(top) = tree::list(at, below, TOP)? else {
        return Ok(None);
    };
    let base = walk::under(root, below);
    let mine = |path: &str| !held.iter().any(|h| within(path, h));
    let folders = top
        .iter()
        .filter(|e| e.kind == EntryKind::Folder && !walk::hidden(&e.relative))
        .map(|e| FolderEntry {
            name: e.relative.clone(),
            path: walk::under(&base, &e.relative),
        })
        .filter(|f| mine(&f.path))
        .collect();
    let (entries, more) = match tree::walk(at, below, DEPTH, BELOW)? {
        Walked::Folder { entries, deeper } => (entries, deeper),
        _ => (top, true),
    };
    let videos = entries
        .into_iter()
        .filter(|e| e.kind == EntryKind::File && kind_of(&e.relative) == "video")
        .filter(|e| {
            let mut up = e.relative.split('/').rev().enumerate();
            up.all(|(up, part)| !walk::hidden(part) && (up == 0 || !walk::skipped(part)))
        })
        .map(|e| Video {
            path: walk::under(&base, &e.relative),
            relative: walk::under(below, &e.relative),
            size: i64::try_from(e.size).unwrap_or(i64::MAX),
            inode: e.inode.map(|(_, inode)| inode.to_string()),
        })
        .filter(|v| mine(&v.path))
        .collect();
    Ok(Some((folders, videos, more)))
}

/// What a video's own name and its folder's say, the most telling first.
struct Read {
    kind: TitleKind,
    said: Vec<Says>,
    episode: names::Episode,
}

fn told(relative: &str) -> Read {
    let own = stem(relative);
    let episode = names::episode(relative);
    let show = episode.season.is_some() || !episode.numbers.is_empty() || episode.aired.is_some();
    let unit = names::unit(relative, !show);
    let folder = (unit != relative).then(|| unit.rsplit('/').next().unwrap_or(&unit).to_string());
    let mut said = Vec::new();
    if show {
        // `03 - Name` names an episode, not its show.
        if names::episodic(own) {
            said.push(names::says(own));
        }
        said.extend(folder.as_deref().map(names::says_show));
    } else {
        said.push(names::says(own));
        said.extend(folder.as_deref().map(names::says));
        said.sort_by_key(|s| !s.movie());
    }
    said.retain(|s| s.id() || s.title.as_deref().is_some_and(|t| !title_key(t).is_empty()));
    Read {
        kind: if show {
            TitleKind::Show
        } else {
            TitleKind::Movie
        },
        said,
        episode,
    }
}

/// The videos by title, and by season for a show.
fn grouped(videos: Vec<Video>) -> Vec<(Read, Vec<(Video, names::Episode)>)> {
    let mut groups: BTreeMap<String, (Read, Vec<(Video, names::Episode)>)> = BTreeMap::new();
    for v in videos {
        let read = told(&v.relative);
        let name = match read.said.first() {
            Some(s) => format!(
                "{} {}",
                s.title.as_deref().map(title_key).unwrap_or_default(),
                s.year
                    .or_else(|| read.said.iter().find_map(|o| o.year))
                    .unwrap_or(0),
            ),
            None => v.relative.clone(),
        };
        let season = read
            .episode
            .season
            .map_or(String::new(), |n| format!("{n:04}"));
        let key = format!("{name}\0{}\0{season}", read.kind.as_str());
        let episode = read.episode.clone();
        groups
            .entry(key)
            .or_insert_with(|| (read, Vec::new()))
            .1
            .push((v, episode));
    }
    groups.into_values().collect()
}

/// The folder all of these lie in, below the folder Singularr is given.
fn common(relatives: &[&str]) -> String {
    let folders = |r: &str| -> Vec<String> {
        r.rsplit_once('/')
            .map(|(f, _)| f.split('/').map(str::to_string).collect())
            .unwrap_or_default()
    };
    let mut all = relatives.iter().map(|r| folders(r));
    let mut shared = all.next().unwrap_or_default();
    for other in all {
        let same = shared
            .iter()
            .zip(&other)
            .take_while(|(a, b)| a == b)
            .count();
        shared.truncate(same);
    }
    shared.join("/")
}

/// What stands against importing these files now, by path.
async fn notes(
    pool: &PgPool,
    videos: &[Video],
) -> Result<HashMap<String, &'static str>, sqlx::Error> {
    let paths: Vec<&str> = videos.iter().map(|v| v.path.as_str()).collect();
    let inodes: Vec<&str> = videos.iter().filter_map(|v| v.inode.as_deref()).collect();
    let mut out = HashMap::new();
    let held: Vec<(Option<String>, i64, Option<String>)> = sqlx::query_as(
        "SELECT inode, size_bytes, link FROM library_files
         WHERE inode = ANY($1) OR link = ANY($2)",
    )
    .bind(&inodes)
    .bind(&paths)
    .fetch_all(pool)
    .await?;
    let same: HashSet<(&str, i64)> = held
        .iter()
        .filter_map(|(inode, size, _)| Some((inode.as_deref()?, *size)))
        .collect();
    let linked: HashSet<&str> = held.iter().filter_map(|(_, _, l)| l.as_deref()).collect();
    for v in videos {
        if linked.contains(v.path.as_str())
            || v.inode
                .as_deref()
                .is_some_and(|i| same.contains(&(i, v.size)))
        {
            out.insert(v.path.clone(), IN_LIBRARY);
        }
    }
    for path in store::importing(pool, &paths).await? {
        out.insert(path, UNDER_WAY);
    }
    for path in store::unfinished(pool, &paths).await? {
        out.insert(path, STILL_DOWNLOADING);
    }
    Ok(out)
}

/// Of each episode, or of each edition of a movie, the largest file nothing speaks against.
fn choose(files: &mut [FolderFile]) {
    let mut order: Vec<usize> = (0..files.len())
        .filter(|i| files[*i].note.is_none())
        .collect();
    order.sort_by_key(|i| std::cmp::Reverse(files[*i].size));
    let mut taken: HashSet<String> = HashSet::new();
    for i in order {
        let f = &files[i];
        let of: Vec<String> = if f.episodes.is_empty() {
            vec![f.edition.clone().unwrap_or_default().to_lowercase()]
        } else {
            f.episodes.iter().map(i32::to_string).collect()
        };
        if of.iter().any(|k| taken.contains(k)) {
            continue;
        }
        taken.extend(of);
        files[i].chosen = true;
    }
}

/// What a folder holds to import; without a path, the folders Singularr is given.
pub async fn look(deps: &ImportDeps, path: Option<&str>, actor: &str) -> AppResult<FolderLook> {
    manual::owner(actor)?;
    let Some(path) = path
        .map(|p| p.trim_end_matches('/'))
        .filter(|p| !p.is_empty())
    else {
        let folders = deps.given.iter().map(|g| FolderEntry {
            name: g.clone(),
            path: g.clone(),
        });
        return Ok(FolderLook {
            path: None,
            above: None,
            folders: folders.collect(),
            groups: Vec::new(),
            more: false,
        });
    };
    let (root, below) = mapped(deps, Some(path)).ok_or_else(|| AppError::bad_request(NOT_GIVEN))?;
    let held = libraries(&deps.pool).await?;
    if held.iter().any(|h| within(path, h)) {
        return Err(AppError::bad_request(LIBRARY));
    }
    let above = (!below.is_empty())
        .then(|| path.rsplit_once('/').map(|(up, _)| up.to_string()))
        .flatten();
    let (folders, videos, mut more) =
        tokio::task::spawn_blocking(move || read(&root, &below, &held))
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
            .map_err(|e| {
                tracing::warn!(error = %e, "a folder to import from could not be read");
                AppError::bad_request("This folder cannot be read.")
            })?
            .ok_or_else(|| AppError::not_found("This folder is gone."))?;
    let notes = notes(&deps.pool, &videos).await?;
    let mut groups = grouped(videos);
    more |= groups.len() > GROUPS;
    groups.truncate(GROUPS);
    let until = Instant::now() + ASKING;
    let mut found: HashMap<usize, Result<naming::Suggested, &'static str>> = HashMap::new();
    for kind in [TitleKind::Movie, TitleKind::Show] {
        let of: Vec<usize> = (0..groups.len())
            .filter(|i| groups[*i].0.kind == kind)
            .collect();
        let said: Vec<Vec<Says>> = of.iter().map(|i| groups[*i].0.said.clone()).collect();
        let answers = naming::suggest(&deps.pool, &deps.metadata, kind, &said, until).await?;
        found.extend(of.into_iter().zip(answers));
    }
    let shown = groups
        .into_iter()
        .enumerate()
        .map(|(at, (read, videos))| {
            let (suggested, problem) = match found.remove(&at) {
                Some(Ok(s)) => (Some(s), None),
                Some(Err(why)) => (None, Some(why.to_string())),
                None => (None, None),
            };
            let relatives: Vec<&str> = videos.iter().map(|(v, _)| v.relative.as_str()).collect();
            let folder = common(&relatives);
            let mut files: Vec<FolderFile> = videos
                .iter()
                .map(|(v, episode)| FolderFile {
                    path: v.path.clone(),
                    name: v.path.rsplit('/').next().unwrap_or(&v.path).to_string(),
                    size: v.size,
                    episodes: episode.numbers.clone(),
                    edition: (read.kind == TitleKind::Movie)
                        .then(|| {
                            let read = deps.editions.read_file(stem(&v.relative));
                            read.marked.then_some(read.label)
                        })
                        .flatten(),
                    chosen: false,
                    note: notes.get(&v.path).map(|n| (*n).to_string()),
                })
                .collect();
            choose(&mut files);
            let says = read.said.first();
            FolderGroup {
                kind: read.kind.as_str().to_string(),
                title: suggested
                    .as_ref()
                    .map(|s| s.title.clone())
                    .or_else(|| says.and_then(|s| s.title.clone()))
                    .unwrap_or_else(|| files.first().map(|f| f.name.clone()).unwrap_or_default()),
                year: match &suggested {
                    Some(s) => s.year,
                    None => says.and_then(|s| s.year),
                },
                tmdb_id: suggested.map(|s| s.tmdb),
                season: read.episode.season,
                problem,
                folder,
                files,
            }
        })
        .collect();
    Ok(FolderLook {
        path: Some(path.to_string()),
        above,
        folders,
        groups: shown,
        more,
    })
}

/// Which ways to import are possible from a folder Singularr is given into a library's folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderMethods {
    /// The folder the files come from.
    pub source: String,
    pub copy: bool,
    /// Both folders are on one mount.
    pub hardlink: bool,
    pub symlink: bool,
    /// The files can be taken out of it.
    pub r#move: bool,
    /// Why nothing can be said, or none is possible.
    pub problem: Option<String>,
}

/// The ways to import from each folder Singularr is given into all of these folders of a library,
/// as the placement worker finds them.
pub async fn methods(
    deps: &ImportDeps,
    folders: &[String],
    actor: &str,
) -> AppResult<Vec<FolderMethods>> {
    manual::owner(actor)?;
    let mut out = Vec::new();
    for source in &deps.given {
        let mut all: Option<(Methods, Option<String>)> = None;
        for folder in folders {
            let (can, problem) = ways(deps, source, folder).await;
            all = Some(match all {
                None => (can, problem),
                Some((other, why)) => (
                    Methods {
                        writable: can.writable && other.writable,
                        hardlink: can.hardlink && other.hardlink,
                        movable: can.movable && other.movable,
                    },
                    why.or(problem),
                ),
            });
        }
        let (can, problem) = all.unwrap_or_default();
        out.push(FolderMethods {
            source: source.clone(),
            copy: can.writable,
            hardlink: can.writable && can.hardlink,
            symlink: can.writable,
            r#move: can.writable && can.movable,
            problem,
        });
    }
    Ok(out)
}

/// The same for one folder of a library.
async fn ways(deps: &ImportDeps, source: &str, folder: &str) -> (Methods, Option<String>) {
    let (from, to) = (PathBuf::from(source), PathBuf::from(folder));
    let found = place::call(deps.socket.as_deref(), move |s| {
        place::wire::methods(s, from, to)
    })
    .await;
    match found {
        Ok(m) if m.writable => (m, None),
        Ok(m) => (m, Some("The library folder is read-only".to_string())),
        Err(_) if deps.socket.is_none() => (Methods::default(), Some(NO_WORKER.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => (
            Methods::default(),
            Some(place::words(&e.to_string()).to_string()),
        ),
        Err(_) => (Methods::default(), Some(place::OFFLINE.to_string())),
    }
}

/// The folders of a library, by its id.
pub async fn of_library(pool: &PgPool, id: &str) -> AppResult<Vec<String>> {
    let library: Option<Json<LibraryDefinition>> =
        sqlx::query_scalar("SELECT definition FROM defined_libraries WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    let library = library.ok_or_else(|| AppError::not_found("This library is gone."))?;
    Ok(library.destinations.iter().map(destination_path).collect())
}

/// The name an import of these files goes by: the one that names their title.
fn release(relatives: &[&str], show: bool) -> String {
    let first = relatives[0];
    let own = stem(first).to_string();
    let unit = names::unit(first, !show);
    let folder = unit.rsplit('/').next().unwrap_or(&unit).to_string();
    let named = if show {
        relatives.len() == 1 && names::episodic(&own)
    } else {
        unit == first || names::says(&own).movie()
    };
    if named || unit == first { own } else { folder }
}

/// What holds an import of a folder's files: one is still downloaded, or lies in its library.
pub(super) async fn standing(
    pool: &PgPool,
    row: &ImportRow,
    library: &LibraryDefinition,
) -> Result<Option<Wait>, sqlx::Error> {
    let picks = row.picks();
    if library
        .destinations
        .iter()
        .map(destination_path)
        .any(|d| picks.iter().any(|p| within(p, &d)))
    {
        return Ok(Some(Wait::of("library_overlap", IN_LIBRARY)));
    }
    let paths: Vec<&str> = picks.iter().map(String::as_str).collect();
    Ok((!store::unfinished(pool, &paths).await?.is_empty())
        .then(|| Wait::of("incomplete", STILL_DOWNLOADING)))
}

/// Start an import of videos of a folder.
pub async fn start(deps: &ImportDeps, ask: FolderAsk, actor: &str) -> AppResult<ImportRow> {
    manual::owner(actor)?;
    let mut files: Vec<String> = ask.files;
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err(AppError::bad_request("Choose at least one file."));
    }
    if files.len() > FILES {
        return Err(AppError::bad_request("Choose at most 500 files at once."));
    }
    let mut relatives = Vec::new();
    let mut root: Option<String> = None;
    for f in &files {
        let (at, below) = mapped(deps, Some(f))
            .filter(|(_, below)| !below.is_empty())
            .ok_or_else(|| AppError::bad_request(NOT_GIVEN))?;
        if kind_of(&below) != "video" && kind_of(&below) != "sample" && kind_of(&below) != "extra" {
            return Err(AppError::bad_request(NOT_VIDEO));
        }
        if root.get_or_insert_with(|| at.clone()) != &at {
            return Err(AppError::bad_request("Choose files of one folder."));
        }
        relatives.push(below);
    }
    let held = libraries(&deps.pool).await?;
    if files.iter().any(|f| held.iter().any(|h| within(f, h))) {
        return Err(AppError::bad_request(LIBRARY));
    }
    let relatives: Vec<&str> = relatives.iter().map(String::as_str).collect();
    let paths: Vec<&str> = files.iter().map(String::as_str).collect();
    if !store::importing(&deps.pool, &paths).await?.is_empty() {
        return Err(AppError::bad_request(OPEN));
    }
    let folder = common(&relatives);
    let content = walk::under(&root.unwrap_or_default(), &folder);
    let target = manual::target(deps, &ask.library, ask.tmdb_id, ask.season).await?;
    let mut row = target.row();
    row.client = FOLDER.to_string();
    row.protocol = FOLDER.to_string();
    row.download_id.clone_from(&files[0]);
    row.release = release(&relatives, row.show());
    row.picked = Some(
        relatives
            .iter()
            .map(|r| {
                r.strip_prefix(&folder)
                    .unwrap_or(r)
                    .trim_start_matches('/')
                    .to_string()
            })
            .collect(),
    );
    row.content_path = Some(content);
    row.method = ask.method.map(|m| m.as_str().to_string());
    row.by_names = ask.by_names.then(|| actor.to_string());
    row.origin = ask.origin.map(|o| o.as_str().to_string());
    super::hold(deps, &row, None, row.content_path.as_deref())
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let row = store::start_by_hand(tx.conn(), &row, None)
        .await?
        .ok_or_else(|| AppError::bad_request(OPEN))?;
    tx.append_one(ev(
        "import_started",
        &row,
        actor,
        json!({"revision": row.library_revision, "edition": null, "byHand": true,
               "folder": row.content_path, "files": files.len(), "method": row.method}),
    ))
    .await?;
    tx.commit().await?;
    manual::soon(deps).await;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn videos(paths: &[&str]) -> Vec<Video> {
        paths
            .iter()
            .map(|p| Video {
                path: format!("/import/{p}"),
                relative: (*p).to_string(),
                size: 1,
                inode: None,
            })
            .collect()
    }

    /// A group: its kind, title, year and season, and how many files it has.
    type Said<'a> = (&'a str, Option<&'a str>, Option<i32>, Option<i32>, usize);

    #[test]
    fn the_videos_of_a_folder_are_grouped_by_what_their_names_say() {
        let groups = grouped(videos(&[
            "Orbit.2019.1080p.BluRay.x264-GRP.mkv",
            "rips/Orbit (2019)/title_t00.mkv",
            "rips/Harbor Lights/Season 1/01 - Pilot.mkv",
            "rips/Harbor Lights/Season 1/02 - Two.mkv",
            "Harbor.Lights.S01E03.1080p.WEB.x264-GRP.mkv",
            "Harbor.Lights.S02E01.1080p.WEB.x264-GRP.mkv",
            "camera/20190412.mkv",
        ]));
        let said: Vec<Said<'_>> = groups
            .iter()
            .map(|(r, files)| {
                (
                    r.kind.as_str(),
                    r.said.first().and_then(|s| s.title.as_deref()),
                    r.said.first().and_then(|s| s.year),
                    r.episode.season,
                    files.len(),
                )
            })
            .collect();
        assert!(
            said.contains(&("movie", Some("Orbit"), Some(2019), None, 2)),
            "{said:?}"
        );
        assert!(
            said.contains(&("show", Some("Harbor Lights"), None, Some(1), 3)),
            "{said:?}"
        );
        assert!(
            said.contains(&("show", Some("Harbor Lights"), None, Some(2), 1)),
            "{said:?}"
        );
        assert_eq!(said.len(), 4, "{said:?}");
    }

    #[test]
    fn of_two_files_of_one_episode_the_larger_is_chosen_and_none_that_is_held() {
        let file = |name: &str, size, episodes: &[i32], note: Option<&str>| FolderFile {
            path: name.into(),
            name: name.into(),
            size,
            episodes: episodes.to_vec(),
            edition: None,
            chosen: false,
            note: note.map(str::to_string),
        };
        let mut files = [
            file("a", 5, &[1], None),
            file("b", 9, &[1], None),
            file("c", 20, &[2], Some(IN_LIBRARY)),
            file("d", 3, &[2], None),
            file("e", 2, &[1, 3], None),
        ];
        choose(&mut files);
        let chosen: Vec<&str> = files
            .iter()
            .filter(|f| f.chosen)
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(chosen, ["b", "d"]);
    }

    #[test]
    fn files_have_the_deepest_folder_they_share() {
        assert_eq!(common(&["a/b/1.mkv", "a/b/2.mkv"]), "a/b");
        assert_eq!(common(&["a/b/1.mkv", "a/bc/2.mkv"]), "a");
        assert_eq!(common(&["1.mkv", "a/2.mkv"]), "");
    }

    #[test]
    fn an_import_goes_by_the_name_that_names_its_title() {
        assert_eq!(
            release(&["rips/Orbit (2019)/title_t00.mkv"], false),
            "Orbit (2019)"
        );
        assert_eq!(
            release(&["Orbit.2019.1080p.BluRay.x264-GRP.mkv"], false),
            "Orbit.2019.1080p.BluRay.x264-GRP"
        );
        assert_eq!(release(&["film.mkv"], false), "film");
        assert_eq!(
            release(&["Harbor Lights/Season 1/01 - Pilot.mkv"], true),
            "Harbor Lights"
        );
    }
}
