//! The layout of a guide: `metadata.json` and the files of a listing that the catalog reads.
//!
//! A listing names every file of a revision by path, git blob id and size. [`metadata_file`]
//! checks the entry of `metadata.json` before that file is fetched. [`wanted`] then picks the
//! files the catalog reads and checks the limits on them, before any other file is fetched: a
//! listing that names a path outside the layout or passes a limit stops the pass there.
//!
//! `metadata.json` decides which files a catalog has. A file that names no path refuses the
//! listing, as a path the listing does not have. An app or a kind this build does not know is
//! noted and left unread ([`Metadata::unknown`]): a new section of the guide stops no pass. A
//! kind the catalog holds items of that the file no longer names refuses the pass
//! ([`super::catalog::Catalog::dropped_by`]). A file in a named folder whose name this build
//! does not read, or that is over the limit of one file, is one unread file with its reason
//! ([`Unread`]): it hides no other.

use super::json::{self, Fields, Json};
use super::{App, Kind, Problem, UnreadKeys, blob, text_of};
use std::collections::{HashMap, HashSet};

/// The file at the root that names the folders of each kind.
pub const METADATA: &str = "metadata.json";
/// The guide's license, kept with the catalog.
pub const LICENSE: &str = "LICENSE";
/// The folder `metadata.json` may name paths under.
pub const JSON_ROOT: &str = "docs/json";
/// The folder of the custom formats' descriptions. It is outside what `metadata.json` names.
pub const DESCRIPTIONS: &str = "includes/cf-descriptions";

/// The paths at which the description of a custom format may be, the first to look at
/// first: the file of the format's name for its app (`x265-hd-radarr.md`), then the file of
/// its name (`amzn.md`).
pub fn description_paths(app: App, format_path: &str) -> [String; 2] {
    let stem = super::item::stem_of(format_path);
    [
        format!("{DESCRIPTIONS}/{stem}-{}.md", app.key()),
        format!("{DESCRIPTIONS}/{stem}.md"),
    ]
}

/// One file of a listing: its path, the git blob id of its bytes and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub path: String,
    pub blob: String,
    pub bytes: u64,
}

/// A path `metadata.json` names for one kind of one app: a folder, or one `.json` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub app: App,
    pub kind: Kind,
    pub path: String,
}

/// What `metadata.json` names: by app, then by kind, the paths of one kind in the file's
/// order. Each path once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Metadata {
    pub paths: Vec<Named>,
    /// The keys of the file that this build does not know: an app (`json_paths.lidarr`), a
    /// kind of an app (`json_paths.radarr.media_naming`), a key at the top. What they name is
    /// not read. A source shows them.
    pub unknown: UnreadKeys,
}

impl Metadata {
    /// Whether the file names a path for this kind of this app.
    pub fn names(&self, app: App, kind: Kind) -> bool {
        self.paths
            .iter()
            .any(|named| named.app == app && named.kind == kind)
    }
}

/// What a file is to the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    Metadata,
    License,
    Item(Kind),
}

/// A file the catalog reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// None: the file belongs to no manager (`metadata.json`, the license, a description).
    pub app: Option<App>,
    pub role: Role,
    pub path: String,
    pub blob: String,
    pub bytes: u64,
}

impl Wanted {
    fn of(app: Option<App>, role: Role, file: &Listed) -> Wanted {
        Wanted {
            app,
            role,
            path: file.path.clone(),
            blob: file.blob.clone(),
            bytes: file.bytes,
        }
    }
}

impl Wanted {
    /// The files to fetch for these readings: each path once. A file read as two kinds, or
    /// for two apps, is one file to fetch.
    pub fn to_fetch(files: &[Wanted]) -> Vec<&Wanted> {
        let mut seen: HashSet<&str> = HashSet::with_capacity(files.len());
        files
            .iter()
            .filter(|file| seen.insert(file.path.as_str()))
            .collect()
    }
}

/// A file of a folder the catalog reads that this build does not read: its name is outside
/// the letters this build takes, or too long, or its ending is written another way, or the
/// file is over the limit of one file. It is kept with its reason. The pass goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// None: a description.
    pub app: Option<App>,
    pub kind: Kind,
    /// The path as the listing writes it, whole. It is text from outside: it may hold any
    /// character and be of any length. [`Unread::shown`] is the path a page may show. The
    /// file's key is cut from this one ([`super::path_key`]): two paths are two files.
    pub path: String,
    pub reason: Problem,
}

