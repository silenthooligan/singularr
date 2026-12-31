//! The two places a guide's files come from: a GitHub repository at a commit, a folder.
//!
//! GitHub is asked three questions, each a declared GET ([`api_calls`], [`raw_calls`]): the
//! commit the branch is at, the files that commit holds, one file of that commit.
//! The address of a file holds the commit id. The allowlist refuses a branch's name in its
//! place: a pass reads the files of one commit. Nothing about the installation is sent: no
//! token, no cookie, no query but `recursive=1`. A redirect is not followed.
//!
//! A folder is read in place. Every path is resolved under the folder: a path that leads out
//! of it, through `..` or through a link, is refused. The limits of a catalog hold for a folder
//! as for a download.

use crate::core::config::GuidesConfig;
use crate::core::outbound::{Calls, HttpProfile, OutRequest, OutResponse, Outbound, Rate};
use chrono::{DateTime, TimeZone, Utc};
use sha2::{Digest, Sha256};
use singularr_core::guide::layout::{
    self, LayoutError, Limits, Listed, Metadata, Role, Unread, Wanted,
};
use singularr_core::guide::{Problem, UnreadKeys, blob};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the allowlist and the logs call the two hosts. An integration's id is letters, digits
/// and hyphens: the colon keeps this label from ever being one. An integration named `guides`
/// keeps its own profile and its own pause.
pub const LABEL: &str = "singularr:guides";
/// GitHub's API, asked for the branch's commit and for the commit's listing.
pub const API: &str = "https://api.github.com";
/// Where GitHub serves a file of a commit.
pub const RAW: &str = "https://raw.githubusercontent.com";
/// The version of GitHub's API the answers are read as.
const API_VERSION: &str = "2022-11-28";
/// The first failed pass asks for its next run this long after. Each further failure in a row
/// doubles the wait, up to the job's own interval ([`backoff`]).
pub const RETRY: Duration = Duration::from_secs(3600);

/// The wait before the next run after this many failed passes in a row: an hour, then twice
/// the wait each time, a day at most. A source that stays away is asked once a day.
pub fn backoff(failures: i32) -> Duration {
    let doubled = u32::try_from(failures.saturating_sub(1).clamp(0, 16)).unwrap_or(16);
    RETRY.saturating_mul(1u32 << doubled).min(super::EVERY)
}

/// How the two hosts are called: an answer of 8 MiB at most, 4 calls at once, 10 a second. A
/// read is sent again as every read is.
pub const PROFILE: HttpProfile = HttpProfile {
    max_body: 8 << 20,
    in_flight: 4,
    rate: Some(Rate {
        calls: 10,
        per: Duration::from_secs(1),
    }),
    ..HttpProfile::DEFAULT
};

/// The address of the repository on GitHub's API: the rule's address on the allowlist.
pub fn api_address(config: &GuidesConfig) -> String {
    format!("{API}/repos/{}", config.repository)
}

/// The address the repository's files are served under.
pub fn raw_address(config: &GuidesConfig) -> String {
    format!("{RAW}/{}", config.repository)
}

/// The calls to GitHub's API: the commit of the configured branch. The listing of a commit
/// with `recursive=1` and no other key.
pub fn api_calls(branch: &str) -> Calls {
    Calls::default()
        .get(&format!("/commits/{branch}"))
        .get_only("/git/trees/{sha}", "recursive", &["1"], &[])
}

/// The calls for files: `metadata.json`, the license, the files under `docs/json` one or two
/// folders deep and the descriptions, each at a commit written out.
pub fn raw_calls() -> Calls {
    Calls::default()
        .get("/{sha}/metadata.json")
        .get("/{sha}/LICENSE")
        .get("/{sha}/docs/json/{any}/{any}")
        .get("/{sha}/docs/json/{any}/{any}/{any}")
        .get("/{sha}/includes/cf-descriptions/{any}")
}

/// Why a pass failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub error: String,
    /// The wait before the next run where the source names one: the time GitHub gives for
    /// its limit of calls. None: the count of failures in a row sets it ([`backoff`]).
    pub again: Option<Duration>,
    /// The revision whose own files failed the pass: a `metadata.json` that drops a kind, two
    /// files of one key, no item that reads, a limit. No later pass of the same readers mends
    /// it while the source is at that revision: the next one stops after asking for it.
    pub commit: Option<String>,
}

impl Failure {
    /// The failure is in the files of this revision.
    pub fn of_commit(mut self, commit: &str) -> Failure {
        self.commit = Some(commit.to_string());
        self
    }
}

impl From<String> for Failure {
    fn from(error: String) -> Failure {
        Failure {
            error,
            again: None,
            commit: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(error: &str) -> Failure {
        Failure::from(error.to_string())
    }
}

impl From<LayoutError> for Failure {
    fn from(error: LayoutError) -> Failure {
        Failure::from(error.to_string())
    }
}

/// The commit a branch is at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub id: String,
    pub at: Option<DateTime<Utc>>,
    /// The answer's `ETag`: the next question carries it.
    pub etag: Option<String>,
}

/// What GitHub answered about the branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// 304: the branch is where the stored answer left it.
    Same,
    Head(Head),
}

/// A call to GitHub's API. No token goes with it.
fn api_request(url: String) -> OutRequest {
    OutRequest::get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", API_VERSION)
}

