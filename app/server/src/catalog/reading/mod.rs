//! Singularr reads the movie and show libraries it manages from their folders (#727,
//! D-2026-12-29-3): which files lie there ([`walk`]), which title each belongs to ([`naming`]) and
//! what is in it ([`facts`]). No media server is asked. What is found is written where a server's
//! listing goes ([`publish`]), under the source [`SINGULARR`]: the wanted state, the searches, the
//! scores, the requests and the pages read it there as they read any other source.
//!
//! A library's first reading takes as long as its files take to open. Until it is complete, the
//! library's files stay as they were listed before. From then on its media server says what can be
//! played and what was watched, and nothing else.

pub mod facts;
pub mod names;
pub mod naming;
mod outside;
pub mod owner;
mod publish;
mod store;
pub mod walk;

pub use publish::own_libraries;

use super::defined::LibraryDefinition;
use super::folders::{self, FolderLibrary, trimmed};
use super::ingest::Assess;
use super::model::TitleKind;
use crate::core::config::NativeStorageRoots;
use crate::core::journal::Journal;
use crate::core::runtime::{self, Cx, Done, Failed, Handler, RunNow};
use crate::core::units;
use crate::metadata::service::ProviderSet;
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::json;
use sqlx::PgPool;
use sqlx::types::Json;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

pub const JOB: &str = "singularr:library-files";
pub const KIND: &str = "scan.library-files";
pub const PASS: &str = "library-files";
/// The next run after one that left files unread.
const SOON: Duration = Duration::from_secs(20);
/// How long a run opens files.
const READING: Duration = Duration::from_secs(600);

#[derive(Clone)]
pub struct ReadingDeps {
    pub pool: PgPool,
    pub journal: Journal,
    pub assess: Arc<dyn Assess>,
    pub metadata: Arc<ProviderSet>,
    pub roots: NativeStorageRoots,
}

/// A movie or show library Singularr manages.
#[derive(Debug, Clone, PartialEq)]
pub struct Library {
    pub id: String,
    pub name: String,
    pub kind: TitleKind,
    /// Its quality profile: the lane its files are assessed in.
    pub profile: Option<String>,
    /// Its folders, each with the mount it was chosen under.
    pub folders: Vec<(String, String)>,
}

impl Library {
    fn movies(&self) -> bool {
        self.kind == TitleKind::Movie
    }
}

/// The active movie and show libraries Singularr manages.
pub async fn libraries(pool: &PgPool) -> Result<Vec<Library>, sqlx::Error> {
    let rows: Vec<(String, Json<LibraryDefinition>)> = sqlx::query_as(
        "SELECT id, definition FROM defined_libraries
         WHERE NOT archived AND definition->'choices'->>'mode' = 'native'
           AND definition->>'kind' IN ('movie', 'show')
         ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, Json(d))| {
            Some(Library {
                id,
                kind: TitleKind::parse(&d.kind)?,
                name: d.choices.display_name.unwrap_or_default(),
                profile: d.choices.profile,
                folders: d
                    .destinations
                    .into_iter()
                    .map(|x| {
                        let folder = folders::folder_path(&x.root, &x.relative);
                        (x.root, folder)
                    })
                    .collect(),
            })
        })
        .collect())
}

/// Have the libraries read now: one is new or changed, or its owner said something of it. A run
/// that is going may be past that, so another follows it.
pub async fn ask(pool: &PgPool) {
    let asked = runtime::run_now(pool, JOB).await;
    if !matches!(asked, Ok(RunNow::Running)) {
        return said(asked.map(|_| ()));
    }
    let pool = pool.clone();
    tokio::spawn(async move {
        said(runtime::run_after(&pool, JOB, json!({})).await.map(|_| ()));
    });
}

fn said(asked: Result<(), sqlx::Error>) {
    if let Err(e) = asked {
        tracing::warn!(error = %e, "the libraries' folders were not asked for a new reading");
    }
}

/// What a run did, over its libraries.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub libraries: usize,
    pub files: usize,
    /// Files opened, and files a later run opens.
    pub opened: usize,
    pub left: usize,
    /// Folders without a title.
    pub unnamed: usize,
    /// Another run is due soon.
    pub again: bool,
    pub errors: Vec<String>,
}