/// The longest path of an unread file a page shows, in characters. A file directly in a named
/// folder has a path of some 520 characters at most on a file system that can hold it.
pub const PATH_SHOWN: usize = 1024;

impl Unread {
    /// The path as a page may show it and a table may store it: each character nobody sees
    /// written out ([`super::text::visible`]), [`PATH_SHOWN`] characters at most.
    pub fn shown(&self) -> String {
        shown_path(&self.path)
    }
}

/// A path of a listing as a page may show it: see [`Unread::shown`].
pub fn shown_path(path: &str) -> String {
    let escaped = super::text::visible(path);
    match escaped.char_indices().nth(PATH_SHOWN) {
        Some((at, _)) => escaped[..at].to_owned(),
        None => escaped,
    }
}

/// What a listing gives a catalog: the files to read beside the files of the same folders
/// that this build does not read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    pub files: Vec<Wanted>,
    pub unread: Vec<Unread>,
}

/// The most a catalog may hold. A listing over a limit fails the pass before any download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Readings: a file counts once for each app and kind it is read as. A file that is not
    /// read counts as one.
    pub files: usize,
    /// Bytes of one file. A larger file is not read: it is one unread file. No pass fails
    /// on it.
    pub file_bytes: u64,
    /// Bytes of all readings: a file read twice counts twice. A file that is not read counts
    /// nothing.
    pub total_bytes: u64,
    /// Bytes of `metadata.json`. It is read before every other limit can be checked.
    pub metadata_bytes: u64,
}

impl Limits {
    /// The pinned snapshot holds 904 files, the largest of 28,040 bytes, 1,319,896 bytes in
    /// all. Its `metadata.json` has 922 bytes.
    pub const DEFAULT: Limits = Limits {
        files: 4_000,
        file_bytes: 512 * 1024,
        total_bytes: 32 * 1024 * 1024,
        metadata_bytes: 64 * 1024,
    };
}

/// The reason a listing cannot become a catalog. The pass fails and the catalog stays.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("the listing has no metadata.json")]
    NoMetadata,
    #[error("metadata.json does not read: {0}")]
    Metadata(Problem),
    #[error("metadata.json names no path")]
    NoPaths,
    #[error("metadata.json names a path outside docs/json: {0}")]
    Outside(String),
    #[error("metadata.json names a path that is no .json file and no folder of the listing: {0}")]
    Missing(String),
    #[error("the listing names a path twice: {0}")]
    Twice(String),
    #[error("the listing gives a file an id that is no blob id: {0}")]
    BadId(String),
    #[error("{count} files to read, the limit is {limit}")]
    TooMany { count: usize, limit: usize },
    #[error("{path} has {bytes} bytes, the limit is {limit}")]
    TooLarge {
        path: String,
        bytes: u64,
        limit: u64,
    },
    #[error("the files to read have {bytes} bytes in all, the limit is {limit}")]
    TooMuch { bytes: u64, limit: u64 },
}