/// What an answer that is no 2xx means for the pass. `missing` is what a 404 says.
fn refused(res: &OutResponse, config: &GuidesConfig, missing: String) -> Failure {
    let repository = &config.repository;
    let used_up = res.header("x-ratelimit-remaining") == Some("0");
    match res.status {
        301 | 302 | 307 | 308 => Failure::from(format!(
            "the repository {repository} moved (GitHub answered {}): set SINGULARR_GUIDES_REPOSITORY to its new name",
            res.status
        )),
        403 | 429 if used_up => {
            let reset = res
                .header("x-ratelimit-reset")
                .and_then(|text| text.parse::<i64>().ok())
                .and_then(|seconds| Utc.timestamp_opt(seconds, 0).single());
            // GitHub's window is an hour. A reset further away than the job's interval is a
            // header nobody should go by, or a clock that is off: the wait stops at a day.
            let wait = reset
                .and_then(|at| (at - Utc::now()).to_std().ok())
                .map(|wait| wait.max(RETRY).min(super::EVERY));
            Failure {
                error: match reset {
                    Some(at) => format!(
                        "GitHub's limit of calls from this address is used up until {} UTC",
                        at.format("%Y-%m-%d %H:%M:%S")
                    ),
                    None => "GitHub's limit of calls from this address is used up".to_string(),
                },
                again: wait,
                commit: None,
            }
        }
        404 => Failure::from(missing),
        422 => Failure::from(format!(
            "GitHub has no branch {} in {repository}",
            config.branch
        )),
        status => Failure::from(format!("GitHub answered {status} for {repository}")),
    }
}

/// Ask which commit the branch is at. `etag` is the stored answer: GitHub answers 304 while
/// the branch has not moved.
pub async fn head(
    out: &Outbound,
    config: &GuidesConfig,
    etag: Option<&str>,
) -> Result<Asked, Failure> {
    let mut request = api_request(format!("{}/commits/{}", api_address(config), config.branch));
    if let Some(etag) = etag {
        request = request.header("If-None-Match", etag);
    }
    let res = out
        .send(request)
        .await
        .map_err(|e| Failure::from(e.to_string()))?;
    if res.status == 304 {
        // "Not modified" answers a question that carried a tag. Without one it answers
        // nothing: a proxy on the way, a broken answer.
        return match etag {
            Some(_) => Ok(Asked::Same),
            None => Err(Failure::from(format!(
                "GitHub answered 304 for {} to a question without a tag",
                config.repository
            ))),
        };
    }
    if !res.ok() {
        return Err(refused(
            &res,
            config,
            format!("GitHub has no repository {}", config.repository),
        ));
    }
    let commit = layout::github_commit(&res.text()).map_err(|problem| {
        Failure::from(format!(
            "GitHub's answer about the branch does not read: {problem}"
        ))
    })?;
    Ok(Asked::Head(Head {
        id: commit.id,
        at: commit
            .date
            .as_deref()
            .and_then(|date| DateTime::parse_from_rfc3339(date).ok())
            .map(|date| date.with_timezone(&Utc)),
        etag: res.header("etag").map(str::to_owned),
    }))
}

/// Ask for every file of a commit: its path, the git blob id of its bytes and its size.
pub async fn listing(
    out: &Outbound,
    config: &GuidesConfig,
    commit: &str,
) -> Result<Vec<Listed>, Failure> {
    let res = out
        .send(api_request(format!(
            "{}/git/trees/{commit}?recursive=1",
            api_address(config)
        )))
        .await
        .map_err(|e| Failure::from(e.to_string()))?;
    if !res.ok() {
        return Err(refused(
            &res,
            config,
            format!(
                "GitHub has no commit {} in {}",
                short(commit),
                config.repository
            ),
        ));
    }
    layout::github_tree(&res.body).map_err(|problem| {
        Failure::from(format!(
            "GitHub's listing of {} does not read: {problem}",
            short(commit)
        ))
    })
}

/// Fetch one file of a commit: its bytes as they are served.
pub async fn file(
    out: &Outbound,
    config: &GuidesConfig,
    commit: &str,
    path: &str,
) -> Result<Vec<u8>, Failure> {
    let res = out
        .send(OutRequest::get(format!(
            "{}/{commit}/{path}",
            raw_address(config)
        )))
        .await
        .map_err(|e| Failure::from(e.to_string()))?;
    if !res.ok() {
        // The limit of calls can be met at a file as at the listing: the same words, the same
        // wait.
        let used_up = res.header("x-ratelimit-remaining") == Some("0");
        return Err(match res.status {
            403 | 429 if used_up => refused(&res, config, String::new()),
            404 => Failure::from(format!(
                "{} has no {path} at {}",
                config.repository,
                short(commit)
            )),
            status => Failure::from(format!(
                "GitHub answered {status} for {path} at {}",
                short(commit)
            )),
        });
    }
    Ok(res.body)
}

/// A revision as a person reads it: its first seven characters.
pub fn short(revision: &str) -> &str {
    revision.get(..7).unwrap_or(revision)
}

/// The files of a folder that the catalog reads, each with its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRead {
    /// The SHA-256 of the sorted list of paths and blob ids: the same files give the same one.
    pub revision: String,
    pub files: Vec<(Wanted, Vec<u8>)>,
    /// Files of the folders the catalog reads that are not read: a name this build does not
    /// read, a file over the limit of one file, an entry that cannot be read.
    pub unread: Vec<Unread>,
    /// The keys of `metadata.json` this build does not know.
    pub unknown: UnreadKeys,
    /// A file that holds CR LF line endings: the first by path. A checkout that converts line
    /// endings has other bytes than the repository: other blob ids.
    pub crlf: Option<String>,
    /// What the folder's `metadata.json` names: a pass holds it against the catalog it has.
    pub metadata: Metadata,
}

/// The blob id a listed file has before its bytes are read.
const UNREAD: &str = "0000000000000000000000000000000000000000";