impl Report {
    fn line(&self) -> String {
        let mut out = vec![units::counted(self.files as i64, "file", "files")];
        if self.opened > 0 {
            out.push(format!("{} read", self.opened));
        }
        if self.left > 0 {
            out.push(format!("{} to read", self.left));
        }
        if self.unnamed > 0 {
            out.push(format!(
                "{} without a title",
                units::counted(self.unnamed as i64, "folder", "folders")
            ));
        }
        out.join(", ")
    }
}

/// How a library's reading went.
struct Outcome {
    applied: store::Applied,
    /// Every folder was read, and nothing in them is unknown.
    whole: bool,
}

/// Read every library, then write what is known of them.
pub async fn pass(deps: &ReadingDeps) -> Result<Report, sqlx::Error> {
    let until = Instant::now() + READING;
    let all = libraries(&deps.pool).await?;
    let mut report = Report {
        libraries: all.len(),
        ..Report::default()
    };
    let mut whole = HashSet::new();
    for library in &all {
        let started = Instant::now();
        let read = read(deps, library, None, until, &mut report).await?;
        if read.whole {
            whole.insert(library.id.clone());
        }
        let took = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let a = &read.applied;
        let error = (!a.errors.is_empty()).then(|| a.errors.join("; "));
        folders::record_scan(
            &deps.pool,
            &FolderLibrary {
                id: library.id.clone(),
                kind: library.kind.as_str().to_string(),
                name: library.name.clone(),
                folders: library.folders.iter().map(|(_, f)| f.clone()).collect(),
                overlap: None,
            },
            error.is_none(),
            took,
            error.as_deref(),
            &json!({"files": a.files, "added": a.added, "changed": a.changed,
                    "renamed": a.renamed, "removed": a.removed}),
            a.refused.as_ref(),
        )
        .await?;
    }
    publish::publish(deps, &all, Some(&whole)).await?;
    Ok(report)
}

/// A file of a library as it was read.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ReadFile {
    pub id: i64,
    pub path: String,
    pub edition: Option<String>,
    /// What is in it is known.
    pub read: bool,
    /// Why it could not be read.
    pub problem: Option<String>,
}

/// Read the folders that hold these files of one library, and write what is known of it: an import
/// just placed them, each whole. Answers those that lie there; `None` for a library Singularr does
/// not read.
pub async fn read_files(
    deps: &ReadingDeps,
    library: &str,
    files: &[String],
) -> Result<Option<Vec<ReadFile>>, sqlx::Error> {
    let all = libraries(&deps.pool).await?;
    let Some(library) = all.iter().find(|l| l.id == library) else {
        return Ok(None);
    };
    let mut only: BTreeSet<String> = BTreeSet::new();
    for (_, folder) in &library.folders {
        for file in files {
            let below = file
                .strip_prefix(trimmed(folder))
                .and_then(|rest| rest.strip_prefix('/'));
            if let Some(top) = below.and_then(|b| b.split('/').next()) {
                only.insert(top.to_string());
            }
        }
    }
    if only.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let until = Instant::now() + READING;
    let mut report = Report::default();
    let only = Only { tops: only, files };
    read(deps, library, Some(&only), until, &mut report).await?;
    publish::publish(deps, &all, None).await?;
    sqlx::query_as(
        "SELECT id, path, edition, reader > 0 AND facts IS NOT NULL AS read, problem
         FROM library_files WHERE library_id = $1 AND path = ANY($2)",
    )
    .bind(&library.id)
    .bind(files)
    .fetch_all(&deps.pool)
    .await
    .map(Some)
}

/// The part of a library an import or a change of its files has read.
struct Only<'a> {
    /// The names at the top of its folders.
    tops: BTreeSet<String>,
    /// The files placed, renamed or taken away: nobody writes to them any more, and one that is
    /// not there has left.
    files: &'a [String],
}