/// Whether a text is one path segment this build reads: 1 to 128 letters, digits, `.`, `_`
/// and `-`. The segments `.` and `..` are refused. An address built from such segments needs
/// no escaping and cannot leave its folder.
pub fn is_segment(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A path as an error may quote it: a path comes from outside. It is cut to a reason's length
/// and holds no control character.
fn shown(path: &str) -> String {
    Problem::new(path).as_str().to_owned()
}

/// Reads `metadata.json`.
///
/// The file decides which files a catalog has. Its bytes are at most
/// [`Limits::metadata_bytes`]. It holds `json_paths`: by app, then by kind, a list of paths.
/// Every path must be `docs/json/<app folder>/<name>`: a folder of files, or one `.json`
/// file. A file that names no path is refused.
///
/// A key this build does not know is noted in [`Metadata::unknown`] and what it names is left
/// unread: an app, a kind of an app, a key at the top beside `$schema`. The guide may add a
/// section. What it must not do without a word is drop one: see
/// [`super::catalog::Catalog::dropped_by`].
pub fn metadata(body: &[u8], limits: &Limits) -> Result<Metadata, LayoutError> {
    if body.len() as u64 > limits.metadata_bytes {
        return Err(LayoutError::TooLarge {
            path: METADATA.to_owned(),
            bytes: body.len() as u64,
            limit: limits.metadata_bytes,
        });
    }
    let text = text_of(body).map_err(LayoutError::Metadata)?;
    let value = json::parse(text).map_err(LayoutError::Metadata)?;
    let mut top = Fields::top(&value).map_err(LayoutError::Metadata)?;
    let mut out = Metadata::default();
    let mut seen: HashSet<(App, Kind, &str)> = HashSet::new();
    let mut apps = top.object("json_paths").map_err(LayoutError::Metadata)?;
    for app in App::ALL {
        let Some(mut kinds) = apps.object_opt(app.key()).map_err(LayoutError::Metadata)? else {
            continue;
        };
        for kind in Kind::ALL {
            let Some(key) = kind.metadata_key() else {
                continue;
            };
            let at = kinds.path(key);
            let Some(paths) = kinds.list_opt(key).map_err(LayoutError::Metadata)? else {
                continue;
            };
            for (i, path) in paths.iter().enumerate() {
                let path =
                    json::as_text(path, &format!("{at}[{i}]")).map_err(LayoutError::Metadata)?;
                if !is_named_path(path) {
                    return Err(LayoutError::Outside(shown(path)));
                }
                if seen.insert((app, kind, path)) {
                    out.paths.push(Named {
                        app,
                        kind,
                        path: path.to_owned(),
                    });
                }
            }
        }
        let under = format!("json_paths.{}", app.key());
        for key in kinds.unasked() {
            out.unknown.note(&under, key);
        }
    }
    for key in apps.unasked() {
        out.unknown.note("json_paths", key);
    }
    for key in top.unasked().filter(|key| *key != "$schema") {
        out.unknown.note("", key);
    }
    if out.paths.is_empty() {
        return Err(LayoutError::NoPaths);
    }
    Ok(out)
}

/// `docs/json/<segment>/<segment>`, nothing shorter and nothing deeper.
fn is_named_path(path: &str) -> bool {
    let Some(rest) = path
        .strip_prefix(JSON_ROOT)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    let mut segments = rest.split('/');
    matches!(
        (segments.next(), segments.next(), segments.next()),
        (Some(a), Some(b), None) if is_segment(a) && is_segment(b)
    )
}

/// The entry of `metadata.json` in a listing, checked before the file is fetched: it is
/// there once, its id is a blob id, its size is within [`Limits::metadata_bytes`].
pub fn metadata_file(listing: &[Listed], limits: &Limits) -> Result<Wanted, LayoutError> {
    let mut entries = listing.iter().filter(|file| file.path == METADATA);
    let file = entries.next().ok_or(LayoutError::NoMetadata)?;
    if entries.next().is_some() {
        return Err(LayoutError::Twice(METADATA.to_owned()));
    }
    if !blob::is_id(&file.blob) {
        return Err(LayoutError::BadId(METADATA.to_owned()));
    }
    if file.bytes > limits.metadata_bytes {
        return Err(LayoutError::TooLarge {
            path: METADATA.to_owned(),
            bytes: file.bytes,
            limit: limits.metadata_bytes,
        });
    }
    Ok(Wanted::of(None, Role::Metadata, file))
}

/// Why a file is not read for its size: it is over the limit of one file.
fn too_large(file: &Listed, limits: &Limits) -> Option<Problem> {
    (file.bytes > limits.file_bytes).then(|| {
        Problem::new(format!(
            "Too large: {} bytes, the limit is {}",
            file.bytes, limits.file_bytes
        ))
    })
}

/// Why a file of a folder the catalog reads is not read: by its name. None: it is read.
///
/// `ending` is `.json` or `.md`. A name with that ending in other letters (`X.JSON`) is the
/// same kind of file written another way: it is named as unread.
fn unread_reason(name: &str, ending: &str) -> Option<Problem> {
    if !name.ends_with(ending) {
        return Some(Problem::new(format!("File ending not {ending}")));
    }
    if !is_segment(name) {
        return Some(Problem::new(
            "File name not read: 1 to 128 letters, digits, dots, hyphens and underscores",
        ));
    }
    None
}

/// The files of a listing that the catalog reads, checked against the limits.
///
/// - `metadata.json`. `LICENSE` if the listing has one.
/// - For each path `metadata.json` names: that file if it is a `.json` file of the listing,
///   else the `.json` files directly in that folder. A path the listing has neither as a
///   file nor as a folder of files refuses the listing.
/// - The `.md` files directly in the descriptions' folder.
///
/// A file of those folders whose ending is `.json` or `.md` in other letters, whose name
/// this build does not read, or that is over the limit of one file, is listed as unread with
/// its reason. A license over that limit is left out.
///
/// The order is fixed: `metadata.json`, the license, then the items by app, kind and path, the
/// descriptions last.
pub fn wanted(
    metadata: &Metadata,
    listing: &[Listed],
    limits: &Limits,
) -> Result<Selection, LayoutError> {
    let mut by_path: HashMap<&str, &Listed> = HashMap::with_capacity(listing.len());
    let mut by_folder: HashMap<&str, Vec<&Listed>> = HashMap::new();
    for file in listing {
        if by_path.insert(file.path.as_str(), file).is_some() {
            return Err(LayoutError::Twice(shown(&file.path)));
        }
        if let Some((folder, _)) = file.path.rsplit_once('/') {
            by_folder.entry(folder).or_default().push(file);
        }
    }

    let mut out = Selection {
        files: vec![metadata_file(listing, limits)?],
        unread: Vec::new(),
    };
    if let Some(file) = by_path.get(LICENSE)
        && file.bytes <= limits.file_bytes
    {
        out.files.push(Wanted::of(None, Role::License, file));
    }

    // The files of one folder with an ending, read or not. The name of a file is the part of
    // its path after the folder: a name is checked whole, whatever it holds.
    let of_folder = |folder: &str, ending: &str| -> Vec<(&Listed, Option<Problem>)> {
        by_folder
            .get(folder)
            .into_iter()
            .flatten()
            .filter_map(|file| {
                let name = &file.path[folder.len() + 1..];
                name.to_ascii_lowercase()
                    .ends_with(ending)
                    .then(|| (*file, unread_reason(name, ending)))
            })
            .collect()
    };

    let mut items: Vec<(App, Kind, &Listed, Option<Problem>)> = Vec::new();
    for named in &metadata.paths {
        match by_path.get(named.path.as_str()) {
            Some(file) if named.path.ends_with(".json") => {
                items.push((named.app, named.kind, *file, None));
            }
            Some(_) => return Err(LayoutError::Missing(shown(&named.path))),
            None => {
                if !by_folder.contains_key(named.path.as_str()) {
                    return Err(LayoutError::Missing(shown(&named.path)));
                }
                items.extend(
                    of_folder(&named.path, ".json")
                        .into_iter()
                        .map(|(file, reason)| (named.app, named.kind, file, reason)),
                );
            }
        }
    }
    items.sort_by(|a, b| (a.0, a.1, &a.2.path).cmp(&(b.0, b.1, &b.2.path)));
    items.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1 && a.2.path == b.2.path);
    for (app, kind, file, reason) in items {
        match reason.or_else(|| too_large(file, limits)) {
            None => out
                .files
                .push(Wanted::of(Some(app), Role::Item(kind), file)),
            Some(reason) => out.unread.push(Unread {
                app: Some(app),
                kind,
                path: file.path.clone(),
                reason,
            }),
        }
    }

    let mut descriptions = of_folder(DESCRIPTIONS, ".md");
    descriptions.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    for (file, reason) in descriptions {
        match reason.or_else(|| too_large(file, limits)) {
            None => out
                .files
                .push(Wanted::of(None, Role::Item(Kind::Description), file)),
            Some(reason) => out.unread.push(Unread {
                app: None,
                kind: Kind::Description,
                path: file.path.clone(),
                reason,
            }),
        }
    }

    check(&out, limits)?;
    Ok(out)
}