/// Read a folder in the guide's layout: `metadata.json` at its root, the folders it names, the
/// license and the descriptions. The limits hold while the folder is listed and while its
/// files are read: a file is never read past the limit of one file. The bytes read in all are
/// counted as they come.
pub fn read_folder(folder: &Path, limits: &Limits) -> Result<FolderRead, Failure> {
    let cannot = |e: std::io::Error| {
        Failure::from(format!(
            "the guide folder {} cannot be read: {e}",
            folder.display()
        ))
    };
    let root = folder.canonicalize().map_err(cannot)?;
    if !root.is_dir() {
        return Err(Failure::from(format!("{} is no folder", folder.display())));
    }
    // `metadata.json` is read under its own limit, before any other file is looked at.
    let metadata_bytes = read_under(&root, layout::METADATA, limits.metadata_bytes)?;
    let metadata = layout::metadata(&metadata_bytes, limits)?;
    let listing = list_folder(&root, &metadata, limits)?;
    let selection = layout::wanted(&metadata, &listing.files, limits)?;
    let mut unread = selection.unread;
    let mut files = Vec::with_capacity(selection.files.len());
    let mut total = 0u64;
    let mut crlf = None;
    for mut file in selection.files {
        // An entry that cannot be read is one unread file: it hides no other.
        if listing.unreadable.contains(&file.path) {
            if let Role::Item(kind) = file.role {
                unread.push(Unread {
                    app: file.app,
                    kind,
                    path: file.path,
                    reason: Problem::new("Cannot be read"),
                });
            }
            continue;
        }
        // `metadata.json` was read already, under its own limit.
        let bytes = if file.role == Role::Metadata {
            metadata_bytes.clone()
        } else {
            read_under(&root, &file.path, limits.file_bytes)?
        };
        // The sizes were summed on the listing. A file may have grown since: the sum is
        // checked again on what was read.
        total = total.saturating_add(bytes.len() as u64);
        if total > limits.total_bytes {
            return Err(Failure::from(LayoutError::TooMuch {
                bytes: total,
                limit: limits.total_bytes,
            }));
        }
        if crlf.is_none() && bytes.windows(2).any(|pair| pair == b"\r\n") {
            crlf = Some(file.path.clone());
        }
        file.blob = blob::id(&bytes);
        file.bytes = bytes.len() as u64;
        files.push((file, bytes));
    }
    // A file that is not read is part of the folder's state too: by its path alone.
    let mut lines: Vec<String> = files
        .iter()
        .map(|(file, _)| format!("{} {}\n", file.path, file.blob))
        .chain(unread.iter().map(|file| format!("{} -\n", file.path)))
        .collect();
    lines.sort();
    lines.dedup();
    let mut hash = Sha256::new();
    for line in &lines {
        hash.update(line.as_bytes());
    }
    Ok(FolderRead {
        revision: hex::encode(hash.finalize()),
        files,
        unread,
        unknown: metadata.unknown.clone(),
        crlf,
        metadata,
    })
}

/// What a folder holds that a catalog could read.
struct FolderListing {
    /// Each file with its size: `metadata.json`, the license, the files directly in each
    /// folder `metadata.json` names, the descriptions.
    files: Vec<Listed>,
    /// The paths of the entries that cannot be read: a link that leads in a circle, a file
    /// this process may not read.
    unreadable: HashSet<String>,
}