async fn read(
    deps: &ReadingDeps,
    library: &Library,
    only: Option<&Only<'_>>,
    until: Instant,
    report: &mut Report,
) -> Result<Outcome, sqlx::Error> {
    let mounts = deps.roots.of(library.kind.as_str());
    let mut places = Vec::new();
    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    for (mount, folder) in &library.folders {
        let read = if mounts.iter().any(|m| trimmed(m) == trimmed(mount)) {
            let (mount, base, movies, only) = (
                mount.clone(),
                folder.clone(),
                library.movies(),
                only.map(|o| o.tops.clone()),
            );
            tokio::task::spawn_blocking(move || look(&mount, &base, movies, only.as_ref()))
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        } else {
            Err(format!("{folder} is below no folder set for libraries"))
        };
        let read = read.map(|(real, mut read)| {
            roots.push((folder.clone(), real));
            for f in &mut read.walk.files {
                f.fresh &= only.is_none_or(|o| !o.files.contains(&f.path));
            }
            read
        });
        places.push(store::Place {
            folder: folder.clone(),
            read,
        });
    }
    let applied = store::apply(deps, library, places, only).await?;
    for why in &applied.errors {
        tracing::warn!(library = %library.id, why, "a library folder was not read");
    }
    let named = naming::name(deps, library, until).await?;
    let opened = open(deps, library, &roots, until).await?;
    report.files += applied.files;
    report.opened += opened.opened;
    report.left += opened.left;
    report.unnamed += named.unnamed;
    report.again |= applied.again || named.pending > 0 || opened.left > 0;
    report.errors.extend(applied.errors.iter().cloned());
    Ok(Outcome {
        whole: only.is_none()
            && applied.whole
            && named.pending == 0
            && named.unnamed == 0
            && opened.left == 0,
        applied,
    })
}

/// List one of a library's folders.
fn look(
    mount: &str,
    folder: &str,
    movies: bool,
    only: Option<&BTreeSet<String>>,
) -> Result<(PathBuf, store::Read), String> {
    let real = folders::resolve(mount, folder)?;
    let inode = identity(&real);
    let walk = walk::read(&real, folder, movies, only)?;
    Ok((real, store::Read { walk, inode }))
}

/// Which folder this is: its device and inode. Another disk mounted there has another.
#[cfg(unix)]
fn identity(folder: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(folder).ok()?;
    Some(format!("{}:{}", meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn identity(_: &Path) -> Option<String> {
    None
}

/// The files opened at a time, and those of one batch, which is saved together.
const AT_ONCE: usize = 6;
const BATCH: i64 = 128;

struct Opened {
    opened: usize,
    left: usize,
}

/// Open the files not read since they changed, the newest first, and keep what is in them.
async fn open(
    deps: &ReadingDeps,
    library: &Library,
    roots: &[(String, PathBuf)],
    until: Instant,
) -> Result<Opened, sqlx::Error> {
    let mut opened = 0;
    let bases: Vec<String> = roots.iter().map(|(f, _)| trimmed(f).to_string()).collect();
    loop {
        let due = store::due(&deps.pool, &library.id, &bases, BATCH).await?;
        if due.is_empty() || Instant::now() >= until {
            break;
        }
        let reads: Vec<_> = due
            .iter()
            .map(|f| async move {
                let root = roots.iter().find_map(|(folder, real)| {
                    let below = f.path.strip_prefix(trimmed(folder))?.strip_prefix('/')?;
                    Some((real, below))
                });
                let got = match root {
                    Some((real, below)) => facts::read(real, below).await,
                    None => Err(facts::Unread::Later("Its folder was not read".into())),
                };
                (f, got)
            })
            .collect();
        // The next file is opened as soon as one is done: a slow one holds up no other.
        let read: Vec<_> = futures::stream::iter(reads)
            .buffer_unordered(AT_ONCE)
            .collect()
            .await;
        opened += read.len();
        store::keep(deps, &read).await?;
    }
    let left = store::left(&deps.pool, &library.id, &bases).await?;
    Ok(Opened { opened, left })
}

pub struct ReadingJob(pub ReadingDeps);

#[async_trait]
impl Handler for ReadingJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let mut deps = self.0.clone();
        deps.journal = deps.journal.fenced(Arc::new(cx.lease.clone()));
        let report = pass(&deps).await.map_err(|e| Failed::from(e.to_string()))?;
        if !report.errors.is_empty() && report.files == 0 {
            return Err(Failed::from(report.errors.join("; ")));
        }
        Ok(Done {
            again: report.again.then_some(SOON),
            ..Done::from(report.line())
        })
    }
}