/// The limits, on what will be read: every reading counts, a file read as two kinds twice.
/// What is fetched is less ([`Wanted::to_fetch`]). No sum can pass the limit of the type. A
/// file over the limit of one file is among the unread ones here: it fails nothing.
fn check(selection: &Selection, limits: &Limits) -> Result<(), LayoutError> {
    let files = &selection.files;
    if let Some(file) = files.iter().find(|file| !blob::is_id(&file.blob)) {
        return Err(LayoutError::BadId(shown(&file.path)));
    }
    let count = files.len().saturating_add(selection.unread.len());
    if count > limits.files {
        return Err(LayoutError::TooMany {
            count,
            limit: limits.files,
        });
    }
    let total = files
        .iter()
        .fold(0u64, |sum, file| sum.saturating_add(file.bytes));
    if total > limits.total_bytes {
        return Err(LayoutError::TooMuch {
            bytes: total,
            limit: limits.total_bytes,
        });
    }
    Ok(())
}

/// A commit as GitHub's API answers it: its id and its date as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Forty hexadecimal digits in lower case.
    pub id: String,
    /// The committer's date, as the answer writes it (RFC 3339).
    pub date: Option<String>,
}

/// Reads two values of GitHub's answer for `GET /repos/{owner}/{repo}/commits/{ref}`: `sha`
/// and `commit.committer.date`. Nothing else of the answer is read: the names and addresses of
/// people, the message and the changed files are left alone.
pub fn github_commit(text: &str) -> Result<Commit, Problem> {
    let value = json::parse(text)?;
    let Json::Object(entries) = &value else {
        return Err(Problem::new("Not an object"));
    };
    let field = |entries: &'_ [(String, Json)], key: &str| -> Option<Json> {
        entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let id = match field(entries, "sha") {
        Some(Json::Text(id)) if blob::is_id(&id) => id,
        Some(_) => return Err(Problem::new("sha is not a commit id")),
        None => return Err(Problem::new("No sha")),
    };
    let object = |value: Option<Json>| match value {
        Some(Json::Object(entries)) => Some(entries),
        _ => None,
    };
    let date = object(field(entries, "commit"))
        .and_then(|commit| object(field(&commit, "committer")))
        .and_then(|committer| match field(&committer, "date") {
            Some(Json::Text(date)) if !date.is_empty() && date.len() <= 40 => Some(date),
            _ => None,
        });
    Ok(Commit { id, date })
}