/// List the folder. Each path is listed once. The listing stops as soon as it holds more
/// files than a catalog may: a folder of any size costs no more than that many entries.
fn list_folder(
    root: &Path,
    metadata: &Metadata,
    limits: &Limits,
) -> Result<FolderListing, Failure> {
    let mut out = FolderListing {
        files: Vec::new(),
        unreadable: HashSet::new(),
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |out: &mut FolderListing, path: String, bytes: u64| -> Result<(), Failure> {
        if !seen.insert(path.clone()) {
            return Ok(());
        }
        out.files.push(Listed {
            path,
            blob: UNREAD.to_string(),
            bytes,
        });
        if out.files.len() > limits.files {
            return Err(Failure::from(LayoutError::TooMany {
                count: out.files.len(),
                limit: limits.files,
            }));
        }
        Ok(())
    };
    for name in [layout::METADATA, layout::LICENSE] {
        if let Some(real) = under(root, name)?
            && real.is_file()
        {
            add(&mut out, name.to_string(), size_of(&real)?)?;
        }
    }
    // The files a catalog looks at in a folder: by their ending, in any letters, as the
    // layout picks them. Any other entry is stepped over without a look at where it leads.
    let folders = metadata
        .paths
        .iter()
        .map(|named| (named.path.as_str(), ".json"))
        .chain([(layout::DESCRIPTIONS, ".md")]);
    for (named, ending) in folders {
        let Some(real) = under(root, named)? else {
            continue;
        };
        if real.is_file() {
            add(&mut out, named.to_string(), size_of(&real)?)?;
            continue;
        }
        let entries = std::fs::read_dir(&real)
            .map_err(|e| Failure::from(format!("{named} cannot be listed: {e}")))?;
        for entry in entries {
            let entry =
                entry.map_err(|e| Failure::from(format!("{named} cannot be listed: {e}")))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(ending) {
                continue;
            }
            let path = format!("{named}/{name}");
            // A file whose name is no path segment is listed all the same: the layout names
            // it as unread if the catalog would read it. An entry that cannot be resolved (a
            // link in a circle, no permission) is listed too and marked: one unread file.
            match resolve(root, &path) {
                Resolved::At(real) => {
                    if real.is_file() {
                        match size_of(&real) {
                            Ok(bytes) => add(&mut out, path, bytes)?,
                            Err(_) => {
                                out.unreadable.insert(path.clone());
                                add(&mut out, path, 0)?;
                            }
                        }
                    }
                }
                Resolved::Nothing => {}
                Resolved::Outside => {
                    return Err(Failure::from(format!(
                        "{} leads out of the guide folder",
                        layout::shown_path(&path)
                    )));
                }
                Resolved::NoSegment => {
                    let real = entry.path();
                    if real.is_file() {
                        add(&mut out, path, size_of(&real).unwrap_or(0))?;
                    }
                }
                Resolved::Unreadable => {
                    out.unreadable.insert(path.clone());
                    add(&mut out, path, 0)?;
                }
            }
        }
    }
    Ok(out)
}

/// Where a path of the folder leads.
enum Resolved {
    /// Its real place, inside the folder.
    At(PathBuf),
    /// Nothing is there.
    Nothing,
    /// Its real place is outside the folder.
    Outside,
    /// It is no chain of plain segments: its name is one this build does not read.
    NoSegment,
    /// It cannot be resolved: a link that leads in a circle, a folder this process may not
    /// enter.
    Unreadable,
}

fn resolve(root: &Path, relative: &str) -> Resolved {
    if !relative.split('/').all(layout::is_segment) {
        return Resolved::NoSegment;
    }
    let path = relative
        .split('/')
        .fold(root.to_path_buf(), |path, segment| path.join(segment));
    match path.canonicalize() {
        Ok(real) if real.starts_with(root) => Resolved::At(real),
        Ok(_) => Resolved::Outside,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Resolved::Nothing,
        Err(_) => Resolved::Unreadable,
    }
}

/// The real place of a path the layout names. None: nothing is there. A path that is no chain
/// of plain segments, whose real place is outside the folder or that cannot be resolved is
/// refused.
fn under(root: &Path, relative: &str) -> Result<Option<PathBuf>, Failure> {
    match resolve(root, relative) {
        Resolved::At(real) => Ok(Some(real)),
        Resolved::Nothing => Ok(None),
        Resolved::Outside => Err(Failure::from(format!(
            "{relative} leads out of the guide folder"
        ))),
        Resolved::NoSegment => Err(Failure::from(format!(
            "{relative} is no path of the guide folder"
        ))),
        Resolved::Unreadable => Err(Failure::from(format!("{relative} cannot be read"))),
    }
}

fn size_of(real: &Path) -> Result<u64, Failure> {
    std::fs::metadata(real)
        .map(|meta| meta.len())
        .map_err(|e| Failure::from(format!("{} cannot be read: {e}", real.display())))
}

/// The bytes of one file of the folder, `max` at most. The file is read up to that many bytes
/// and one more: a file that grew since it was listed is refused by its size, whatever the
/// listing said. It is never held whole.
fn read_under(root: &Path, relative: &str, max: u64) -> Result<Vec<u8>, Failure> {
    use std::io::Read;
    let Some(real) = under(root, relative)? else {
        return Err(match relative {
            layout::METADATA => Failure::from(LayoutError::NoMetadata),
            other => Failure::from(format!("{other} is gone from the guide folder")),
        });
    };
    let file = std::fs::File::open(&real)
        .map_err(|e| Failure::from(format!("{relative} cannot be read: {e}")))?;
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| Failure::from(format!("{relative} cannot be read: {e}")))?;
    if bytes.len() as u64 > max {
        return Err(Failure::from(LayoutError::TooLarge {
            path: relative.to_string(),
            bytes: bytes.len() as u64,
            limit: max,
        }));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::Method;
    use crate::core::outbound::recorded::Recorded;
    use singularr_core::guide::Kind;
    use singularr_core::guide::layout::Role;
    use std::sync::Arc;

    /// The pinned copy of the guide under `third_party/trash-guides`.
    fn copy() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../third_party/trash-guides")
    }

    /// A folder of its own for one test.
    fn folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "singularr-guides-{test}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(root: &Path, path: &str, body: &str) {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, body).unwrap();
    }

    const METADATA: &str = r#"{ "json_paths": { "radarr": {
        "custom_formats": ["docs/json/radarr/cf"],
        "conflicts": ["docs/json/radarr/conflicts.json"] } } }"#;

    /// A small guide: two formats, the conflicts file, a description, a license.
    fn small(test: &str) -> PathBuf {
        let root = folder(test);
        put(&root, "metadata.json", METADATA);
        put(
            &root,
            "LICENSE",
            "MIT License\n\nCopyright (c) 2021 TRaSH\n",
        );
        put(
            &root,
            "docs/json/radarr/cf/a.json",
            "{ \"trash_id\": \"aa\" }\n",
        );
        put(
            &root,
            "docs/json/radarr/cf/b.json",
            "{ \"trash_id\": \"bb\" }\n",
        );
        put(&root, "docs/json/radarr/cf/notes.txt", "not read\n");
        put(&root, "docs/json/radarr/cf/deeper/c.json", "{}\n");
        put(
            &root,
            "docs/json/radarr/conflicts.json",
            "{ \"custom_formats\": [] }\n",
        );
        put(&root, "docs/json/sonarr/cf/d.json", "{}\n");
        put(&root, "includes/cf-descriptions/a.md", "**A**\n\nText.\n");
        put(&root, "README.md", "not read\n");
        root
    }

    #[test]
    fn a_folder_gives_the_files_the_layout_names_with_gits_ids() {
        let root = small("reads");
        let read = read_folder(&root, &Limits::DEFAULT).unwrap();
        let got: Vec<(&str, Role)> = read
            .files
            .iter()
            .map(|(file, _)| (file.path.as_str(), file.role))
            .collect();
        assert_eq!(
            got,
            [
                ("metadata.json", Role::Metadata),
                ("LICENSE", Role::License),
                ("docs/json/radarr/cf/a.json", Role::Item(Kind::CustomFormat)),
                ("docs/json/radarr/cf/b.json", Role::Item(Kind::CustomFormat)),
                (
                    "docs/json/radarr/conflicts.json",
                    Role::Item(Kind::Conflicts)
                ),
                (
                    "includes/cf-descriptions/a.md",
                    Role::Item(Kind::Description)
                ),
            ]
        );
        for (file, bytes) in &read.files {
            assert_eq!(file.blob, blob::id(bytes), "{}", file.path);
            assert_eq!(file.bytes, bytes.len() as u64);
        }
        // The id git gives the license's bytes.
        assert_eq!(
            read.files[1].0.blob,
            blob::id(b"MIT License\n\nCopyright (c) 2021 TRaSH\n")
        );
        // The same files give the same revision. One byte more gives another.
        assert_eq!(read.revision.len(), 64);
        assert_eq!(
            read_folder(&root, &Limits::DEFAULT).unwrap().revision,
            read.revision
        );
        put(
            &root,
            "docs/json/radarr/cf/a.json",
            "{ \"trash_id\": \"aa\" }\n\n",
        );
        assert_ne!(
            read_folder(&root, &Limits::DEFAULT).unwrap().revision,
            read.revision
        );
        // A file nobody reads changes nothing.
        let before = read_folder(&root, &Limits::DEFAULT).unwrap().revision;
        put(&root, "README.md", "changed\n");
        assert_eq!(
            read_folder(&root, &Limits::DEFAULT).unwrap().revision,
            before
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_pinned_copy_reads_as_a_folder() {
        let read = read_folder(&copy(), &Limits::DEFAULT).unwrap();
        assert_eq!(read.files.len(), 904);
        let listing =
            layout::github_tree(&std::fs::read(copy().join("listing.json")).unwrap()).unwrap();
        // Every file has the id GitHub's listing of the commit gives it.
        for (file, _) in &read.files {
            let listed = listing.iter().find(|l| l.path == file.path).unwrap();
            assert_eq!(
                (&file.blob, file.bytes),
                (&listed.blob, listed.bytes),
                "{}",
                file.path
            );
        }
    }

    #[test]
    fn a_folder_is_held_to_the_limits_before_a_file_is_read() {
        let root = small("limits");
        let failed = |limits: Limits| read_folder(&root, &limits).unwrap_err().error;
        assert_eq!(
            failed(Limits {
                files: 5,
                ..Limits::DEFAULT
            }),
            "6 files to read, the limit is 5"
        );
        assert!(
            failed(Limits {
                total_bytes: 100,
                ..Limits::DEFAULT
            })
            .starts_with("the files to read have ")
        );
        // A file over the limit of one file is one unread file: the folder reads. The license
        // is left out. `metadata.json` has a limit of its own.
        let read = read_folder(
            &root,
            &Limits {
                file_bytes: 22,
                ..Limits::DEFAULT
            },
        )
        .unwrap();
        let got: Vec<&str> = read
            .files
            .iter()
            .map(|(file, _)| file.path.as_str())
            .collect();
        assert_eq!(
            got,
            [
                "metadata.json",
                "docs/json/radarr/cf/a.json",
                "docs/json/radarr/cf/b.json",
                "includes/cf-descriptions/a.md"
            ]
        );
        let unread: Vec<(&str, &str)> = read
            .unread
            .iter()
            .map(|file| (file.path.as_str(), file.reason.as_str()))
            .collect();
        assert_eq!(
            unread,
            [(
                "docs/json/radarr/conflicts.json",
                "Too large: 25 bytes, the limit is 22"
            )]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The listing of a folder stops once it holds more files than a catalog may: a folder of
    /// any size costs no more than that many entries. Each path is listed once.
    #[test]
    fn a_folder_of_any_size_is_listed_up_to_the_limit_of_files() {
        let root = small("many");
        for n in 0..40 {
            put(&root, &format!("docs/json/radarr/cf/f{n:03}.json"), "{}\n");
        }
        let limits = Limits {
            files: 10,
            ..Limits::DEFAULT
        };
        assert_eq!(
            read_folder(&root, &limits).unwrap_err().error,
            "11 files to read, the limit is 10"
        );
        // A folder named under two kinds is listed once and read as both.
        put(
            &root,
            "metadata.json",
            r#"{ "json_paths": { "radarr": {
                "custom_formats": ["docs/json/radarr/cf"],
                "custom_format_groups": ["docs/json/radarr/cf"] } } }"#,
        );
        let read = read_folder(&root, &Limits::DEFAULT).unwrap();
        let formats = read
            .files
            .iter()
            .filter(|(file, _)| file.role == Role::Item(Kind::CustomFormat))
            .count();
        let groups = read
            .files
            .iter()
            .filter(|(file, _)| file.role == Role::Item(Kind::FormatGroup))
            .count();
        assert_eq!((formats, groups), (42, 42));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The bytes read are counted as they come: the sum is held at the read as it was on the
    /// listing. A file is read up to the limit of one file and no further.
    #[test]
    fn a_folder_is_held_to_the_limits_while_its_files_are_read() {
        let root = small("grown");
        let sizes = read_folder(&root, &Limits::DEFAULT).unwrap();
        let total: u64 = sizes.files.iter().map(|(file, _)| file.bytes).sum();
        // The sum as listed fits. One byte less does not.
        assert!(
            read_folder(
                &root,
                &Limits {
                    total_bytes: total,
                    ..Limits::DEFAULT
                }
            )
            .is_ok()
        );
        assert_eq!(
            read_folder(
                &root,
                &Limits {
                    total_bytes: total - 1,
                    ..Limits::DEFAULT
                }
            )
            .unwrap_err()
            .error,
            format!(
                "the files to read have {total} bytes in all, the limit is {}",
                total - 1
            )
        );
        // A read stops one byte past the limit of the file.
        let bytes = read_under(&root.canonicalize().unwrap(), "LICENSE", 10).unwrap_err();
        assert_eq!(bytes.error, "LICENSE has 11 bytes, the limit is 10");
        assert_eq!(
            read_under(&root.canonicalize().unwrap(), "LICENSE", 38)
                .unwrap()
                .len(),
            38
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A checkout that converts line endings holds other bytes than the repository: other
    /// blob ids. The read names the first such file. The pass warns once.
    #[test]
    fn a_folder_with_converted_line_endings_is_named() {
        let root = small("crlf");
        assert_eq!(read_folder(&root, &Limits::DEFAULT).unwrap().crlf, None);
        put(
            &root,
            "docs/json/radarr/cf/b.json",
            "{ \"trash_id\": \"bb\" }\r\n",
        );
        put(
            &root,
            "includes/cf-descriptions/a.md",
            "**A**\r\n\r\nText.\r\n",
        );
        let read = read_folder(&root, &Limits::DEFAULT).unwrap();
        assert_eq!(read.crlf.as_deref(), Some("docs/json/radarr/cf/b.json"));
        // The ids are those of the bytes as they are: no id of the repository's.
        let (file, bytes) = read
            .files
            .iter()
            .find(|(file, _)| file.path == "docs/json/radarr/cf/b.json")
            .unwrap();
        assert_eq!(file.blob, blob::id(bytes));
        assert_ne!(file.blob, blob::id(b"{ \"trash_id\": \"bb\" }\n"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An entry that cannot be resolved is one unread file: a link that leads in a circle. The
    /// folder reads.
    #[cfg(unix)]
    #[test]
    fn an_entry_that_cannot_be_read_is_one_unread_file() {
        use std::os::unix::fs::symlink;
        let root = small("loop");
        symlink(
            root.join("docs/json/radarr/cf/loop.json"),
            root.join("docs/json/radarr/cf/loop.json"),
        )
        .unwrap();
        let read = read_folder(&root, &Limits::DEFAULT).unwrap();
        assert_eq!(read.files.len(), 6);
        let unread: Vec<(&str, &str)> = read
            .unread
            .iter()
            .map(|file| (file.path.as_str(), file.reason.as_str()))
            .collect();
        assert_eq!(
            unread,
            [("docs/json/radarr/cf/loop.json", "Cannot be read")]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_that_is_no_guide_fails_by_its_reason() {
        let none = folder("none");
        assert_eq!(
            read_folder(&none, &Limits::DEFAULT).unwrap_err().error,
            "the listing has no metadata.json"
        );
        put(
            &none,
            "metadata.json",
            "{ \"json_paths\": { \"radarr\": { \"naming\": [\"../outside\"] } } }",
        );
        assert_eq!(
            read_folder(&none, &Limits::DEFAULT).unwrap_err().error,
            "metadata.json names a path outside docs/json: ../outside"
        );
        put(&none, "metadata.json", "nope");
        assert!(
            read_folder(&none, &Limits::DEFAULT)
                .unwrap_err()
                .error
                .starts_with("metadata.json does not read: Not JSON")
        );
        std::fs::write(none.join("metadata.json"), [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(
            read_folder(&none, &Limits::DEFAULT).unwrap_err().error,
            "metadata.json does not read: Not UTF-8 text"
        );
        // `metadata.json` has a limit of its own. A larger one is not read.
        put(
            &none,
            "metadata.json",
            &format!("{METADATA}{}", " ".repeat(70_000)),
        );
        let over = read_folder(&none, &Limits::DEFAULT).unwrap_err().error;
        assert!(
            over.starts_with("metadata.json has ") && over.ends_with(" bytes, the limit is 65536"),
            "{over}"
        );
        // A folder `metadata.json` names and the folder lacks.
        put(&none, "metadata.json", METADATA);
        assert_eq!(
            read_folder(&none, &Limits::DEFAULT).unwrap_err().error,
            "metadata.json names a path that is no .json file and no folder of the listing: docs/json/radarr/cf"
        );
        let _ = std::fs::remove_dir_all(&none);
        let gone = std::env::temp_dir().join("singularr-guides-no-such-folder");
        assert!(
            read_folder(&gone, &Limits::DEFAULT)
                .unwrap_err()
                .error
                .contains("cannot be read")
        );
    }

    /// No path of a folder leads out of it: a link to a file outside, a folder that is a link
    /// to outside, a name that is no plain segment.
    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_is_refused() {
        use std::os::unix::fs::symlink;
        let outside = folder("outside");
        put(&outside, "secret.json", "{ \"trash_id\": \"zz\" }\n");
        put(&outside, "cf/x.json", "{ \"trash_id\": \"xx\" }\n");

        // A file of a read folder that is a link to a file outside.
        let root = small("link-file");
        symlink(
            outside.join("secret.json"),
            root.join("docs/json/radarr/cf/out.json"),
        )
        .unwrap();
        assert_eq!(
            read_folder(&root, &Limits::DEFAULT).unwrap_err().error,
            "docs/json/radarr/cf/out.json leads out of the guide folder"
        );
        let _ = std::fs::remove_dir_all(&root);

        // A folder `metadata.json` names that is a link to a folder outside.
        let root = small("link-folder");
        std::fs::remove_dir_all(root.join("docs/json/radarr/cf")).unwrap();
        symlink(outside.join("cf"), root.join("docs/json/radarr/cf")).unwrap();
        assert_eq!(
            read_folder(&root, &Limits::DEFAULT).unwrap_err().error,
            "docs/json/radarr/cf leads out of the guide folder"
        );
        let _ = std::fs::remove_dir_all(&root);

        // `metadata.json` itself as a link to outside.
        let root = small("link-metadata");
        std::fs::remove_file(root.join("metadata.json")).unwrap();
        put(&outside, "metadata.json", METADATA);
        symlink(outside.join("metadata.json"), root.join("metadata.json")).unwrap();
        assert_eq!(
            read_folder(&root, &Limits::DEFAULT).unwrap_err().error,
            "metadata.json leads out of the guide folder"
        );
        let _ = std::fs::remove_dir_all(&root);

        // A link that stays inside the folder is a file as any other.
        let root = small("link-inside");
        symlink(
            root.join("docs/json/sonarr/cf/d.json"),
            root.join("docs/json/radarr/cf/inside.json"),
        )
        .unwrap();
        let read = read_folder(&root, &Limits::DEFAULT).unwrap();
        assert!(
            read.files
                .iter()
                .any(|(file, _)| file.path == "docs/json/radarr/cf/inside.json")
        );
        // A link to nothing is no file.
        symlink(
            root.join("nowhere.json"),
            root.join("docs/json/radarr/cf/broken.json"),
        )
        .unwrap();
        assert_eq!(read_folder(&root, &Limits::DEFAULT).unwrap().files.len(), 7);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// A file whose name no address takes is one unread file with its reason. The folder
    /// reads: one bad name hides no other file.
    #[test]
    fn a_file_of_a_name_no_address_takes_is_unread_and_the_folder_reads() {
        let root = small("name");
        let before = read_folder(&root, &Limits::DEFAULT).unwrap();
        assert!(before.unread.is_empty());
        put(&root, "docs/json/radarr/cf/a b.json", "{}\n");
        put(&root, "docs/json/radarr/cf/C.JSON", "{}\n");
        let read = read_folder(&root, &Limits::DEFAULT).unwrap();
        assert_eq!(read.files.len(), 6);
        let mut unread: Vec<(&str, &str)> = read
            .unread
            .iter()
            .map(|file| (file.path.as_str(), file.reason.as_str()))
            .collect();
        unread.sort();
        assert_eq!(
            unread,
            [
                ("docs/json/radarr/cf/C.JSON", "File ending not .json"),
                (
                    "docs/json/radarr/cf/a b.json",
                    "File name not read: 1 to 128 letters, digits, dots, hyphens and underscores"
                ),
            ]
        );
        // The folder is another one for it: its revision differs.
        assert_ne!(read.revision, before.revision);
        let _ = std::fs::remove_dir_all(&root);
        // The same name on a file the catalog does not read changes nothing.
        let root = small("name-unread");
        put(&root, "docs/json/radarr/cf/a b.txt", "x\n");
        let read = read_folder(&root, &Limits::DEFAULT).unwrap();
        assert_eq!((read.files.len(), read.unread.len()), (6, 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn config(extra: &[(&'static str, &'static str)]) -> crate::core::config::Config {
        let mut env =
            std::collections::BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
        env.extend(extra.iter().copied());
        crate::core::config::Config::from(&env).unwrap()
    }

    /// The two hosts as the allowlist lists them for this configuration, answered from a table.
    fn out(config: &crate::core::config::Config, recorded: &Arc<Recorded>) -> Outbound {
        let mut allow = crate::core::outbound::Allowlist::default();
        allow
            .allow_integration(
                LABEL,
                &api_address(&config.guides),
                api_calls(&config.guides.branch),
            )
            .unwrap();
        allow
            .allow_integration(LABEL, &raw_address(&config.guides), raw_calls())
            .unwrap();
        allow.set_profile(LABEL, PROFILE);
        Outbound::with_transport(allow, recorded.clone())
    }

    const COMMIT: &str = "7316a2b6b9b81dd228512cfcd2a4de8698c7250a";

    /// The waits after failed passes in a row: an hour, then twice the wait each time, the
    /// job's interval at most.
    #[test]
    fn the_wait_after_a_failure_grows_to_a_day() {
        let hours: Vec<u64> = (1..=8).map(|n| backoff(n).as_secs() / 3600).collect();
        assert_eq!(hours, [1, 2, 4, 8, 16, 24, 24, 24]);
        assert_eq!(backoff(0), RETRY);
        assert_eq!(backoff(-3), RETRY);
        assert_eq!(backoff(i32::MAX), crate::guides::EVERY);
    }

    /// The label of the two hosts is no id an integration can have: letters, digits and
    /// hyphens. An integration named `guides` shares nothing with the catalog.
    #[test]
    fn the_label_of_the_two_hosts_is_no_integration_id() {
        assert_eq!(LABEL, "singularr:guides");
        assert!(
            !LABEL
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        );
    }

    #[tokio::test]
    async fn the_branch_is_asked_with_the_stored_answer_and_no_token() {
        let config = config(&[]);
        let recorded = Recorded::new();
        let answer = include_str!("../../tests/fixtures/guides/commit.json");
        recorded.answer_with(
            Method::Get,
            "/commits/master",
            200,
            answer,
            &[("etag", "W/\"first\"")],
        );
        let way = out(&config, &recorded);
        let first = match head(&way, &config.guides, None).await.unwrap() {
            Asked::Head(first) => first,
            Asked::Same => panic!("a first answer is no 304"),
        };
        assert_eq!(first.id, COMMIT);
        assert_eq!(
            first.at.map(|at| at.to_rfc3339()).as_deref(),
            Some("2026-11-26T10:54:57+00:00")
        );
        assert_eq!(first.etag.as_deref(), Some("W/\"first\""));
        // Asked again with that answer: 304, nothing to read.
        recorded.answer_once(Method::Get, "/commits/master", 304, "", &[]);
        assert_eq!(
            head(&way, &config.guides, Some("W/\"first\"")).await,
            Ok(Asked::Same)
        );
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[0].url,
            "https://api.github.com/repos/TRaSH-Guides/Guides/commits/master"
        );
        let header = |call: &OutRequest, name: &str| {
            call.headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        assert_eq!(header(&sent[0], "if-none-match"), None);
        assert_eq!(
            header(&sent[1], "if-none-match").as_deref(),
            Some("W/\"first\"")
        );
        for call in &sent {
            assert_eq!(
                header(call, "accept").as_deref(),
                Some("application/vnd.github+json")
            );
            for secret in ["authorization", "cookie"] {
                assert_eq!(header(call, secret), None, "{secret}");
            }
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_no_2xx_fails_in_words() {
        let config = config(&[]);
        let failed = |status: u16, headers: Vec<(&'static str, String)>| {
            let config = config.clone();
            async move {
                let recorded = Recorded::new();
                let headers: Vec<(&str, &str)> =
                    headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
                recorded.answer_with(Method::Get, "/commits/master", status, "{}", &headers);
                head(&out(&config, &recorded), &config.guides, None)
                    .await
                    .unwrap_err()
            }
        };
        assert_eq!(
            failed(404, vec![]).await.error,
            "GitHub has no repository TRaSH-Guides/Guides"
        );
        assert_eq!(
            failed(422, vec![]).await.error,
            "GitHub has no branch master in TRaSH-Guides/Guides"
        );
        assert_eq!(
            failed(
                301,
                vec![(
                    "location",
                    "https://api.github.com/repositories/1".to_string()
                )]
            )
            .await
            .error,
            "the repository TRaSH-Guides/Guides moved (GitHub answered 301): set SINGULARR_GUIDES_REPOSITORY to its new name"
        );
        assert_eq!(
            failed(500, vec![]).await.error,
            "GitHub answered 500 for TRaSH-Guides/Guides"
        );
        // The limit of calls used up: the run names the time and asks for its next run then,
        // an hour away at least.
        let reset = Utc::now() + chrono::Duration::hours(3);
        let limited = failed(
            403,
            vec![
                ("x-ratelimit-remaining", "0".to_string()),
                ("x-ratelimit-reset", reset.timestamp().to_string()),
            ],
        )
        .await;
        assert_eq!(
            limited.error,
            format!(
                "GitHub's limit of calls from this address is used up until {} UTC",
                reset.format("%Y-%m-%d %H:%M:%S")
            )
        );
        let wait = limited.again.unwrap();
        assert!(wait > Duration::from_secs(3 * 3600 - 60) && wait <= Duration::from_secs(3 * 3600));
        let soon = Utc::now() + chrono::Duration::minutes(5);
        let limited = failed(
            429,
            vec![
                ("x-ratelimit-remaining", "0".to_string()),
                ("x-ratelimit-reset", soon.timestamp().to_string()),
            ],
        )
        .await;
        assert_eq!(limited.again, Some(RETRY));
        // A reset decades away, or a clock that is days behind: the wait stops at the job's
        // interval. GitHub's window is an hour.
        for reset in ["4102444800", "99999999999999"] {
            let limited = failed(
                403,
                vec![
                    ("x-ratelimit-remaining", "0".to_string()),
                    ("x-ratelimit-reset", reset.to_string()),
                ],
            )
            .await;
            assert!(
                limited
                    .again
                    .is_none_or(|wait| wait == crate::guides::EVERY),
                "{reset}: {:?}",
                limited.again
            );
        }
        let far = Utc::now() + chrono::Duration::days(9);
        let limited = failed(
            429,
            vec![
                ("x-ratelimit-remaining", "0".to_string()),
                ("x-ratelimit-reset", far.timestamp().to_string()),
            ],
        )
        .await;
        assert_eq!(limited.again, Some(crate::guides::EVERY));
        // A 304 answers a question that carried a tag. Without one it is a failure: nothing is
        // held that it could confirm.
        let unasked = failed(304, vec![]).await;
        assert_eq!(
            (
                unasked.error.as_str(),
                unasked.again,
                unasked.commit.as_deref()
            ),
            (
                "GitHub answered 304 for TRaSH-Guides/Guides to a question without a tag",
                None,
                None
            )
        );
        // A 403 with calls left is no limit.
        let other = failed(403, vec![("x-ratelimit-remaining", "41".to_string())]).await;
        assert_eq!(
            (other.error.as_str(), other.again),
            ("GitHub answered 403 for TRaSH-Guides/Guides", None)
        );
        // An answer that is no commit.
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/commits/master",
            200,
            "{ \"sha\": \"master\" }",
        );
        assert_eq!(
            head(&out(&config, &recorded), &config.guides, None)
                .await
                .unwrap_err()
                .error,
            "GitHub's answer about the branch does not read: sha is not a commit id"
        );
    }

    #[tokio::test]
    async fn a_listing_and_a_file_are_asked_by_the_commit() {
        let config = config(&[]);
        let recorded = Recorded::new();
        let tree = std::fs::read_to_string(copy().join("listing.json")).unwrap();
        recorded.answer(Method::Get, &format!("/git/trees/{COMMIT}"), 200, &tree);
        recorded.answer_bytes(
            Method::Get,
            &format!("/{COMMIT}/LICENSE"),
            200,
            &std::fs::read(copy().join("LICENSE")).unwrap(),
        );
        recorded.answer(
            Method::Get,
            &format!("/{COMMIT}/docs/json/radarr/cf/gone.json"),
            404,
            "404: Not Found",
        );
        let way = out(&config, &recorded);
        let files = listing(&way, &config.guides, COMMIT).await.unwrap();
        assert_eq!(files.len(), 1_741);
        let license = file(&way, &config.guides, COMMIT, "LICENSE").await.unwrap();
        assert!(license.starts_with(b"MIT License"));
        assert_eq!(
            file(
                &way,
                &config.guides,
                COMMIT,
                "docs/json/radarr/cf/gone.json"
            )
            .await
            .unwrap_err()
            .error,
            "TRaSH-Guides/Guides has no docs/json/radarr/cf/gone.json at 7316a2b"
        );
        assert_eq!(
            recorded.urls_seen(),
            [
                format!(
                    "https://api.github.com/repos/TRaSH-Guides/Guides/git/trees/{COMMIT}?recursive=1"
                ),
                format!("https://raw.githubusercontent.com/TRaSH-Guides/Guides/{COMMIT}/LICENSE"),
                format!(
                    "https://raw.githubusercontent.com/TRaSH-Guides/Guides/{COMMIT}/docs/json/radarr/cf/gone.json"
                ),
            ]
        );
        // A file by a branch's name never leaves: the allowlist refuses it before the transport.
        let refused = file(&way, &config.guides, "master", "LICENSE")
            .await
            .unwrap_err();
        assert!(
            refused
                .error
                .contains("is refused: it is not a listed call"),
            "{}",
            refused.error
        );
        assert_eq!(recorded.urls_seen().len(), 3);
        // A truncated listing is no listing.
        let cut = Recorded::new();
        cut.answer(
            Method::Get,
            "/git/trees/",
            200,
            &tree.replacen("\"truncated\": false", "\"truncated\": true", 1),
        );
        assert_eq!(
            listing(&out(&config, &cut), &config.guides, COMMIT)
                .await
                .unwrap_err()
                .error,
            "GitHub's listing of 7316a2b does not read: The listing is truncated"
        );
    }
}