/// The listing of a git tree as GitHub's API answers it, as a list of files.
///
/// `GET /repos/{owner}/{repo}/git/trees/{sha}?recursive=1` answers `tree`, a list of entries,
/// and `truncated`. An entry of the type `blob` whose mode is that of a regular file (`100644`
/// or `100755`) is a file. A link (`120000`) is none: its bytes are a path. A truncated answer
/// is refused: a catalog is the files of one whole revision.
pub fn github_tree(body: &[u8]) -> Result<Vec<Listed>, Problem> {
    let value = json::parse(text_of(body)?)?;
    let Json::Object(entries) = &value else {
        return Err(Problem::new("Not an object"));
    };
    let field = |key: &str| entries.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    match field("truncated") {
        Some(Json::Bool(false)) => {}
        Some(Json::Bool(true)) => return Err(Problem::new("The listing is truncated")),
        _ => {
            // GitHub answers a refusal as an object with a message.
            return Err(match field("message") {
                Some(Json::Text(message)) => Problem::new(format!("GitHub answered: {message}")),
                _ => Problem::new("No truncated"),
            });
        }
    }
    let Some(Json::List(tree)) = field("tree") else {
        return Err(Problem::new("No tree"));
    };
    let mut out = Vec::new();
    for (i, entry) in tree.iter().enumerate() {
        let Json::Object(entry) = entry else {
            return Err(Problem::new(format!("tree[{i}] is not an object")));
        };
        let field = |key: &str| entry.iter().find(|(k, _)| k == key).map(|(_, v)| v);
        let text = |key: &str| match field(key) {
            Some(Json::Text(text)) => Ok(text.as_str()),
            _ => Err(Problem::new(format!("tree[{i}].{key} is not text"))),
        };
        if text("type")? != "blob" {
            continue;
        }
        if !matches!(text("mode")?, "100644" | "100755") {
            continue;
        }
        let bytes = match field("size") {
            Some(Json::Int(size)) if *size >= 0 => *size as u64,
            _ => return Err(Problem::new(format!("tree[{i}].size is not a size"))),
        };
        out.push(Listed {
            path: text("path")?.to_owned(),
            blob: text("sha")?.to_owned(),
            bytes,
        });
    }
    Ok(out)
}
